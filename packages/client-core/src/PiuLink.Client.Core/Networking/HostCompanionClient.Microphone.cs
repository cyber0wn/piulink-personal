using System.Net;
using System.Net.Http.Json;
using System.Text;
using System.Text.Json;
using PiuLink.Client.Core.Streaming;

namespace PiuLink.Client.Core.Networking;

public sealed partial class HostCompanionClient
{
    private const string LinuxCaptureExecutable = "/usr/bin/parec";
    public static bool LinuxMicrophoneCaptureAvailable => OperatingSystem.IsLinux() && File.Exists(LinuxCaptureExecutable);

    public async Task StreamLinuxMicrophoneAsync(GameStreamSessionControl control, string lease,
        Action<string> acknowledged, CancellationToken token, string backend = "auto")
    {
        token.ThrowIfCancellationRequested();
        if (!LinuxMicrophoneCaptureAvailable)
            throw new IOException("本机缺少 /usr/bin/parec。请安装 pulseaudio-utils。");
        var start = new System.Diagnostics.ProcessStartInfo(LinuxCaptureExecutable)
        {
            UseShellExecute = false, RedirectStandardOutput = true
        };
        foreach (var option in new[] { "--raw", "--format=s16le", "--rate=16000", "--channels=1", "--latency-msec=20", "--client-name=PiuLink" })
            start.ArgumentList.Add(option);
        using var capture = System.Diagnostics.Process.Start(start) ?? throw new IOException("无法打开本机麦克风。");
        void Stop()
        {
            try { if (!capture.HasExited) capture.Kill(); }
            catch (Exception e) when (e is InvalidOperationException or System.ComponentModel.Win32Exception) { }
        }
        using var cancelled = token.Register(Stop);
        try
        {
            await StreamMicrophoneAsync(control, lease, capture.StandardOutput.BaseStream, acknowledged, token, backend).ConfigureAwait(false);
        }
        catch (EndOfStreamException e) when (!token.IsCancellationRequested)
        {
            throw new IOException("本机录音已中断。请检查桌面的默认输入、录音权限和 PulseAudio 或 PipeWire-Pulse 服务。", e);
        }
        finally
        {
            Stop();
            await capture.WaitForExitAsync().ConfigureAwait(false);
        }
    }

    public async Task<bool> SupportsMicrophoneAsync(GameStreamSessionControl control, string lease, CancellationToken token, string backend = "auto")
    {
        if (!Guid.TryParseExact(lease, "D", out _)) return false;
        using var request = new HttpRequestMessage(HttpMethod.Post, HttpsEndpoint(control.Endpoint, control.CompanionPort, "/v1/displays/input-status"))
        { Content = JsonContent.Create(new { sessionId = lease, action = "virtualMicrophoneUse", capabilitiesOnly = true }) };
        // The Companion HTTP/1.1 reader requires a known Content-Length.
        await request.Content.LoadIntoBufferAsync(8192).ConfigureAwait(false);
        using var response = await control.Client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, token).ConfigureAwait(false);
        if (response.StatusCode != HttpStatusCode.OK) return false;
        using var json = JsonDocument.Parse(await ReadBounded(response, 1024, token).ConfigureAwait(false));
        var root = json.RootElement;
        if (!root.TryGetProperty("supported", out var supported) || supported.ValueKind != JsonValueKind.True) return false;
        if (backend == "auto") return true;
        return backend is "wasapi" or "usbip" && root.TryGetProperty("backends", out var values) &&
            values.ValueKind == JsonValueKind.Array && values.EnumerateArray().Any(v => v.ValueKind == JsonValueKind.String && v.GetString() == backend);
    }

    public async Task StreamMicrophoneAsync(GameStreamSessionControl control, string lease, Stream pcm, Action<string> acknowledged, CancellationToken token, string backend = "auto")
    {
        if (!Guid.TryParseExact(lease, "D", out _)) throw new IOException("麦克风需要有效的串流会话。");
        if (backend is not ("auto" or "wasapi" or "usbip")) throw new ArgumentException("未知的主机麦克风后端。", nameof(backend));
        const string protocol = "piulink-microphone-v1";
        const int frameBytes = 640; // 20 ms, 16 kHz signed 16-bit little-endian mono PCM.
        byte[] frame = new byte[frameBytes];
        byte[] ack = new byte[1];
        // The user may need to answer the macOS permission prompt before the Host starts its idle timeout.
        await pcm.ReadExactlyAsync(frame, token).ConfigureAwait(false);
        using var opening = CancellationTokenSource.CreateLinkedTokenSource(token);
        opening.CancelAfter(TimeSpan.FromSeconds(backend == "usbip" ? 25 : 8));
        using var request = new HttpRequestMessage(HttpMethod.Get, HttpsEndpoint(control.Endpoint, control.CompanionPort, "/v1/microphone"));
        request.Headers.Connection.Add("Upgrade");
        request.Headers.Upgrade.ParseAdd(protocol);
        request.Headers.Add("X-PiuLink-Session", lease);
        if (backend != "auto") request.Headers.Add("X-PiuLink-Microphone-Backend", backend);
        using var response = await control.Client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, opening.Token).ConfigureAwait(false);
        if (response.StatusCode != HttpStatusCode.SwitchingProtocols ||
            !response.Headers.Connection.Contains("Upgrade", StringComparer.OrdinalIgnoreCase) ||
            response.Headers.Upgrade.SingleOrDefault()?.Name != protocol ||
            !response.Headers.TryGetValues("X-PiuLink-Input", out var inputs) || inputs.SingleOrDefault() is not { Length: > 0 and <= 1368 } input)
            throw new IOException("主机未接受麦克风回传。请确认虚拟输入设备、串流会话与主机权限。");
        if (backend != "auto" && (!response.Headers.TryGetValues("X-PiuLink-Microphone-Backend", out var actual) || actual.SingleOrDefault() != backend))
            throw new IOException("主机没有确认所选麦克风后端。");
        string device = new UTF8Encoding(false, true).GetString(Convert.FromBase64String(input));
        if (string.IsNullOrWhiteSpace(device) || device.Length > 256 ||
            device.Any(c => char.IsControl(c) || c is >= '\u202A' and <= '\u202E' or >= '\u2066' and <= '\u2069'))
            throw new IOException("主机返回了无效的输入设备名称。");

        using var wire = await response.Content.ReadAsStreamAsync(opening.Token).ConfigureAwait(false);
        using var idle = CancellationTokenSource.CreateLinkedTokenSource(token);
        bool first = true;
        int untilAck = 1;
        while (true)
        {
            idle.CancelAfter(TimeSpan.FromSeconds(5));
            await wire.WriteAsync(frame, idle.Token).ConfigureAwait(false);
            if (--untilAck == 0)
            {
                await wire.FlushAsync(idle.Token).ConfigureAwait(false);
                if (await wire.ReadAsync(ack, idle.Token).ConfigureAwait(false) == 0) throw new IOException("主机已结束麦克风回传。");
                if (ack[0] != 1) throw new IOException("主机未确认麦克风音频。");
                if (first) { acknowledged(device); first = false; }
                untilAck = 5;
            }
            await pcm.ReadExactlyAsync(frame, idle.Token).ConfigureAwait(false);
        }
    }
}
