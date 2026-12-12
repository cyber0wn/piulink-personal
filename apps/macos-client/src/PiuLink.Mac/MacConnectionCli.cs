using System.Net;
using System.Net.Sockets;
using System.Text.Json;
using System.Text.Json.Serialization;
using PiuLink.Client.Core.Networking;
using PiuLink.Diagnostics;

namespace PiuLink.Mac;

internal static class MacConnectionCli
{
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web)
    {
        Converters = { new JsonStringEnumConverter() },
        WriteIndented = true
    };

    private sealed record ProbeResult(int BasePort, MacHostLocalConnection ServerInfo,
        bool Https, bool Rtsp, bool Companion);

    internal static async Task<int> RunAsync(string[] args, TextWriter output, TextWriter error)
    {
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(12));
        try
        {
            switch (args)
            {
                case ["--probe", var input]:
                    return await ProbeRemoteAsync(input, output, deadline.Token).ConfigureAwait(false);
                case ["--check"] or ["--check", "--json"]:
                    return await CheckLocalAsync(args.Length == 2, output, deadline.Token).ConfigureAwait(false);
                case ["--ports"]:
                    using (var host = new MacHostRuntime()) await PrintPortsAsync(output, host.HttpPort).ConfigureAwait(false);
                    return 0;
                case ["--set-port", var value]:
                    return await SetPortAsync(value, output, deadline.Token).ConfigureAwait(false);
                default:
                    await error.WriteLineAsync("用法：PiuLink.Mac --check [--json] | --probe <主机[:端口]> | --ports | --set-port <端口|default>").ConfigureAwait(false);
                    return 64;
            }
        }
        catch (Exception failure) when (failure is FormatException or IOException or UnauthorizedAccessException or OperationCanceledException)
        {
            await error.WriteLineAsync(failure is OperationCanceledException ? "连接检查超时。" : failure.Message).ConfigureAwait(false);
            return failure is FormatException ? 64 : 2;
        }
    }

    private static async Task<int> ProbeRemoteAsync(string input, TextWriter output, CancellationToken token)
    {
        var endpoint = HostEndpoint.Parse(input);
        var candidates = HasExplicitPort(input)
            ? [endpoint.Port]
            : new[] { MacHostPortConfig.DefaultHttpPort, MacHostPortConfig.LegacyHttpPort };
        if (candidates.Any(port => port is < 6 or > 65514))
            throw new FormatException("该端口无法派生 HTTPS 和 RTSP 端口。");
        await output.WriteLineAsync($"远端连接探测 · {endpoint.Host}").ConfigureAwait(false);
        foreach (int port in candidates)
        {
            var result = await ProbeAsync(endpoint.Host, port, expectedHost: null, token).ConfigureAwait(false);
            string info = result.ServerInfo == MacHostLocalConnection.StatusUnavailable
                ? "收到有效的主机信息" : result.ServerInfo.ToString();
            await output.WriteLineAsync($"基准端口 {port} · /serverinfo {info}").ConfigureAwait(false);
            await output.WriteLineAsync($"TCP {MacHostPortConfig.Https(port)} HTTPS · {Listener(result.Https)}").ConfigureAwait(false);
            await output.WriteLineAsync($"TCP {MacHostPortConfig.Rtsp(port)} RTSP · {Listener(result.Rtsp)}").ConfigureAwait(false);
            await output.WriteLineAsync($"TCP {MacHostPortConfig.CompanionPort} 伴随服务 · {Listener(result.Companion)}").ConfigureAwait(false);
            if (result.ServerInfo == MacHostLocalConnection.StatusUnavailable) return 0;
        }
        return 2;
    }

    private static async Task<int> CheckLocalAsync(bool asJson, TextWriter output, CancellationToken token)
    {
        using var host = new MacHostRuntime();
        int configured = host.HttpPort;
        Guid? id = ReadProfileId(Path.Combine(DesktopPlatform.Config, "Host", "state.json"));
        var probe = ProbeAsync(IPAddress.Loopback.ToString(), configured, id, token);
        var diagnostics = host.CheckLocalDiagnosticsAsync(token);
        await Task.WhenAll(probe, diagnostics).ConfigureAwait(false);
        var ports = await probe.ConfigureAwait(false);
        if (ports.ServerInfo != MacHostLocalConnection.Ready && id is not null &&
            configured == MacHostPortConfig.DefaultHttpPort)
        {
            var legacy = await ProbeAsync(IPAddress.Loopback.ToString(), MacHostPortConfig.LegacyHttpPort, id, token).ConfigureAwait(false);
            if (legacy.ServerInfo == MacHostLocalConnection.Ready) ports = legacy;
        }

        var capture = await diagnostics.ConfigureAwait(false);
        bool ready = capture.IsAvailable && capture.ActiveDisplays > 0 && capture.ScreenCaptureAllowed == true &&
            ports.ServerInfo == MacHostLocalConnection.Ready && ports.Https && ports.Companion;
        var device = DiagnosticUpload.CollectDeviceSummary();
        if (asJson)
        {
            await output.WriteLineAsync(JsonSerializer.Serialize(new
            {
                Ready = ready, Device = device, ConfiguredPort = configured, Observed = ports,
                HostComponentsAvailable = capture.IsAvailable, capture.ActiveDisplays, capture.ScreenCaptureAllowed
            }, Json)).ConfigureAwait(false);
        }
        else
        {
            await output.WriteLineAsync($"PiuLink 本机串流自检 · {device}").ConfigureAwait(false);
            await output.WriteLineAsync($"基准端口 {configured} · 检测端口 {ports.BasePort} · /serverinfo {ports.ServerInfo}").ConfigureAwait(false);
            await output.WriteLineAsync($"HTTPS {Listener(ports.Https)} · 伴随服务 {Listener(ports.Companion)} · RTSP {Listener(ports.Rtsp)}").ConfigureAwait(false);
            await output.WriteLineAsync($"活动显示器 {capture.ActiveDisplays?.ToString() ?? "未确认"} · 屏幕录制 {capture.ScreenCaptureAllowed?.ToString() ?? "未确认"}").ConfigureAwait(false);
            await output.WriteLineAsync(ready ? "串流入口与采集条件已就绪。" : "本机串流尚未就绪。").ConfigureAwait(false);
        }
        return ready ? 0 : 2;
    }

    private static async Task<int> SetPortAsync(string value, TextWriter output, CancellationToken token)
    {
        int? port = string.Equals(value, "default", StringComparison.OrdinalIgnoreCase)
            ? null
            : MacHostPortConfig.TryParse(value, out int parsed)
                ? parsed
                : throw new FormatException("请输入允许的基准端口，或输入 default 恢复默认。");
        using var host = new MacHostRuntime();
        await host.SaveHttpPortAsync(port, token).ConfigureAwait(false);
        await PrintPortsAsync(output, host.HttpPort).ConfigureAwait(false);
        await output.WriteLineAsync("下次启动主机时使用此配置。").ConfigureAwait(false);
        return 0;
    }

    private static async Task PrintPortsAsync(TextWriter output, int port)
    {
        await output.WriteLineAsync($"基准端口 {port} · TCP {MacHostPortConfig.Https(port)} HTTPS · TCP/UDP {MacHostPortConfig.Rtsp(port)} RTSP").ConfigureAwait(false);
        await output.WriteLineAsync($"UDP {port + 9} 视频 · UDP {port + 10} 控制 · UDP {port + 11} 音频").ConfigureAwait(false);
        await output.WriteLineAsync($"TCP {MacHostPortConfig.CompanionPort} 伴随服务 · TCP {MacHostPortConfig.FileTransferPort} 文件接收").ConfigureAwait(false);
    }

    private static async Task<ProbeResult> ProbeAsync(string host, int port, Guid? expectedHost, CancellationToken token)
    {
        var info = MacHostLocalProbe.CheckAsync(host, port, expectedHost, token);
        var https = ConnectAsync(host, MacHostPortConfig.Https(port), token);
        var rtsp = ConnectAsync(host, MacHostPortConfig.Rtsp(port), token);
        var companion = ConnectAsync(host, MacHostPortConfig.CompanionPort, token);
        await Task.WhenAll(info, https, rtsp, companion).ConfigureAwait(false);
        return new(port, await info.ConfigureAwait(false), await https.ConfigureAwait(false),
            await rtsp.ConfigureAwait(false), await companion.ConfigureAwait(false));
    }

    private static async Task<bool> ConnectAsync(string host, int port, CancellationToken token)
    {
        using var connection = new TcpClient();
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(token);
        timeout.CancelAfter(TimeSpan.FromSeconds(3));
        try
        {
            await connection.ConnectAsync(host, port, timeout.Token).ConfigureAwait(false);
            return true;
        }
        catch (SocketException) { return false; }
        catch (OperationCanceledException) when (!token.IsCancellationRequested) { return false; }
    }

    private static Guid? ReadProfileId(string path)
    {
        try
        {
            using var input = File.OpenRead(path);
            using var json = JsonDocument.Parse(input);
            if (json.RootElement.ValueKind == JsonValueKind.Object &&
                json.RootElement.TryGetProperty("root", out var root) && root.ValueKind == JsonValueKind.Object &&
                root.TryGetProperty("uniqueid", out var value) && value.ValueKind == JsonValueKind.String &&
                value.TryGetGuid(out var id) && id != Guid.Empty)
                return id;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException) { }
        return null;
    }

    internal static bool HasExplicitPort(string input)
    {
        string text = input.Trim();
        int bracket = text.LastIndexOf(']');
        return bracket >= 0 ? bracket < text.Length - 1 : text.Count(c => c == ':') == 1;
    }

    private static string Listener(bool open) => open ? "可达" : "不可达";
}
