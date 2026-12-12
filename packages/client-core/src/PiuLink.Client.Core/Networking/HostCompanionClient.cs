using PiuLink.Client.Core.Streaming;
using System.Net;
using System.Text;
using System.Text.Json;
using PiuLink.Client.Core.Models;

namespace PiuLink.Client.Core.Networking;

public sealed record HostDisplay(int CaptureIndex, string DeviceId, string Name, bool IsPrimary, bool IsVirtual,
    int? Width, int? Height, bool IsSelected, int? ScalePercent = null, int[]? ScaleOptions = null, HostDisplayMode[]? Modes = null,
    string? SessionOutputKey = null)
{
    public bool SupportsExclusiveCapture { get; init; } = true;
    public string Label => $"{Name} · {(IsVirtual ? "虚拟屏幕" : "物理屏幕")} · {CaptureIndex + 1}";
}
public sealed record HostDisplayMode(int Width, int Height, int Fps) { public string Resolution => $"{Width}x{Height}"; }
public sealed record HostResolution(int Width, int Height) { public string Id => $"{Width}x{Height}"; }
public sealed record HostManagedDisplay(string DeviceId);
public sealed record HostDisplayInventory(bool ExclusiveDisplay, HostDisplay[] Displays, HostResolution[] VirtualResolutions,
    int[] VirtualRefreshRates, bool SupportsWindowGathering = false, bool SupportsDisplayScaling = false,
    bool SupportsVirtualDesktopResize = false, bool SupportsSessionDisplays = false, bool SupportsSessionOutputKeys = false)
{
    public bool SupportsLiveSessionDisplays => SupportsSessionDisplays || SupportsVirtualDesktopResize;
    public HostManagedDisplay? ManagedVirtualDisplay { get; init; }
}
public sealed record VirtualDesktopSettings(string Key, HostDisplayMode Current, HostDisplayMode[] Modes);

public sealed class RetainedDisplayRouteException() : IOException("电脑仍保留原应用。可用原屏幕恢复，或先结束应用再更换屏幕。");

public sealed partial class HostCompanionClient : IDisposable
{
    private readonly HttpClient _http;
    private readonly bool _ownsClient;
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web);
    public HostCompanionClient(HttpClient? http = null) {
        _ownsClient = http is null;
        _http = http ?? new HttpClient(new HttpClientHandler { AllowAutoRedirect = false, UseProxy = false }) { Timeout = TimeSpan.FromSeconds(25) };
    }
    internal const int DefaultPort = 48011;
    private const string WindowsSuperScreenId = "2be77985-808d-4ab4-8d1a-4428aa45642c";

    public static Uri Endpoint(HostEndpoint host, string path) => new UriBuilder("http", host.Host, DefaultPort, path).Uri;

    private static Uri HttpsEndpoint(HostEndpoint host, int port, string path) =>
        new UriBuilder("https", host.Host, port, path).Uri;

    private async Task<GameStreamSessionControl?> OpenPairedAsync(HostEndpoint endpoint, CancellationToken token) =>
        _ownsClient ? await GameStreamSessionControl.ConnectAsync(endpoint, token).ConfigureAwait(false) : null;
    public static HostDisplayInventory ParseInventory(string json) {
        var value = JsonSerializer.Deserialize<HostDisplayInventory>(json, Json) ?? throw new IOException("Host 屏幕数据为空。");
        if (value.Displays is null || value.Displays.Length == 0 || value.VirtualResolutions is null || value.VirtualRefreshRates is null ||
            value.Displays.Any(d => string.IsNullOrWhiteSpace(d.DeviceId) || d.CaptureIndex < 0 || !HasValidOptionalDimensions(d)) ||
            value.Displays.Select(d => d.DeviceId).Distinct(StringComparer.OrdinalIgnoreCase).Count() != value.Displays.Length ||
            value.VirtualResolutions.Any(mode => mode.Width is < 100 or > 99999 || mode.Height is < 100 or > 99999) ||
            value.VirtualResolutions.Select(mode => mode.Id).Distinct(StringComparer.Ordinal).Count() != value.VirtualResolutions.Length ||
            value.VirtualRefreshRates.Any(rate => rate is < 10 or > 480) ||
            value.VirtualRefreshRates.Distinct().Count() != value.VirtualRefreshRates.Length ||
            value.Displays.Any(display => display.ScalePercent.HasValue && !IsWindowsScale(display.ScalePercent.Value)) ||
            value.Displays.Any(display => (display.ScaleOptions ?? []).Any(option => !IsWindowsScale(option)) ||
                (display.ScaleOptions ?? []).Distinct().Count() != (display.ScaleOptions ?? []).Length) ||
            value.Displays.Any(display => (display.Modes ?? []).Any(mode => mode.Width < 100 || mode.Height < 100 || mode.Fps is < 30 or > 480)))
            throw new IOException("Host 屏幕数据格式不受支持，请更新 Host。");
        return value with { Displays = value.Displays.Select(d => (string.IsNullOrWhiteSpace(d.Name)
            ? d with { Name = $"Display {d.CaptureIndex + 1}" } : d) with
            { ScaleOptions = d.ScaleOptions ?? [], Modes = d.Modes ?? [] }).ToArray() };
    }

    private static bool IsWindowsScale(int value) => value is
        100 or 125 or 150 or 175 or 200 or 225 or 250 or 300 or 350 or 400 or 450 or 500;

    private static bool HasValidOptionalDimensions(HostDisplay display) =>
        (display.Width is null && display.Height is null) ||
        (display.Width is >= 100 and <= 99999 && display.Height is >= 100 and <= 99999);
    public async Task<HostDisplayInventory> GetInventoryAsync(HostEndpoint endpoint, CancellationToken token) {
        using var paired = await OpenPairedAsync(endpoint, token);
        return await ReadInventoryAsync(endpoint, paired?.CompanionPort ?? DefaultPort, paired?.Client ?? _http, token);
    }

    public Task<HostDisplayInventory> GetInventoryAsync(Streaming.GameStreamSessionControl control, CancellationToken token) =>
        ReadInventoryAsync(control.Endpoint, control.CompanionPort, control.Client, token);

    public async Task<(HostDisplayInventory Inventory, Streaming.GameStreamSessionControl Control)> GetStreamingInventoryAsync(
        HostEndpoint endpoint, CancellationToken token)
    {
        var control = await Streaming.GameStreamSessionControl.ConnectAsync(endpoint, token);
        try
        {
            return (await GetInventoryAsync(control, token), control);
        }
        catch
        {
            control.Dispose();
            throw;
        }
    }

    private static async Task<HostDisplayInventory> ReadInventoryAsync(HostEndpoint endpoint, int port, HttpClient http, CancellationToken token)
    {
        using var response = await http.GetAsync(HttpsEndpoint(endpoint, port, "/v1/displays"), HttpCompletionOption.ResponseHeadersRead, token);
        CheckResponse(response);
        return ParseInventory(await ReadBounded(response, 128 * 1024, token));
    }

    public static HostDisplay? ResolveDisplay(HostDisplayInventory inventory, string? displayId) =>
        !string.IsNullOrEmpty(displayId)
            ? inventory.Displays.FirstOrDefault(display => string.Equals(display.DeviceId, displayId, StringComparison.OrdinalIgnoreCase))
                ?? throw new IOException("所选屏幕已断开，请重新选择要分享的屏幕。")
            : inventory.Displays.FirstOrDefault(display => display.IsPrimary && !display.IsVirtual)
                ?? inventory.Displays.FirstOrDefault(display => !display.IsVirtual)
                ?? inventory.Displays.FirstOrDefault(display => display.IsVirtual);

    public static HostDisplay ResolvePrivacyDisplay(HostDisplayInventory inventory, StreamProfile profile)
    {
        var virtualDisplays = inventory.Displays.Where(display => display is { IsVirtual: true, SupportsExclusiveCapture: true }).ToArray();
        if (virtualDisplays.Length == 0)
            throw new InvalidOperationException("隐私屏需要 Host 提供支持独占捕获的虚拟显示器。");
        return virtualDisplays.FirstOrDefault(display => (display.Modes ?? []).Any(mode =>
            mode.Resolution == profile.Resolution && mode.Fps == profile.FramesPerSecond))
            ?? throw new InvalidOperationException("虚拟屏不支持当前分辨率或帧率，请在画面设置中调整后重试。");
    }

    public static HostDisplay? ResolveStreamDisplay(HostDisplayInventory inventory, string? displayId, StreamProfile profile)
    {
        var display = ResolveDisplay(inventory, displayId);
        if (profile.GatherWindows && display is { IsVirtual: false } && !inventory.SupportsWindowGathering)
            throw new InvalidOperationException("请更新 Host，以使用集中窗口功能。");
        if (display is null && profile.GatherWindows)
            throw new InvalidOperationException("没有可用于集中窗口的物理屏幕。");
        if (display is { IsVirtual: true, SupportsExclusiveCapture: true } && !(display.Modes ?? []).Any(mode =>
            mode.Resolution == profile.Resolution && mode.Fps == profile.FramesPerSecond))
            throw new InvalidOperationException("该虚拟屏幕不支持当前分辨率或帧率，请从 Host 提供的选项中选择。");
        return display;
    }

    public static Dictionary<string, object?> Selection(HostDisplay? display, StreamProfile profile) {
        profile.Validate();
        bool exclusive = display is { IsVirtual: true, SupportsExclusiveCapture: true };
        var request = new Dictionary<string, object?> { ["deviceId"] = display?.DeviceId, ["exclusive"] = exclusive };
        if (display is { IsVirtual: false } && profile.GatherWindows) request["gatherWindows"] = true;
        if ((display is { IsVirtual: false } || exclusive) && profile.DisplayScalePercent > 0)
            request["scalePercent"] = profile.DisplayScalePercent;
        if (exclusive) {
            var dimensions = profile.Resolution.Split('x');
            request["width"] = int.Parse(dimensions[0]); request["height"] = int.Parse(dimensions[1]);
            request["fps"] = profile.FramesPerSecond;
        }
        return request;
    }
    public async Task<string> PrepareAsync(HostEndpoint endpoint, HostDisplay? display, StreamProfile profile, CancellationToken token, string? accessPermit = null, Guid? scopedRequest = null) {
        using var paired = await OpenPairedAsync(endpoint, token);
        return await PrepareAsync(endpoint, paired?.CompanionPort ?? DefaultPort, paired?.Client ?? _http, null, display, profile, token, accessPermit, registerForEngine: scopedRequest == null, scopedRequest: scopedRequest);
    }

    public Task<string> PrepareAsync(Streaming.GameStreamSessionControl control, HostDisplay? display, StreamProfile profile,
        CancellationToken token, string? accessPermit = null, bool registerForEngine = true) =>
        PrepareAsync(control.Endpoint, control.CompanionPort, control.Client, control, display, profile, token, accessPermit, registerForEngine);

    private static async Task<string> PrepareAsync(HostEndpoint endpoint, int port, HttpClient http, Streaming.GameStreamSessionControl? control,
        HostDisplay? display, StreamProfile profile, CancellationToken token, string? accessPermit, bool registerForEngine, Guid? scopedRequest = null) {
        var selection = Selection(display, profile);
        string sessionId = (scopedRequest ?? Guid.NewGuid()).ToString();
        selection["requestId"] = sessionId;
        if (accessPermit != null) selection["accessPermit"] = accessPermit;
        control?.RememberPreparedRequest(sessionId);
        if (registerForEngine) Streaming.GameStreamHttpClient.PreparedRequests[endpoint.Host] = sessionId;
        for (int attempt = 0; ; attempt++) {
            var payload = JsonSerializer.Serialize(selection, Json);
            using var request = new HttpRequestMessage(HttpMethod.Post, HttpsEndpoint(endpoint, port, "/v1/displays/select")) {
                Content = new StringContent(payload, Encoding.UTF8, "application/json")
            };
            using var response = await http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, token);
            if (response.StatusCode == HttpStatusCode.Conflict) {
                var body = await ReadBounded(response, 4096, token);
                string? reason = null;
                try {
                    using var failure = JsonDocument.Parse(body);
                    if (failure.RootElement.TryGetProperty("error", out var value)) reason = value.GetString();
                } catch (JsonException) { }
                if (reason == "display_recovery_failed") throw new IOException("请在 Host 的显示设置中点击“修复桌面布局”，再重新连接。");
                if (reason == "retained_application")
                    throw new RetainedDisplayRouteException();
                if (reason == "display_mode_unavailable")
                    throw new IOException("Host 屏幕不支持当前分辨率、帧率或显示模式。");
                if (!string.IsNullOrEmpty(reason) && reason is not ("stream_active" or "display_recovering"))
                    throw new IOException($"Host 无法准备屏幕（{reason}）。");
                if (accessPermit != null) throw new IOException("主机正在使用或恢复桌面。请稍后重新连接。");
                if (attempt < 39) { await Task.Delay(500, token); continue; }
                throw new IOException(reason == "display_recovering" ? "Host 仍在恢复屏幕，请稍后重试。" : "Host 仍有串流连接，请稍后重试。");
            }
            CheckResponse(response);
            using var json = JsonDocument.Parse(await ReadBounded(response, 4096, token));
            if (!json.RootElement.TryGetProperty("status", out var status) || status.GetString() != "ready")
                throw new IOException("Host 尚未确认屏幕准备完成。");
            return sessionId;
        }
    }

    public sealed record LiveStreamMode(string Key, HostDisplayMode Mode);
    public record LiveDesktopDisplay(string Key, HostDisplayMode Current, IReadOnlyList<HostDisplayMode> Modes);
    public sealed record LivePhysicalDisplay(string Key, HostDisplayMode Current, IReadOnlyList<HostDisplayMode> Modes)
        : LiveDesktopDisplay(Key, Current, Modes);
    public sealed record LiveSessionOutput(string Key, string Name, bool Active, bool Virtual, bool Capture,
        bool CaptureAllowed, bool RemoveAllowed);
    public sealed record LiveSessionModes(LiveStreamMode? Stream, LivePhysicalDisplay? Physical)
    {
        public LiveDesktopDisplay? Virtual { get; init; }
        public IReadOnlyList<LiveSessionOutput> Outputs { get; init; } = [];
        public string? CaptureKey { get; init; }
        public bool CaptureUnidentified { get; init; }
        public int? VirtualCount { get; init; }
        public string? CreateStatus { get; init; }
        public bool CanCreateVirtualDisplay => CreateStatus == "available" && VirtualCount is >= 0 and < 16 &&
            Outputs.Any(output => output.Active && output.Capture && !output.Virtual);
        internal HostResolution? EncodedSize { get; init; }
    }

    public async Task<bool> SupportsSessionDisplayAsync(Streaming.GameStreamSessionControl control, CancellationToken token)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(3));
        using var response = await SendSessionDisplayAsync(control,
            new { sessionId = Guid.NewGuid().ToString("D"), action = "list" }, deadline.Token).ConfigureAwait(false);
        return response.StatusCode == HttpStatusCode.Forbidden &&
            await ReadSessionErrorAsync(response, deadline.Token).ConfigureAwait(false) == "session_required";
    }

    public async Task<LiveStreamMode?> ReadLiveStreamModeAsync(Streaming.GameStreamSessionControl control,
        string sessionId, CancellationToken token) =>
        (await ReadLiveSessionModesAsync(control, sessionId, token).ConfigureAwait(false))?.Stream;

    public async Task<LiveSessionModes?> ReadLiveSessionModesAsync(Streaming.GameStreamSessionControl control,
        string sessionId, CancellationToken token)
    {
        ValidateSessionId(sessionId);
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(5));
        using var response = await SendSessionDisplayAsync(control,
            new { sessionId, action = "list" }, deadline.Token).ConfigureAwait(false);
        if (response.StatusCode == HttpStatusCode.NotFound) return null;
        if (response.StatusCode == HttpStatusCode.Forbidden &&
            await ReadSessionErrorAsync(response, deadline.Token).ConfigureAwait(false) == "session_required") return null;
        if (response.StatusCode == HttpStatusCode.Conflict &&
            await ReadSessionErrorAsync(response, deadline.Token).ConfigureAwait(false) is "display_switching" or "outputs_changed") return null;
        CheckResponse(response);
        return ParseLiveSessionModes(await ReadBounded(response, 128 * 1024, deadline.Token).ConfigureAwait(false),
            reportUnidentifiedCapture: true);
    }

    public async Task<LiveStreamMode> ChangeLiveStreamModeAsync(Streaming.GameStreamSessionControl control,
        string sessionId, string key, HostDisplayMode requested, CancellationToken token) =>
        (await ChangeLiveSessionStreamModeAsync(control, sessionId, key, requested, token).ConfigureAwait(false)).Stream!;

    public async Task<LiveSessionModes> ChangeLiveSessionStreamModeAsync(Streaming.GameStreamSessionControl control,
        string sessionId, string key, HostDisplayMode requested, CancellationToken token)
    {
        ValidateSessionId(sessionId);
        if (!IsOutputKey(key)) throw new ArgumentException("Invalid captured output key.", nameof(key));
        if (requested is null || !IsStreamMode(requested))
            throw new ArgumentException("Invalid stream mode.", nameof(requested));
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(15));
        using var response = await SendSessionDisplayAsync(control, new
        {
            sessionId,
            action = "stream-mode",
            key,
            width = requested.Width,
            height = requested.Height,
            fps = requested.Fps
        }, deadline.Token).ConfigureAwait(false);
        if (response.StatusCode == HttpStatusCode.Conflict)
        {
            string message = await ReadSessionErrorAsync(response, deadline.Token).ConfigureAwait(false) switch
            {
                "display_mode_unavailable" or "unsupported_stream_mode" => "Host 不支持所选串流分辨率或帧率。",
                "outputs_changed" or "display_switching" => "Host 正在切换或已更换画面。请刷新后重试。",
                _ => "Host 暂时无法切换串流模式。"
            };
            throw new HttpRequestException(message, null, response.StatusCode);
        }
        CheckResponse(response);
        var actual = ParseLiveSessionModes(await ReadBounded(response, 128 * 1024, deadline.Token).ConfigureAwait(false));
        if (actual?.Stream is not { } stream || !string.Equals(key, stream.Key, StringComparison.OrdinalIgnoreCase) ||
            stream.Mode != requested)
            throw new IOException("Host 回读的串流模式与所选屏幕、分辨率或帧率不一致。");
        return actual;
    }

    public Task<LiveSessionModes> ChangeLivePhysicalDisplayAsync(Streaming.GameStreamSessionControl control,
        string sessionId, LiveSessionModes current, HostDisplayMode requested, CancellationToken token) =>
        ChangeLiveDesktopDisplayAsync(control, sessionId, current, requested, virtualDisplay: false, token);

    public Task<LiveSessionModes> ChangeLiveVirtualDisplayModeAsync(Streaming.GameStreamSessionControl control,
        string sessionId, LiveSessionModes current, HostDisplayMode requested, CancellationToken token) =>
        ChangeLiveDesktopDisplayAsync(control, sessionId, current, requested, virtualDisplay: true, token);

    private static async Task<LiveSessionModes> ChangeLiveDesktopDisplayAsync(Streaming.GameStreamSessionControl control,
        string sessionId, LiveSessionModes current, HostDisplayMode requested, bool virtualDisplay, CancellationToken token)
    {
        ValidateSessionId(sessionId);
        var capture = virtualDisplay ? current.Virtual : current.Physical;
        if (capture is null || !IsOutputKey(capture.Key) ||
            requested is null || requested == capture.Current || !IsModeSize(requested.Width, requested.Height) ||
            !IsDesktopRefreshRate(requested.Fps) ||
            requested.Fps != capture.Current.Fps || !capture.Modes.Contains(requested))
            throw new ArgumentException("The mode is not advertised for this captured display.", nameof(requested));
        string displayName = virtualDisplay ? "虚拟屏幕" : "物理屏幕";
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(15));
        using var response = await SendSessionDisplayAsync(control, new
        {
            sessionId,
            action = virtualDisplay ? "resize-stream" : "resize-display-stream",
            key = capture.Key,
            width = requested.Width,
            height = requested.Height
        }, deadline.Token).ConfigureAwait(false);
        if (response.StatusCode == HttpStatusCode.Conflict)
        {
            string message = await ReadSessionErrorAsync(response, deadline.Token).ConfigureAwait(false) switch
            {
                "display_mode_unavailable" => $"Host 未能应用所选{displayName}分辨率。",
                "outputs_changed" or "display_switching" => "Host 正在切换或已更换屏幕。请刷新后重试。",
                "output_protected" => $"Host 当前无法更改正在分享的{displayName}。",
                "output_restore_pending" => "Host 正在恢复屏幕设置。恢复后请读取当前画面。",
                _ => $"Host 暂时无法切换{displayName}分辨率。"
            };
            throw new HttpRequestException(message, null, response.StatusCode);
        }
        CheckResponse(response);
        var actual = ParseLiveSessionModes(await ReadBounded(response, 128 * 1024, deadline.Token).ConfigureAwait(false));
        var desktop = virtualDisplay ? actual?.Virtual : actual?.Physical;
        if (actual is null || desktop is null || !string.Equals(capture.Key, desktop.Key, StringComparison.OrdinalIgnoreCase) ||
            desktop.Current != requested || actual.EncodedSize != new HostResolution(requested.Width, requested.Height) ||
            (current.Stream is { } prior && actual.Stream?.Mode.Fps != prior.Mode.Fps))
            throw new IOException($"Host 回读的{displayName}或串流画面与所选分辨率不一致。");
        return actual;
    }

    public async Task<LiveSessionModes> CreateLiveVirtualDisplayAsync(Streaming.GameStreamSessionControl control,
        string sessionId, LiveSessionModes current, CancellationToken token)
    {
        if (!current.CanCreateVirtualDisplay)
            throw new ArgumentException("Virtual display creation is not advertised.", nameof(current));
        var actual = await ChangeSessionOutputAsync(control, sessionId,
            new { sessionId, action = "create", expectedCount = current.VirtualCount!.Value }, token).ConfigureAwait(false);
        var previous = current.Outputs.Where(output => output.Virtual).Select(output => output.Key)
            .ToHashSet(StringComparer.OrdinalIgnoreCase);
        var latest = actual.Outputs.Where(output => output.Virtual).Select(output => output.Key)
            .ToHashSet(StringComparer.OrdinalIgnoreCase);
        if (!string.Equals(actual.CaptureKey, current.CaptureKey, StringComparison.OrdinalIgnoreCase) ||
            !previous.IsProperSubsetOf(latest) ||
            (actual.VirtualCount is { } count && count != current.VirtualCount + 1))
            throw new IOException("Host 尚未确认创建了新的虚拟屏幕。");
        return actual;
    }

    public async Task<LiveSessionModes> CaptureLiveSessionOutputAsync(Streaming.GameStreamSessionControl control,
        string sessionId, LiveSessionModes current, string key, CancellationToken token)
    {
        if (!IsOutputKey(key) || !current.Outputs.Any(output => output.Active && !output.Capture && output.CaptureAllowed &&
            string.Equals(output.Key, key, StringComparison.OrdinalIgnoreCase)))
            throw new ArgumentException("Capture switching is not advertised for this output.", nameof(key));
        var actual = await ChangeSessionOutputAsync(control, sessionId,
            new { sessionId, action = "capture", key }, token).ConfigureAwait(false);
        if (!string.Equals(actual.CaptureKey, key, StringComparison.OrdinalIgnoreCase) ||
            (current.EncodedSize is { } size && actual.EncodedSize != size) ||
            (current.Stream is { } stream && actual.Stream?.Mode.Fps != stream.Mode.Fps))
            throw new IOException("Host 尚未确认已切换到所选屏幕。");
        return actual;
    }

    public async Task<LiveSessionModes> RemoveLiveVirtualDisplayAsync(Streaming.GameStreamSessionControl control,
        string sessionId, LiveSessionModes current, string key, CancellationToken token)
    {
        if (!IsOutputKey(key) || !current.Outputs.Any(output => output.Virtual && !output.Capture && output.RemoveAllowed &&
            string.Equals(output.Key, key, StringComparison.OrdinalIgnoreCase)))
            throw new ArgumentException("Removal is not advertised for this virtual output.", nameof(key));
        var actual = await ChangeSessionOutputAsync(control, sessionId,
            new { sessionId, action = "disable", key }, token).ConfigureAwait(false);
        if (actual.Outputs.Any(output => string.Equals(output.Key, key, StringComparison.OrdinalIgnoreCase)) ||
            !string.Equals(actual.CaptureKey, current.CaptureKey, StringComparison.OrdinalIgnoreCase))
            throw new IOException("Host 尚未确认已移除所选虚拟屏幕。");
        return actual;
    }

    public async Task<bool?> ReadWindowsSuperScreenAsync(Streaming.GameStreamSessionControl control,
        LiveSessionModes current, CancellationToken token)
    {
        if (current.CreateStatus != "managed") return null;
        var inventory = await GetInventoryAsync(control, token).ConfigureAwait(false);
        if (!inventory.SupportsSessionDisplays ||
            !string.Equals(inventory.ManagedVirtualDisplay?.DeviceId, WindowsSuperScreenId, StringComparison.OrdinalIgnoreCase))
            return null;
        var capture = current.Outputs.SingleOrDefault(output => output.Capture);
        if (capture is not { Active: true } || (inventory.ExclusiveDisplay && !capture.Virtual) ||
            current.Outputs.Any(output => output.Active && !output.Virtual) == inventory.ExclusiveDisplay) return null;
        return inventory.ExclusiveDisplay;
    }

    public async Task<LiveSessionModes> ChangeWindowsSuperScreenAsync(Streaming.GameStreamSessionControl control,
        string sessionId, LiveSessionModes current, bool enable, CancellationToken token)
    {
        ValidateSessionId(sessionId);
        if (await ReadWindowsSuperScreenAsync(control, current, token).ConfigureAwait(false) is not bool before || before == enable)
            throw new IOException("当前超级屏状态已过期。请读取当前画面后重试。");
        var actual = await ChangeSessionOutputAsync(control, sessionId, enable
            ? new { sessionId, action = "enter-super-screen", key = WindowsSuperScreenId }
            : (object)new { sessionId, action = "exit-super-screen" }, token, TimeSpan.FromSeconds(30)).ConfigureAwait(false);
        if (await ReadWindowsSuperScreenAsync(control, actual, token).ConfigureAwait(false) != enable ||
            actual.Outputs.SingleOrDefault(output => output.Capture) is not { Active: true } capture ||
            capture.Virtual != enable || actual.EncodedSize is null ||
            actual.Outputs.Any(output => output.Active && !output.Virtual) == enable)
            throw new IOException("Host 尚未确认切换后的屏幕和编码画面。");
        return actual;
    }

    private static async Task<LiveSessionModes> ChangeSessionOutputAsync(Streaming.GameStreamSessionControl control,
        string sessionId, object payload, CancellationToken token, TimeSpan? timeout = null)
    {
        ValidateSessionId(sessionId);
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(timeout ?? TimeSpan.FromSeconds(15));
        using var response = await SendSessionDisplayAsync(control, payload, deadline.Token).ConfigureAwait(false);
        if (response.StatusCode == HttpStatusCode.Conflict)
        {
            string message = await ReadSessionErrorAsync(response, deadline.Token).ConfigureAwait(false) switch
            {
                "outputs_changed" or "display_switching" => "Host 的屏幕状态已变更。请读取当前画面后重试。",
                "output_protected" => "Host 当前无法更改所选屏幕。",
                "creation_unconfirmed" => "Host 尚未确认创建了新的虚拟屏幕。",
                "output_restore_pending" => "Host 正在恢复屏幕设置。恢复后请读取当前画面。",
                _ => "Host 暂时无法更改串流屏幕。"
            };
            throw new HttpRequestException(message, null, response.StatusCode);
        }
        CheckResponse(response);
        return ParseLiveSessionModes(await ReadBounded(response, 128 * 1024, deadline.Token).ConfigureAwait(false))
            ?? throw new IOException("Host 尚未确认当前捕获的屏幕。");
    }

    private static async Task<HttpResponseMessage> SendSessionDisplayAsync(Streaming.GameStreamSessionControl control,
        object payload, CancellationToken token)
    {
        using var request = new HttpRequestMessage(HttpMethod.Post,
            HttpsEndpoint(control.Endpoint, control.CompanionPort, "/v1/displays/session"))
        {
            Content = new StringContent(JsonSerializer.Serialize(payload, Json), Encoding.UTF8, "application/json")
        };
        return await control.Client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, token).ConfigureAwait(false);
    }

    private static async Task<string?> ReadSessionErrorAsync(HttpResponseMessage response, CancellationToken token)
    {
        var body = await ReadBounded(response, 4096, token).ConfigureAwait(false);
        try
        {
            using var document = JsonDocument.Parse(body);
            var root = document.RootElement;
            if (root.ValueKind != JsonValueKind.Object) return null;
            var errors = root.EnumerateObject().Where(property => property.NameEquals("error")).ToArray();
            return errors is [{ Value.ValueKind: JsonValueKind.String }] ? errors[0].Value.GetString() : null;
        }
        catch (JsonException) { return null; }
    }

    private static LiveSessionModes? ParseLiveSessionModes(string body, bool reportUnidentifiedCapture = false)
    {
        var invalid = () => new IOException("Host 返回的当前串流模式无效。");
        try
        {
            using var document = JsonDocument.Parse(body);
            var root = document.RootElement;
            if (root.ValueKind != JsonValueKind.Object || !UniqueProperties(root) ||
                !root.TryGetProperty("outputs", out var outputs) || outputs.ValueKind != JsonValueKind.Array)
                throw invalid();
            JsonElement? capture = null;
            var keys = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var sessionOutputs = new List<LiveSessionOutput>();
            foreach (var output in outputs.EnumerateArray())
            {
                if (output.ValueKind != JsonValueKind.Object || !UniqueProperties(output) || !output.TryGetProperty("capture", out var captured) ||
                    captured.ValueKind is not (JsonValueKind.True or JsonValueKind.False))
                    throw invalid();
                if (output.TryGetProperty("key", out var value) && value.ValueKind == JsonValueKind.String &&
                    !keys.Add(value.GetString()!))
                    throw invalid();
                if (value.ValueKind == JsonValueKind.String && IsOutputKey(value.GetString()) &&
                    output.TryGetProperty("active", out var rowActive) && rowActive.ValueKind is JsonValueKind.True or JsonValueKind.False &&
                    output.TryGetProperty("virtual", out var rowVirtual) && rowVirtual.ValueKind is JsonValueKind.True or JsonValueKind.False)
                {
                    string? name = output.TryGetProperty("name", out var rowName) && rowName.ValueKind == JsonValueKind.String
                        ? rowName.GetString() : null;
                    sessionOutputs.Add(new(value.GetString()!, name is { Length: > 0 and <= 160 } && !name.Any(char.IsControl)
                        ? name : "屏幕", rowActive.GetBoolean(), rowVirtual.GetBoolean(), captured.GetBoolean(),
                        IsSet(output, "captureAllowed"), IsSet(output, "removeAllowed")));
                }
                if (!captured.GetBoolean()) continue;
                if (capture.HasValue) throw invalid();
                capture = output;
            }
            if (capture is not { } active)
                return reportUnidentifiedCapture && sessionOutputs.Count == outputs.GetArrayLength() &&
                    sessionOutputs.Any(output => output.Active)
                    ? new LiveSessionModes(null, null) { CaptureUnidentified = true }
                    : null;
            if (!active.TryGetProperty("active", out var enabled) ||
                enabled.ValueKind != JsonValueKind.True || !active.TryGetProperty("key", out var id) ||
                id.ValueKind != JsonValueKind.String || !IsOutputKey(id.GetString()))
                return null;
            string key = id.GetString()!;
            var captureDesktop = ReadDesktopMode(root, "captureDesktop", key);
            var desktopKind = active.TryGetProperty("virtual", out var isVirtual) ? isVirtual.ValueKind : JsonValueKind.Undefined;
            var physical = desktopKind == JsonValueKind.False && captureDesktop is not null
                ? new LivePhysicalDisplay(key, captureDesktop.Current, captureDesktop.Modes) : null;
            var snapshot = new LiveSessionModes(null, physical)
            {
                Virtual = desktopKind == JsonValueKind.True ? ReadVirtualDesktopMode(root, key, captureDesktop) : null,
                CaptureKey = key,
                Outputs = sessionOutputs.AsReadOnly(),
                VirtualCount = root.TryGetProperty("virtualCount", out var count) && count.ValueKind == JsonValueKind.Number &&
                    count.TryGetInt32(out int number) && number is >= 0 and <= 16 ? number : null,
                CreateStatus = root.TryGetProperty("createStatus", out var status) && status.ValueKind == JsonValueKind.String
                    ? status.GetString() : null
            };
            if (!root.TryGetProperty("encodedVideo", out var video) || video.ValueKind == JsonValueKind.Null)
                return snapshot;
            if (video.ValueKind != JsonValueKind.Object || !UniqueProperties(video)) throw invalid();
            int frames = 0;
            if (video.TryGetProperty("fps", out var fps) && fps.ValueKind != JsonValueKind.Null &&
                (fps.ValueKind != JsonValueKind.Number || !fps.TryGetInt32(out frames))) throw invalid();
            var resolution = ReadModeResolution(video);
            if (resolution is not null && !IsModeSize(resolution.Width, resolution.Height)) resolution = null;
            // Older Windows Hosts can confirm the encoded size without reporting the frame rate.
            if (frames == 0) return snapshot with { EncodedSize = resolution };
            if (resolution is null) throw invalid();
            var mode = new HostDisplayMode(resolution.Width, resolution.Height, frames);
            if (!IsStreamMode(mode)) throw invalid();
            return snapshot with { Stream = new(key, mode), EncodedSize = resolution };
        }
        catch (JsonException error)
        {
            throw new IOException("Host 返回的当前串流模式无效。", error);
        }
    }

    private static bool IsSet(JsonElement value, string property) =>
        value.TryGetProperty(property, out var flag) && flag.ValueKind == JsonValueKind.True;

    private static LiveDesktopDisplay? ReadVirtualDesktopMode(JsonElement root, string key, LiveDesktopDisplay? captureDesktop)
    {
        if (ReadDesktopMode(root, "virtualDesktop", key) is not { } desktop) return null;
        if (root.GetProperty("virtualDesktop").TryGetProperty("resizeStreamAllowed", out var allowed))
            return allowed.ValueKind == JsonValueKind.True ? desktop : null;
        // Windows includes captureDesktop only when its encoder supports desktop and stream resize together.
        return captureDesktop?.Current == desktop.Current ? desktop : null;
    }

    private static LiveDesktopDisplay? ReadDesktopMode(JsonElement root, string property, string key)
    {
        if (!root.TryGetProperty(property, out var desktop) || desktop.ValueKind != JsonValueKind.Object ||
            !UniqueProperties(desktop) || !desktop.TryGetProperty("key", out var desktopKey) ||
            desktopKey.ValueKind != JsonValueKind.String ||
            !string.Equals(desktopKey.GetString(), key, StringComparison.OrdinalIgnoreCase) ||
            !desktop.TryGetProperty("current", out var current) || ReadDesktopMode(current) is not { } currentMode ||
            !desktop.TryGetProperty("modes", out var modes) || modes.ValueKind != JsonValueKind.Array)
            return null;
        var allowed = modes.EnumerateArray().Select(ReadDesktopMode).OfType<HostDisplayMode>()
            .Where(mode => mode.Fps == currentMode.Fps && IsModeSize(mode.Width, mode.Height)).Distinct().ToArray();
        return new(key, currentMode, allowed);
    }

    private static HostDisplayMode? ReadDesktopMode(JsonElement value)
    {
        if (value.ValueKind != JsonValueKind.Object || !UniqueProperties(value) ||
            ReadModeResolution(value) is not { Width: >= 100 and <= 99999, Height: >= 100 and <= 99999 } size ||
            !value.TryGetProperty("fps", out var fps) || fps.ValueKind != JsonValueKind.Number ||
            !fps.TryGetInt32(out int rate) || !IsDesktopRefreshRate(rate))
            return null;
        return new(size.Width, size.Height, rate);
    }

    private static HostResolution? ReadModeResolution(JsonElement value) =>
        value.TryGetProperty("width", out var width) && width.ValueKind == JsonValueKind.Number && width.TryGetInt32(out int w) &&
        value.TryGetProperty("height", out var height) && height.ValueKind == JsonValueKind.Number && height.TryGetInt32(out int h)
            ? new(w, h) : null;

    private static bool IsOutputKey(string? key) => key is { Length: 64 } && key.All(char.IsAsciiHexDigit);

    private static bool UniqueProperties(JsonElement value)
    {
        var names = new HashSet<string>(StringComparer.Ordinal);
        return value.EnumerateObject().All(property => names.Add(property.Name));
    }

    private static bool IsModeSize(int width, int height) =>
        width is >= 320 and <= 8192 && height is >= 240 and <= 8192 && width % 2 == 0 && height % 2 == 0;

    private static bool IsStreamMode(HostDisplayMode mode) =>
        IsModeSize(mode.Width, mode.Height) && mode.Fps is >= 15 and <= 240;

    private static bool IsDesktopRefreshRate(int rate) => rate is >= 0 and <= 480;

    private static void ValidateSessionId(string sessionId)
    {
        if (sessionId is not { Length: 36 } || !Guid.TryParseExact(sessionId, "D", out var id) || id == Guid.Empty)
            throw new ArgumentException("Invalid stream session ID.", nameof(sessionId));
    }

    public async Task<VirtualDesktopSettings> RequestVirtualDesktopAsync(HostEndpoint endpoint, string sessionId,
        CancellationToken token, string? key = null, HostDisplayMode? requested = null) {
        using var paired = await OpenPairedAsync(endpoint, token);
        var payload = JsonSerializer.Serialize(new { sessionId, action = requested == null ? "list" : "resize",
            key, width = requested?.Width, height = requested?.Height });
        using var request = new HttpRequestMessage(HttpMethod.Post, HttpsEndpoint(endpoint, paired?.CompanionPort ?? DefaultPort, "/v1/displays/session")) {
            Content = new StringContent(payload, Encoding.UTF8, "application/json")
        };
        using var response = await (paired?.Client ?? _http).SendAsync(request, HttpCompletionOption.ResponseHeadersRead, token);
        if (response.StatusCode == HttpStatusCode.Conflict)
            throw new IOException("Host 无法应用该分辨率，请重新查看当前虚拟屏的可用分辨率。");
        CheckResponse(response);
        using var json = JsonDocument.Parse(await ReadBounded(response, 128 * 1024, token));
        if (!json.RootElement.TryGetProperty("virtualDesktop", out var item) || item.ValueKind != JsonValueKind.Object ||
            item.Deserialize<VirtualDesktopSettings>(Json) is not { Key.Length: 64, Current: not null, Modes.Length: > 0 } desktop)
            throw new IOException("当前采集屏未提供可实时调整的虚拟桌面模式。");
        if (requested != null && (key != desktop.Key || requested.Width != desktop.Current.Width || requested.Height != desktop.Current.Height))
            throw new IOException("Host 回读的虚拟屏分辨率与所选分辨率不一致。");
        return desktop;
    }

    public async Task<HostDisplayMode> RequestLiveStreamModeAsync(HostEndpoint endpoint, string sessionId,
        int selection, CancellationToken token)
    {
        ValidateLiveSession(sessionId);
        if (selection is not (-1280 or -1920 or -2560 or -3840 or 24 or 30 or 45 or 60 or 90 or 120 or 144 or 165))
            throw new ArgumentOutOfRangeException(nameof(selection));

        using var paired = await OpenPairedAsync(endpoint, token);
        var client = paired?.Client ?? _http;
        int port = paired?.CompanionPort ?? DefaultPort;
        var state = await ReadLiveSessionAsync(endpoint, port, client, new { sessionId, action = "list" }, token);
        if (state.EncodedVideo is not { } current || !IsEncodedMode(current) ||
            FindActiveCapture(state)?.Key is not { } key)
            throw new IOException("当前主机或桌面尚未提供实时串流画面设置。");

        var target = selection > 0 ? current with { Fps = selection } : ResizeStreamMode(current, -selection);
        if (target == current) return current;
        if (target.Width is < 320 or > 8192 || target.Height is < 240 or > 8192)
            throw new IOException("此分辨率超出当前串流画面的可用范围。");

        var applied = await ReadLiveSessionAsync(endpoint, port, client, new { sessionId, action = "stream-mode", key,
            target.Width, target.Height, target.Fps }, token);
        if (applied.EncodedVideo != target)
            throw new IOException("主机回读的串流分辨率或帧率与所选设置不一致。");
        return target;
    }

    private static HostDisplayMode ResizeStreamMode(HostDisplayMode current, int longEdge)
    {
        var scale = (double)longEdge / Math.Max(current.Width, current.Height);
        return current with {
            Width = 2 * (int)Math.Round(current.Width * scale / 2, MidpointRounding.AwayFromZero),
            Height = 2 * (int)Math.Round(current.Height * scale / 2, MidpointRounding.AwayFromZero)
        };
    }

    public async Task<ClipboardChannel> OpenClipboardAsync(HostEndpoint endpoint, string sessionId, CancellationToken token)
    {
        if (!Guid.TryParseExact(sessionId, "D", out _)) throw new ArgumentException("Invalid stream session ID.", nameof(sessionId));
        if (!_ownsClient) return new ClipboardChannel(_http, false, ClipboardEndpoint(endpoint, DefaultPort), sessionId);
        var route = await QtCompanionIdentity.ReadIdentityAdvertisementAsync(endpoint, token);
        return new ClipboardChannel(QtCompanionIdentity.CreateClient(route.Id), true,
            ClipboardEndpoint(endpoint, route.CompanionPort), sessionId);
    }

    public ClipboardChannel OpenClipboard(Streaming.GameStreamSessionControl control, string sessionId)
    {
        if (!Guid.TryParseExact(sessionId, "D", out _)) throw new ArgumentException("Invalid stream session ID.", nameof(sessionId));
        return new ClipboardChannel(control.Client, false, ClipboardEndpoint(control.Endpoint, control.CompanionPort), sessionId);
    }

    public async Task<bool> SupportsSessionClipboardAsync(Streaming.GameStreamSessionControl control, CancellationToken token)
    {
        // Existing Hosts already deny this route before reading the clipboard for an unknown session.
        using var request = new HttpRequestMessage(HttpMethod.Post, ClipboardEndpoint(control.Endpoint, control.CompanionPort))
        {
            Content = new StringContent(JsonSerializer.Serialize(new { sessionId = Guid.NewGuid().ToString("D") }, Json),
                Encoding.UTF8, "application/json")
        };
        using var response = await control.Client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, token);
        if (response.StatusCode != HttpStatusCode.Forbidden) return false;
        using var error = JsonDocument.Parse(await ReadBounded(response, 1024, token));
        return error.RootElement.ValueKind == JsonValueKind.Object && error.RootElement.TryGetProperty("error", out var reason) &&
            reason.ValueKind == JsonValueKind.String && reason.GetString() == "session_required";
    }

    private static Uri ClipboardEndpoint(HostEndpoint endpoint, int port) => HttpsEndpoint(endpoint, port, "/v1/displays/clipboard");

    public sealed record ClipboardSnapshot(uint Sequence, string? Text, bool Applied);

    public sealed class ClipboardChannel : IDisposable
    {
        private readonly HttpClient http;
        private readonly bool ownsClient;
        private readonly Uri endpoint;
        private readonly string sessionId;
        private const int MaximumText = 32 * 1024;

        internal ClipboardChannel(HttpClient http, bool ownsClient, Uri endpoint, string sessionId)
        {
            this.http = http;
            this.ownsClient = ownsClient;
            this.endpoint = endpoint;
            this.sessionId = sessionId;
        }

        public async Task<ClipboardSnapshot?> ExchangeAsync(uint? sequence, string? text, CancellationToken token)
        {
            if (text != null && (sequence == null || text.Length > MaximumText || text.Contains('\0')))
                throw new ArgumentException("Invalid clipboard text or revision.", nameof(text));
            using var request = new HttpRequestMessage(HttpMethod.Post, endpoint) {
                Content = new StringContent(JsonSerializer.Serialize(new { sessionId, sequence, text }, Json), Encoding.UTF8, "application/json")
            };
            using var response = await http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, token);
            if (response.StatusCode == HttpStatusCode.Conflict) return null;
            CheckResponse(response);
            using var document = JsonDocument.Parse(await ReadBounded(response, MaximumText * 6 + 256, token));
            if (!document.RootElement.TryGetProperty("sequence", out var received) || !received.TryGetUInt32(out _) ||
                document.RootElement.Deserialize<ClipboardSnapshot>(Json) is not { } snapshot ||
                snapshot.Text is { } value && (value.Length > MaximumText || value.Contains('\0')) ||
                snapshot.Applied && (text == null || snapshot.Text != null))
                throw new IOException("Host 剪贴板响应的格式无效。");
            return snapshot;
        }

        public void Dispose() { if (ownsClient) http.Dispose(); }
    }

    public async Task AbortAsync(HostEndpoint endpoint) {
        if (!Streaming.GameStreamHttpClient.PreparedRequests.TryRemove(endpoint.Host, out var id)) return;
        await AbortAsync(endpoint, id);
    }

    public async Task AbortAsync(HostEndpoint endpoint, string id) {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        using var paired = await OpenPairedAsync(endpoint, timeout.Token);
        await AbortRequestAsync(endpoint, paired?.CompanionPort ?? DefaultPort, id, paired?.Client ?? _http, timeout.Token);
    }

    public async Task AbortAsync(Streaming.GameStreamSessionControl control) {
        if (control.TakePreparedRequest() is not { } id) return;
        // The engine's host lookup may already identify a newer preparation.
        Streaming.GameStreamHttpClient.PreparedRequests.TryRemove(new KeyValuePair<string, string>(control.Endpoint.Host, id));
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        await AbortRequestAsync(control.Endpoint, control.CompanionPort, id, control.Client, timeout.Token);
    }

    private static async Task AbortRequestAsync(HostEndpoint endpoint, int port, string id, HttpClient http, CancellationToken token) {
        using var request = new HttpRequestMessage(HttpMethod.Post, HttpsEndpoint(endpoint, port, "/v1/displays/lease")) {
            Content = new StringContent(JsonSerializer.Serialize(new { requestId = id, action = "abort" }, Json), Encoding.UTF8, "application/json")
        };
        using var response = await http.SendAsync(request, token);
        CheckResponse(response);
    }
    private static void CheckResponse(HttpResponseMessage response)
    {
        if (response.IsSuccessStatusCode) return;
        var message = response.StatusCode switch {
            HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden => "Host 拒绝了设备身份。请确认选中了正确的电脑，并检查配对记录。",
            HttpStatusCode.ServiceUnavailable => "Host 串流服务暂不可用。请在电脑上检查引擎状态后重试。",
            HttpStatusCode.NotFound => "Host 未提供此功能。请检查 Host 与客户端版本。",
            HttpStatusCode.Conflict => "电脑正在处理另一个会话。请结束该会话后重试。",
            _ => $"Host 请求失败（HTTP {(int)response.StatusCode}）。"
        };
        throw new HttpRequestException(message, null, response.StatusCode);
    }

    private static async Task<string> ReadBounded(HttpResponseMessage response, int maximum, CancellationToken token) {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(5));
        try
        {
            await using var stream = await response.Content.ReadAsStreamAsync(deadline.Token);
            using var output = new MemoryStream(); var buffer = new byte[4096]; int count;
            while ((count = await stream.ReadAsync(buffer, deadline.Token)) > 0) {
                if (output.Length + count > maximum) throw new IOException("Host 响应过大。");
                output.Write(buffer, 0, count);
            }
            return System.Text.Encoding.UTF8.GetString(output.ToArray());
        }
        catch (OperationCanceledException error) when (!token.IsCancellationRequested)
        {
            throw new TimeoutException("读取主机屏幕信息超时。请重新连接。", error);
        }
    }
    public void Dispose() { if (_ownsClient) _http.Dispose(); }
}
