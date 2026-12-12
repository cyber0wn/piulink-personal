using System.Globalization;
using System.Text;
using PiuLink.Client.Core.Networking;

namespace PiuLink.Client.Core.Streaming;

/// <summary>Dispatches the display requests from one engine channel to its paired Host session.</summary>
public sealed class LiveDisplayCoordinator(HostCompanionClient companion, HostEndpoint endpoint, string sessionId)
{
    private const int RefreshMenu = -1;
    private const int FirstMenuToken = 1000;
    private const int MaximumCaptures = 32;
    private const int MaximumDesktopModes = 96;
    private const int MaximumTitleBytes = 160;
    private int _nextToken = FirstMenuToken;
    private bool _attemptedInitialSnapshot;
    private Dictionary<int, MenuEntry> _entries = [];

    /// <summary>Call once for each engine sample, in order. Returns an optional user-facing status.</summary>
    public async Task<string?> HandleTelemetryAsync(PiuLinkEngineChannel channel, PiuLinkEngineTelemetry sample,
        CancellationToken token)
    {
        var request = sample.DisplayModeRequest;
        if (request == RefreshMenu || sample.DisplayMenuSupported && !_attemptedInitialSnapshot)
        {
            _attemptedInitialSnapshot = true;
            var loaded = await RefreshSnapshotAsync(channel, token);
            if (request == RefreshMenu)
            {
                await channel.SendAsync(PiuLinkEngineCommand.ReportDisplayActionResult(loaded), token);
                return loaded ? "显示器列表已更新。" : "无法读取主机的当前显示器。请稍后刷新。";
            }
        }
        if (request == 0) return null;

        string status;
        int? fps = null;
        var applied = false;
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(20));
        try
        {
            if (request >= FirstMenuToken)
            {
                if (!_entries.TryGetValue(request, out var entry))
                    throw new IOException("显示器列表已更改。请重新打开串流控制后再选择。");
                if (entry.Capture is { } capture)
                {
                    var result = await companion.SwitchLiveCaptureAsync(endpoint, sessionId, capture, deadline.Token);
                    fps = result.EncodedVideo?.Fps;
                    status = $"主机已切换到 {DisplayTitle(result.Capture.Name)}。";
                }
                else if (entry.DesktopMode is { } requested && entry.DesktopKey is { } key)
                {
                    var result = await companion.ResizeLiveDesktopAsync(endpoint, sessionId, key, requested, deadline.Token);
                    fps = result.EncodedVideo.Fps;
                    var rateLabel = result.Current.Fps > 0 ? $" · {result.Current.Fps} Hz" : "";
                    status = $"主机已切换到 {result.Current.Width} × {result.Current.Height}{rateLabel}。";
                }
                else throw new IOException("当前显示选项不可用。");
            }
            else
            {
                var mode = await companion.RequestLiveStreamModeAsync(endpoint, sessionId, request, deadline.Token);
                fps = mode.Fps;
                status = $"主机已确认 {mode.Width} × {mode.Height} · {mode.Fps} FPS。";
            }
            applied = true;
        }
        catch (Exception error) when (!token.IsCancellationRequested &&
            error is IOException or HttpRequestException or System.Text.Json.JsonException or OperationCanceledException or ArgumentOutOfRangeException)
        {
            status = error is IOException or HttpRequestException ? error.Message : "暂时无法确认主机的显示设置。请重试。";
        }

        if (sample.DisplayMenuSupported && (applied || request >= FirstMenuToken))
            await RefreshSnapshotAsync(channel, token);
        await channel.SendAsync(PiuLinkEngineCommand.ReportDisplayActionResult(applied, fps), token);
        return status;
    }

    private async Task<bool> RefreshSnapshotAsync(PiuLinkEngineChannel channel, CancellationToken token)
    {
        var entries = new Dictionary<int, MenuEntry>();
        var rows = new List<string>();
        var loaded = false;
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(8));
        try
        {
            var menu = await companion.GetLiveDisplayMenuAsync(endpoint, sessionId, deadline.Token);
            foreach (var capture in menu.Captures.OrderByDescending(item => item.IsCurrent).Take(MaximumCaptures))
                Add(1, DisplayTitle($"{(long)capture.CaptureIndex + 1}. {capture.Name}"), capture.IsCurrent,
                    new MenuEntry(capture, null, null));
            if (menu.Desktop is { } desktop)
            {
                foreach (var mode in desktop.Modes.OrderByDescending(mode => mode == desktop.Current).Take(MaximumDesktopModes))
                {
                    var active = mode == desktop.Current && mode.Width == desktop.EncodedVideo.Width && mode.Height == desktop.EncodedVideo.Height;
                    var title = mode.Fps > 0
                        ? FormattableString.Invariant($"{mode.Width} × {mode.Height} · {mode.Fps} Hz")
                        : FormattableString.Invariant($"{mode.Width} × {mode.Height}");
                    Add(2, title, active, new MenuEntry(null, desktop.Key, mode));
                }
            }
            loaded = true;
        }
        catch (Exception error) when (!token.IsCancellationRequested &&
            error is IOException or HttpRequestException or System.Text.Json.JsonException or OperationCanceledException)
        {
            // Discard stale menu tokens if the Host couldn't confirm a fresh inventory.
        }
        _entries = entries;
        await channel.SendAsync(PiuLinkEngineCommand.SetDisplayMenuSnapshot(string.Join(';', rows)), token);
        return loaded;

        void Add(int kind, string title, bool active, MenuEntry entry)
        {
            var id = checked(_nextToken++);
            var encodedTitle = Convert.ToHexString(Encoding.UTF8.GetBytes(title));
            rows.Add(FormattableString.Invariant($"{id},{kind},{(active ? 1 : 0)},{encodedTitle}"));
            entries.Add(id, entry);
        }
    }

    private static string DisplayTitle(string title)
    {
        var result = new StringBuilder();
        var length = 0;
        foreach (var rune in title.EnumerateRunes())
        {
            if (Rune.GetUnicodeCategory(rune) is UnicodeCategory.Control or UnicodeCategory.Format) continue;
            length += rune.Utf8SequenceLength;
            if (length > MaximumTitleBytes) break;
            result.Append(rune);
        }
        var clean = result.ToString().Trim();
        return clean.Length == 0 ? "Display" : clean;
    }

    private sealed record MenuEntry(LiveCaptureTarget? Capture, string? DesktopKey, HostDisplayMode? DesktopMode);
}
