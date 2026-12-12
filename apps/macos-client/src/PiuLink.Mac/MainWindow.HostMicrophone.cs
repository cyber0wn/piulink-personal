using System.Diagnostics;
using Avalonia.Controls;
using Avalonia.Platform.Storage;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private sealed class HostMicrophonePanel
    {
        private static readonly Uri BlackHoleGuide = new("https://github.com/ExistentialAudio/BlackHole/wiki/Installation");
        private sealed record DeviceChoice(MacHostMicrophoneDevice Device, bool Available = true)
        {
            public override string ToString() => Available ? Device.Name : $"{Device.Name}（不可用）";
        }

        private readonly MacHostRuntime host;
        private readonly CancellationToken lifetime;
        private readonly CheckBox enable = new() { Content = "允许客户端回传麦克风", IsChecked = false };
        private readonly CheckBox defaultInput = new() { Content = "回传期间临时设为系统默认麦克风", IsChecked = false };
        private readonly ComboBox devices = new() { PlaceholderText = "选择虚拟音频设备" };
        private readonly Button refresh = new() { Content = "刷新回传设备", MinHeight = 40 };
        private readonly TextBlock hint = HostHint(string.Empty);
        private readonly TextBlock inventoryHint = HostHint(string.Empty);
        private readonly Button installGuide = new() { Content = "查看 BlackHole 2ch 安装指引", MinHeight = 40, IsVisible = false };
        private DeviceChoice[] choices = [];
        private MacHostMicrophoneStatus? status;
        private bool running;
        private bool changing;
        private bool readingDevices;
        private bool? deviceDetected;
        private bool readingStatus;
        private bool statusError;
        private string? inventoryError;
        private string? guideError;
        private long generation;
        private long lastRead;

        internal HostMicrophonePanel(MacHostRuntime host, CancellationToken lifetime)
        {
            this.host = host;
            this.lifetime = lifetime;
            View = HostCard("麦克风回传", HostHint("Mac 应用可手动选用虚拟设备。启用临时默认麦克风后，跟随系统默认输入的应用可直接接收回传声音，回传结束时恢复之前的输入设备。"),
                enable, Label("虚拟音频设备", devices), defaultInput, hint, inventoryHint, Flow(refresh, installGuide));
            Avalonia.Automation.AutomationProperties.SetLiveSetting(hint, Avalonia.Automation.AutomationLiveSetting.Polite);
            Avalonia.Automation.AutomationProperties.SetLiveSetting(inventoryHint, Avalonia.Automation.AutomationLiveSetting.Polite);
            enable.IsCheckedChanged += (_, _) =>
            {
                if (enable.IsChecked != true) defaultInput.IsChecked = false;
                NotifyChange();
            };
            devices.SelectionChanged += (_, _) => NotifyChange();
            refresh.Click += async (_, _) => await RefreshDevicesAsync();
            installGuide.Click += async (_, _) =>
            {
                try
                {
                    guideError = TopLevel.GetTopLevel(View)?.Launcher is { } launcher && await launcher.LaunchUriAsync(BlackHoleGuide)
                        ? null : "无法打开 BlackHole 2ch 安装指引。";
                }
                catch (Exception error)
                {
                    guideError = "无法打开 BlackHole 2ch 安装指引。";
                    await LocalLog.WriteAsync($"Could not open BlackHole setup guide: {error.GetType().Name}");
                }
                if (!lifetime.IsCancellationRequested) UpdateControls();
            };
            UpdateControls();
        }

        internal event Action? ConfigurationChanged;
        internal Control View { get; }
        internal string? DeviceId => enable.IsChecked == true && devices.SelectedItem is DeviceChoice { Available: true } choice
            ? choice.Device.Id : null;
        internal bool CanStart => enable.IsChecked != true || (!readingDevices && DeviceId is not null);
        internal bool UseAsDefaultInput => defaultInput.IsChecked == true && DeviceId is not null;

        internal void Sync(bool isRunning, bool isChanging)
        {
            if (running != isRunning || changing != isChanging)
            {
                ++generation;
                status = null;
                statusError = false;
                lastRead = 0;
            }
            running = isRunning;
            changing = isChanging;
            UpdateControls();
        }

        private void NotifyChange()
        {
            UpdateControls();
            ConfigurationChanged?.Invoke();
        }

        private void UpdateControls()
        {
            bool canRefresh = !changing && !readingDevices && host.IsAvailable;
            bool editing = !running && canRefresh;
            enable.IsEnabled = editing && (enable.IsChecked == true || choices.Any(choice => choice.Available));
            devices.IsEnabled = editing && enable.IsChecked == true && choices.Any(choice => choice.Available);
            defaultInput.IsEnabled = editing && DeviceId is not null;
            refresh.IsEnabled = canRefresh;
            bool needsDriver = inventoryError is null && deviceDetected == false;
            installGuide.IsVisible = needsDriver && !readingDevices;
            inventoryHint.Text = readingDevices ? "正在读取可用设备…"
                : inventoryError ?? (needsDriver
                    ? guideError ?? "未检测到 BlackHole 2ch。安装后点击「刷新回传设备」检查。"
                    : null);
            inventoryHint.IsVisible = !string.IsNullOrEmpty(inventoryHint.Text);
            hint.Text = running ? status switch
            {
                { Enabled: false } when DeviceId is not null => "所选虚拟音频设备当前不可用，回传未启用。",
                { Enabled: false } => "麦克风回传已关闭。",
                { Enabled: true } value when value.DeviceId != DeviceId => "主机报告的回传设备与本机选择不一致。",
                { Enabled: true, Active: true } value => $"正在接收麦克风声音 · {value.DeviceName ?? "虚拟音频设备"}",
                { Enabled: true } value => $"等待客户端回传麦克风 · {value.DeviceName ?? "虚拟音频设备"}",
                _ => statusError ? "暂时无法读取麦克风回传状态。" : "等待主机确认麦克风回传状态。"
            } : enable.IsChecked == true && DeviceId is null ? "请选择可用的虚拟音频设备，或关闭回传。"
                : "在启动主机前选择是否允许回传。";
        }

        internal async Task RefreshDevicesAsync()
        {
            if (changing || readingDevices || lifetime.IsCancellationRequested || !host.IsAvailable) return;
            readingDevices = true;
            inventoryError = null;
            guideError = null;
            var previous = devices.SelectedItem as DeviceChoice;
            NotifyChange();
            try
            {
                var found = await host.ListMicrophonesAsync(lifetime);
                if (lifetime.IsCancellationRequested || changing) return;
                deviceDetected = found.Count > 0;
                if (!running) SetDevices(found.Select(device => new DeviceChoice(device)), previous);
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception)
            {
                if (!lifetime.IsCancellationRequested && !changing)
                {
                    if (!running) SetDevices([], previous);
                    inventoryError = "无法读取虚拟音频设备。请刷新后重试。";
                }
            }
            finally
            {
                readingDevices = false;
                if (!lifetime.IsCancellationRequested) NotifyChange();
            }
        }

        private void SetDevices(IEnumerable<DeviceChoice> found, DeviceChoice? previous)
        {
            var next = found.ToList();
            if (previous is not null && !next.Any(choice => choice.Device.Id == previous.Device.Id))
                next.Add(previous with { Available = false });
            choices = next.ToArray();
            devices.ItemsSource = choices;
            devices.SelectedItem = choices.FirstOrDefault(choice => choice.Device.Id == previous?.Device.Id);
        }

        internal async Task RefreshStatusAsync()
        {
            if (!running || changing || readingStatus || status is { Enabled: false } || lifetime.IsCancellationRequested ||
                Stopwatch.GetElapsedTime(lastRead) < TimeSpan.FromSeconds(5)) return;
            readingStatus = true;
            lastRead = Stopwatch.GetTimestamp();
            long revision = generation;
            try
            {
                var confirmed = await host.ReadMicrophoneStatusAsync(lifetime);
                if (!lifetime.IsCancellationRequested && revision == generation)
                {
                    status = confirmed;
                    statusError = false;
                }
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception)
            {
                if (!lifetime.IsCancellationRequested && revision == generation)
                {
                    status = null;
                    statusError = true;
                }
            }
            finally
            {
                readingStatus = false;
                if (!lifetime.IsCancellationRequested) UpdateControls();
            }
        }
    }
}
