using Avalonia.Controls;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private static string VirtualDisplayName(uint id) => $"虚拟屏幕 {id}";

    internal static string HostVirtualDisplayUnavailableMessage(string? reason) => reason switch
    {
        "desktop_locked" => "Mac 已锁屏。解锁后点击「刷新虚拟屏幕」。",
        "desktop_unavailable" => "当前没有可用的 macOS 登录桌面。登录后刷新虚拟屏幕。",
        "virtual_display_unsupported" => "当前 macOS 无法创建此版本的虚拟屏幕。",
        _ => "当前主机不支持虚拟屏幕预览。",
    };

    private sealed class HostVirtualDisplayPanel
    {
        private const int MaxDisplays = 4;

        private sealed record Size(int Width, int Height)
        {
            public override string ToString() => $"{Width} × {Height}";
        }

        // Keep the Windows presets that fit the macOS virtual display helper's 3840 × 2160 limit.
        private static readonly Size[] Presets =
        [
            new(1280, 720), new(1366, 768), new(1600, 900), new(1920, 1080), new(2560, 1440),
            new(3200, 1800), new(3840, 2160),
            new(1280, 800), new(1920, 1200), new(2560, 1600), new(2880, 1800), new(3200, 2000),
            new(2160, 1440), new(2400, 1600), new(2880, 1920), new(3000, 2000),
            new(2048, 1536), new(2388, 1668), new(2732, 2048),
            new(2400, 1080), new(2560, 1080), new(3200, 1440), new(3440, 1440),
        ];

        private sealed record DisplayChoice(MacHostVirtualDisplay Display)
        {
            public override string ToString() => $"{VirtualDisplayName(Display.Id)} · {Display.Width} × {Display.Height} · {Display.Fps} Hz";
        }

        private sealed record RefreshRate(int Hertz)
        {
            public override string ToString() => $"{Hertz} Hz";
        }

        private readonly MacHostRuntime host;
        private readonly CancellationToken lifetime;
        private readonly ComboBox presets = new() { ItemsSource = Presets, SelectedIndex = 3 };
        private readonly ComboBox refreshRate = new()
        {
            ItemsSource = new[] { new RefreshRate(30), new RefreshRate(60), new RefreshRate(90), new RefreshRate(120) },
            SelectedIndex = 1,
        };
        private readonly ComboBox displays = new() { PlaceholderText = "选择已创建的虚拟屏幕" };
        private readonly TextBlock status = HostHint(string.Empty);
        private readonly Button refresh = new() { Content = "刷新虚拟屏幕", MinHeight = 40 };
        private readonly Button create = new() { Content = "创建虚拟屏幕", MinHeight = 40 };
        private readonly Button remove = new() { Content = "移除虚拟屏幕", MinHeight = 40 };
        private readonly HashSet<uint> knownVirtualIds = [];
        private MacHostVirtualDisplayState? snapshot;
        private bool running;
        private bool busy;
        private uint? capturedDisplay;
        private long generation;
        private string? message;

        internal HostVirtualDisplayPanel(MacHostRuntime host, CancellationToken lifetime)
        {
            this.host = host;
            this.lifetime = lifetime;
            View = HostCard("虚拟屏幕（预览）",
                HostHint("虚拟屏幕由主机手动创建，停止主机时释放。"), status,
                Label("新屏幕分辨率", presets), Label("刷新率", refreshRate), Flow(create),
                Label("已创建的虚拟屏幕", displays), Flow(remove, refresh));
            Avalonia.Automation.AutomationProperties.SetLiveSetting(status, Avalonia.Automation.AutomationLiveSetting.Polite);
            presets.SelectionChanged += (_, _) => UpdateControls();
            refreshRate.SelectionChanged += (_, _) => UpdateControls();
            displays.SelectionChanged += (_, _) => UpdateControls();
            refresh.Click += async (_, _) => await RefreshAsync();
            create.Click += async (_, _) =>
            {
                if (create.IsEnabled && presets.SelectedItem is Size size && refreshRate.SelectedItem is RefreshRate rate)
                    await UpdateAsync(token => host.CreateVirtualDisplayAsync(size.Width, size.Height, rate.Hertz, token),
                        "正在创建虚拟屏幕…", "已创建虚拟屏幕。");
            };
            remove.Click += async (_, _) =>
            {
                if (remove.IsEnabled && displays.SelectedItem is DisplayChoice selected)
                    await UpdateAsync(token => host.RemoveVirtualDisplayAsync(selected.Display.Id, token),
                        "正在移除虚拟屏幕…", "已移除虚拟屏幕。");
            };
            UpdateControls();
        }

        internal Control View { get; }
        internal Func<Task>? RefreshCaptureInventory { get; set; }

        internal bool Contains(uint id) => knownVirtualIds.Contains(id);

        internal void UpdateCaptureInventory(IReadOnlyList<MacHostDisplay> displays)
        {
            // A removed display can remain online until WindowServer finishes updating the topology.
            var onlineIds = displays.Select(display => display.Id).ToHashSet();
            if (snapshot is not null)
                onlineIds.UnionWith(snapshot.Displays.Select(display => display.Id));
            knownVirtualIds.IntersectWith(onlineIds);
        }

        internal void Sync(bool isRunning, uint? activeDisplay)
        {
            capturedDisplay = activeDisplay;
            if (running != isRunning)
            {
                running = isRunning;
                ++generation;
                snapshot = null;
                message = null;
                displays.ItemsSource = null;
            }
            UpdateControls();
        }

        private void UpdateControls()
        {
            bool available = running && !busy && snapshot?.Available == true;
            bool atLimit = snapshot?.Displays.Length >= MaxDisplays;
            bool selectedIsCaptured = displays.SelectedItem is DisplayChoice choice && choice.Display.Id == capturedDisplay;
            presets.IsEnabled = refreshRate.IsEnabled = available && !atLimit;
            create.IsEnabled = presets.IsEnabled && presets.SelectedItem is Size && refreshRate.SelectedItem is RefreshRate;
            displays.IsEnabled = available && displays.ItemCount > 0;
            remove.IsEnabled = displays.IsEnabled && !selectedIsCaptured && displays.SelectedItem is DisplayChoice;
            refresh.IsEnabled = running && !busy;
            status.Text = !running ? "启动主机后可管理虚拟屏幕。"
                : message ?? (snapshot switch
                {
                    null => "等待主机返回虚拟屏幕状态。",
                    { Available: false } state => HostVirtualDisplayUnavailableMessage(state.Reason),
                    _ when selectedIsCaptured => "正在串流这块虚拟屏幕。请先切换屏幕或结束串流。",
                    _ when !atLimit => "可创建虚拟屏幕。",
                    _ => string.Empty
                });
            if (available && atLimit)
                status.Text = $"{status.Text} 已达到 {MaxDisplays} 块虚拟屏幕的上限。".TrimStart();
        }

        internal Task RefreshAsync() =>
            UpdateAsync(host.ListVirtualDisplaysAsync, "正在读取虚拟屏幕…");

        private async Task UpdateAsync(Func<CancellationToken, Task<MacHostVirtualDisplayState>> action, string pending,
            string? success = null)
        {
            if (!running || !host.IsRunning || busy || lifetime.IsCancellationRequested) return;
            bool mutation = success is not null;
            busy = true;
            long revision = generation;
            message = pending;
            UpdateControls();
            try
            {
                var reply = await action(lifetime);
                if (!running || !host.IsRunning || lifetime.IsCancellationRequested || revision != generation) return;
                var selectedId = (displays.SelectedItem as DisplayChoice)?.Display.Id;
                snapshot = reply;
                knownVirtualIds.UnionWith(reply.Displays.Select(display => display.Id));
                var choices = reply.Displays.Select(display => new DisplayChoice(display)).ToArray();
                displays.ItemsSource = choices;
                displays.SelectedItem = choices.FirstOrDefault(choice => choice.Display.Id == selectedId) ?? choices.FirstOrDefault();
                message = reply.Ok ? success
                    : !reply.Available ? HostVirtualDisplayUnavailableMessage(reply.Reason)
                    : reply.Error == "display_in_use" ? "主机正在使用这块虚拟屏幕。请先切换屏幕或结束串流。"
                    : "主机未完成虚拟屏幕操作。请刷新后重试。";
                if (mutation && reply.Ok && RefreshCaptureInventory is { } refreshCaptureInventory)
                    await refreshCaptureInventory();
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception)
            {
                if (running && host.IsRunning && revision == generation)
                {
                    snapshot = null;
                    displays.ItemsSource = null;
                    message = "无法确认虚拟屏幕状态。请刷新后重试。";
                }
            }
            finally
            {
                busy = false;
                if (!lifetime.IsCancellationRequested) UpdateControls();
            }
        }
    }
}
