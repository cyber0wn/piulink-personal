using System.Net;
using System.Net.Http.Json;
using System.Text.Json;

namespace PiuLink.Client.Core.Networking;

public sealed record LiveCaptureTarget(string DeviceId, string Key, string Name, bool IsVirtual, bool IsCurrent,
    int CaptureIndex);
public sealed record LiveDesktopTarget(string Key, HostDisplayMode Current, IReadOnlyList<HostDisplayMode> Modes,
    HostDisplayMode EncodedVideo, bool IsVirtual);
public sealed record LiveDisplayMenu(IReadOnlyList<LiveCaptureTarget> Captures, LiveDesktopTarget? Desktop);
public sealed record LiveCaptureResult(LiveCaptureTarget Capture, HostDisplayMode? EncodedVideo);

public sealed partial class HostCompanionClient
{
    private sealed record LiveSessionDisplayState(LiveSessionOutputResponse[]? Outputs, HostDisplayMode? EncodedVideo,
        VirtualDesktopSettings? CaptureDesktop, VirtualDesktopSettings? VirtualDesktop);
    private sealed record LiveSessionOutputResponse(string? Key, bool Capture, bool Active, string? Name, bool Virtual);

    public async Task<LiveDisplayMenu> GetLiveDisplayMenuAsync(HostEndpoint endpoint, string sessionId,
        CancellationToken token)
    {
        ValidateLiveSession(sessionId);
        using var paired = await OpenPairedAsync(endpoint, token);
        var client = paired?.Client ?? _http;
        int port = paired?.CompanionPort ?? DefaultPort;
        var state = await ReadLiveSessionAsync(endpoint, port, client, new { sessionId, action = "list" }, token);
        var inventory = await ReadInventoryAsync(endpoint, port, client, token);
        return new LiveDisplayMenu(FindLiveCaptures(state, inventory), FindLiveDesktop(state));
    }

    public async Task<LiveCaptureResult> SwitchLiveCaptureAsync(HostEndpoint endpoint, string sessionId,
        LiveCaptureTarget target, CancellationToken token)
    {
        ValidateLiveSession(sessionId);
        ArgumentNullException.ThrowIfNull(target);
        using var paired = await OpenPairedAsync(endpoint, token);
        var client = paired?.Client ?? _http;
        int port = paired?.CompanionPort ?? DefaultPort;
        var state = await ReadLiveSessionAsync(endpoint, port, client, new { sessionId, action = "list" }, token);
        var inventory = await ReadInventoryAsync(endpoint, port, client, token);
        var selected = FindLiveCaptures(state, inventory).SingleOrDefault(option =>
            SameId(option.DeviceId, target.DeviceId) && SameId(option.Key, target.Key));
        if (selected is null)
            throw new IOException("显示器状态已更改。请刷新显示器后重新选择。");
        if (!selected.IsCurrent)
        {
            state = await ReadLiveSessionAsync(endpoint, port, client,
                new { sessionId, action = "capture", key = selected.DeviceId }, token);
            if (FindActiveCapture(state) is not { } capture || !SameId(capture.Key, selected.Key))
                throw new IOException("主机没有确认切换到所选显示器。");
        }
        return new LiveCaptureResult(selected with { IsCurrent = true },
            IsEncodedMode(state.EncodedVideo) ? state.EncodedVideo : null);
    }

    public async Task<LiveDesktopTarget> ResizeLiveDesktopAsync(HostEndpoint endpoint, string sessionId, string captureKey,
        HostDisplayMode requested, CancellationToken token)
    {
        ValidateLiveSession(sessionId);
        if (!IsCaptureKey(captureKey)) throw new ArgumentException("Invalid capture key.", nameof(captureKey));
        ArgumentNullException.ThrowIfNull(requested);
        using var paired = await OpenPairedAsync(endpoint, token);
        var client = paired?.Client ?? _http;
        int port = paired?.CompanionPort ?? DefaultPort;
        var state = await ReadLiveSessionAsync(endpoint, port, client, new { sessionId, action = "list" }, token);
        if (FindLiveDesktop(state) is not { } before || !SameId(before.Key, captureKey) || !before.Modes.Contains(requested))
            throw new IOException("当前采集屏已改变，或主机不再提供此桌面分辨率。");
        if (before.Current == requested && MatchesSize(before.EncodedVideo, requested)) return before;

        var action = state.CaptureDesktop is not null ? "resize-display-stream" : "resize-stream";
        var confirmed = await ReadLiveSessionAsync(endpoint, port, client,
            new { sessionId, action, key = before.Key, requested.Width, requested.Height }, token);
        if (FindLiveDesktop(confirmed) is not { } after || !SameId(after.Key, before.Key) ||
            after.Current != requested || !MatchesSize(after.EncodedVideo, requested))
            throw new IOException("主机没有确认桌面与串流画面均切换到所选分辨率。");
        return after;
    }

    private static void ValidateLiveSession(string sessionId)
    {
        if (!Guid.TryParseExact(sessionId, "D", out _))
            throw new ArgumentException("Invalid stream session ID.", nameof(sessionId));
    }

    private static async Task<LiveSessionDisplayState> ReadLiveSessionAsync<T>(HostEndpoint endpoint, int port,
        HttpClient client, T payload, CancellationToken token)
    {
        var address = HttpsEndpoint(endpoint, port, "/v1/displays/session");
        using var request = new HttpRequestMessage(HttpMethod.Post, address) { Content = JsonContent.Create(payload, options: Json) };
        // The Companion HTTP/1.1 reader requires a known Content-Length.
        await request.Content.LoadIntoBufferAsync(8192).ConfigureAwait(false);
        using var response = await client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, token);
        if (response.StatusCode == HttpStatusCode.Conflict)
        {
            var payloadText = await ReadBounded(response, 4096, token);
            string? reason = null;
            try
            {
                using var error = JsonDocument.Parse(payloadText);
                if (error.RootElement.ValueKind == JsonValueKind.Object &&
                    error.RootElement.TryGetProperty("error", out var value) && value.ValueKind == JsonValueKind.String)
                    reason = value.GetString();
            }
            catch (JsonException) { }
            throw new IOException(reason switch {
                "outputs_changed" => "主机的显示器状态已改变。请刷新后重试。",
                "output_restore_pending" => "主机正在恢复桌面，请稍后刷新。",
                "display_mode_unavailable" => "主机无法应用所选的显示模式。",
                "output_protected" => "当前采集屏不支持此操作。",
                _ => "主机无法应用此显示设置。"
            });
        }
        CheckResponse(response);
        return JsonSerializer.Deserialize<LiveSessionDisplayState>(await ReadBounded(response, 128 * 1024, token), Json)
            ?? throw new IOException("主机未返回当前会话的显示器状态。");
    }

    private static LiveCaptureTarget[] FindLiveCaptures(LiveSessionDisplayState state, HostDisplayInventory inventory)
    {
        if (!inventory.SupportsLiveSessionDisplays || FindActiveCapture(state) is null) return [];
        var active = state.Outputs!.Where(output => output is { Active: true } && IsCaptureKey(output.Key)).ToArray();
        var options = new List<LiveCaptureTarget>();
        foreach (var output in active)
        {
            if (active.Count(item => SameId(item.Key, output.Key)) != 1) continue;
            // Older Windows Hosts report the GameStream GUID and the topology key on
            // separate endpoints. Associate them only when the label uniquely identifies
            // a physical or virtual output in both inventories.
            var matches = inventory.SupportsSessionOutputKeys
                ? inventory.Displays.Where(display => SameId(display.SessionOutputKey, output.Key) && display.IsVirtual == output.Virtual)
                : active.Count(item => SameOutputLabel(item, output.Name, output.Virtual)) == 1
                    ? inventory.Displays.Where(display => display.IsVirtual == output.Virtual && SameId(display.Name, output.Name))
                    : [];
            var devices = matches.Take(2).ToArray();
            if (devices is [{ Width: > 0, Height: > 0 } device] && Guid.TryParse(device.DeviceId, out _))
                options.Add(new LiveCaptureTarget(device.DeviceId, output.Key!, device.Name, output.Virtual, output.Capture,
                    device.CaptureIndex));
        }
        // Suppress two rows that resolve to the same GameStream capture target.
        return options.GroupBy(option => option.DeviceId, StringComparer.OrdinalIgnoreCase)
            .Where(group => group.Count() == 1).Select(group => group.Single()).ToArray();
    }

    private static bool SameOutputLabel(LiveSessionOutputResponse output, string? name, bool isVirtual) =>
        output.Virtual == isVirtual && !string.IsNullOrWhiteSpace(name) && SameId(output.Name, name);

    private static LiveSessionOutputResponse? FindActiveCapture(LiveSessionDisplayState state)
    {
        if (state.Outputs is not { } outputs) return null;
        var reported = outputs.Where(output => output is { Capture: true, Active: true }).Take(2).ToArray();
        return reported is [var capture] && IsCaptureKey(capture.Key) &&
            outputs.Count(output => SameId(output?.Key, capture.Key)) == 1 ? capture : null;
    }

    private static LiveDesktopTarget? FindLiveDesktop(LiveSessionDisplayState state)
    {
        if (FindActiveCapture(state) is not { } capture || !IsEncodedMode(state.EncodedVideo))
            return null;
        var desktop = state.CaptureDesktop ?? (capture.Virtual ? state.VirtualDesktop : null);
        if (desktop?.Current is not { Width: > 0, Height: > 0, Fps: >= 0 } actual ||
            desktop.Modes is not { Length: > 0 } advertised || !SameId(desktop.Key, capture.Key))
            return null;
        var modes = advertised.Where(mode => mode is { Width: >= 320 and <= 8192, Height: >= 240 and <= 8192 }
                && mode.Fps == actual.Fps && (mode.Width & 1) == 0 && (mode.Height & 1) == 0)
            .Distinct().OrderBy(mode => mode.Width).ThenBy(mode => mode.Height).ToArray();
        return new LiveDesktopTarget(desktop.Key, actual, modes, state.EncodedVideo!, capture.Virtual);
    }

    private static bool MatchesSize(HostDisplayMode left, HostDisplayMode right) =>
        left.Width == right.Width && left.Height == right.Height;

    private static bool IsEncodedMode(HostDisplayMode? mode) =>
        mode is { Width: >= 320 and <= 8192, Height: >= 240 and <= 8192, Fps: >= 15 and <= 240 };

    private static bool SameId(string? left, string? right) =>
        string.Equals(left, right, StringComparison.OrdinalIgnoreCase);

    private static bool IsCaptureKey(string? value) => value is { Length: 64 } && value.All(Uri.IsHexDigit);
}
