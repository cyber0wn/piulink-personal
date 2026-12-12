using System.Diagnostics;
using System.Text;
using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Controls.Templates;
using Avalonia.Input;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Platform.Storage;
using Avalonia.Threading;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private const string HostRoute = "本机被控";
    private RadioButton? macHostRoute;
    private Func<object>? readWebHostSummary;
    private Func<bool, Task>? toggleMacHostState;
    private Func<string, Task>? runMacHostInviteAction;
    private Func<Task>? disconnectMacHostSession;
    private Func<Guid, string, Task>? handleMacHostApproval;
    private Func<Task>? openMacHostAccess;
    private Action? openMacHostFiles;
    private Action? openMacHostDisplays;
    private Action? openMacHostConsole;
    private Func<Task<object>>? readMacHostTrustedSnapshot;
    private Func<string, Task<bool>>? revokeMacHostTrustedDevice;
    private Func<string, bool, Task<bool>>? toggleMacHostPairedDevice;
    private Func<string, Task<bool>>? revokeMacHostPairedDevice;
    private Func<Task<bool>>? revokeAllMacHostPairedDevices;
    private Func<Task<object>>? readMacHostSettingsSnapshot;
    private Func<string, string?, bool?, Task>? runMacHostSettingsAction;
    private sealed record CaptureDisplayChoice(uint? Id, string Label, bool Available = true)
    {
        public override string ToString() => Label;
    }

    private Control CreateMacHostPage(MacHostLoginStartup? loginStartup)
    {
        var host = new MacHostRuntime();
        var inviteChanges = new SemaphoreSlim(1, 1);
        Func<Task> stopExternalInviteAsync = () => Task.CompletedTask;
        async Task<MacHostAccessSettings> SaveAccessAsync(bool enabled, string? password, CancellationToken token)
        {
            await inviteChanges.WaitAsync(token);
            try
            {
                await stopExternalInviteAsync();
                return await host.SaveDeviceAccessAsync(enabled, password, token);
            }
            finally { inviteChanges.Release(); }
        }
        var (console, navigation, viewport, pageTitle, pageSubtitle, scroll, refreshStatus) = CreateHostWorkspace();
        var (publishedAppsCard, syncPublishedApps, refreshPublishedApps) = CreatePublishedAppsCard(host);
        Func<MacHostAccessSettings, Task> onAccessSaved = _ => Task.CompletedTask;
        var (accessCard, syncDeviceAccess, hasAccessPassword, refreshDeviceAccess, pollAccessApproval, setAccessHint) =
            CreateHostAccessCard(host, SaveAccessAsync, settings => onAccessSaved(settings));
        bool changing = false;
        bool updatingDevices = false;
        int cachedTrustedCount = 0;
        HostInviteHomeState? webInviteState = null;
        var (inviteCard, inviteQrCard, inviteOptions, syncInvites, refreshInvites, stopInviteAsync, showLocalQr, homeInvites) = CreateHostInviteCard(
            host, hasAccessPassword, () => !closed && !changing && !updatingDevices, inviteChanges);
        var (filesCard, syncFiles, refreshFiles) = CreateHostFilesCard(host);
        var accessSlot = new ContentControl { Content = accessCard, HorizontalContentAlignment = HorizontalAlignment.Stretch };
        var (diagnosticsCard, syncDiagnostics) = CreateHostDiagnosticsCard(host);
        var microphone = new HostMicrophonePanel(host, lifetime.Token);
        var virtualDisplays = new HostVirtualDisplayPanel(host, lifetime.Token);
        var (topologyView, updateTopology) = CreateHostTopology();
        IReadOnlyList<MacHostDisplay> displayInventory = [];
        stopExternalInviteAsync = stopInviteAsync;
        var state = new TextBlock { Classes = { "hint" }, TextWrapping = TextWrapping.Wrap };
        Avalonia.Automation.AutomationProperties.SetLiveSetting(state, Avalonia.Automation.AutomationLiveSetting.Polite);
        var onlineDot = new Border { Width = 8, Height = 8, CornerRadius = new CornerRadius(4), VerticalAlignment = VerticalAlignment.Center };
        var onlineLabel = new TextBlock { FontSize = 12, FontWeight = FontWeight.SemiBold, VerticalAlignment = VerticalAlignment.Center };
        var deviceCount = new Button { Classes = { "host-compact", "client-secondary" }, Content = "已授权 0 台设备" };
        var address = new SelectableTextBlock { TextWrapping = TextWrapping.Wrap };
        var otherAddresses = new SelectableTextBlock { Classes = { "hint" }, TextWrapping = TextWrapping.Wrap };
        var otherConnections = new Expander
        {
            Header = "其他连接地址", Content = otherAddresses, IsVisible = false,
            Classes = { "host-disclosure" },
        };
        var copyAddress = new Button { Content = "复制连接地址", Classes = { "host-compact", "client-secondary" } };
        var (portsCard, syncPorts) = CreateHostPortCard(host, RefreshAddresses);
        var launch = new Button { Content = "启动主机", Classes = { "connect", "host-compact" } };
        var stop = new Button { Content = "停止主机", Classes = { "host-compact" } };
        var configureAccess = new Button { Content = "连接密码与授权", Classes = { "host-compact", "client-secondary" } };
        var startAtLogin = new CheckBox { Content = "登录后打开 PiuLink", IsVisible = loginStartup is not null };
        var startHostWithApp = new CheckBox { Content = "打开 PiuLink 时启动主机", IsVisible = loginStartup is not null };
        var loginSettings = new Button { Content = "打开登录项设置", IsVisible = false };
        var loginHint = HostHint(string.Empty);
        string? loginMessage = null;
        string? autoStartMessage = null;
        bool preparingLoginStart = false;
        var viewLog = new Button { Content = "打开主机日志", MinHeight = 40 };
        var automaticDisplay = new CaptureDisplayChoice(null, "主屏幕（自动）");
        var captureDisplay = new ComboBox { ItemsSource = new[] { automaticDisplay }, SelectedIndex = 0 };
        var shareClipboard = new CheckBox { Content = "允许客户端共享文字剪贴板", IsChecked = false };
        var displayHint = HostHint(string.Empty);
        var refreshDisplays = new Button { Content = "刷新屏幕", MinHeight = 40 };
        var pairedDevices = new ItemsControl();
        AutomationProperties.SetName(pairedDevices, "已配对与授信设备");
        var devicesHint = HostHint("启动主机后可管理已配对设备。");
        var refreshDevices = new Button { Content = "刷新设备", MinHeight = 40 };
        var revokeAllDevices = new Button { Content = "撤销全部配对", MinHeight = 40 };
        var sessionState = new TextBlock { FontWeight = FontWeight.SemiBold, TextWrapping = TextWrapping.Wrap };
        var sessionPeer = new SelectableTextBlock { Classes = { "hint" }, TextWrapping = TextWrapping.Wrap };
        var sessionHint = HostHint(string.Empty);
        var disconnectSession = new Button { Content = "断开串流", MinHeight = 40 };
        var releaseSession = new Button { Content = "清除可恢复会话", MinHeight = 40 };
        var sessionGuardian = new CheckBox { Content = "自动清理残留会话", IsChecked = true };
        bool? guardianEnabled = null;
        var liveSession = new Border
        {
            Classes = { "host-session" },
            Child = new StackPanel { Spacing = 7, Children = { sessionState, sessionPeer, sessionHint, Flow(disconnectSession, releaseSession) } },
            IsVisible = false,
        };
        Avalonia.Automation.AutomationProperties.SetLiveSetting(sessionState, Avalonia.Automation.AutomationLiveSetting.Polite);
        var sessionDisplay = new ComboBox { PlaceholderText = "选择要切换到的屏幕" };
        var currentDisplayHint = HostHint(string.Empty);
        var switchDisplayHint = HostHint(string.Empty);
        Avalonia.Automation.AutomationProperties.SetLiveSetting(switchDisplayHint, Avalonia.Automation.AutomationLiveSetting.Polite);
        var switchDisplay = new Button { Content = "切换串流屏幕", MinHeight = 40 };
        var refreshSessionDisplays = new Button { Content = "刷新可用屏幕", MinHeight = 40 };
        var sessionDisplayControls = new StackPanel { Spacing = 8, Children =
        {
            currentDisplayHint, Label("串流屏幕", sessionDisplay), switchDisplayHint, Flow(switchDisplay, refreshSessionDisplays)
        } };
        var recording = new Button { Content = "录屏与系统录音设置", MinHeight = 40 };
        var accessibility = new Button { Content = "辅助功能设置", MinHeight = 40 };
        var requestInputAccess = new Button { Content = "请求辅助功能权限", MinHeight = 40 };
        var inputAccessHint = HostHint(string.Empty);
        var gamepadHint = HostHint(string.Empty);
        Avalonia.Automation.AutomationProperties.SetLiveSetting(inputAccessHint, Avalonia.Automation.AutomationLiveSetting.Polite);

        bool refreshingDisplays = false;
        bool readingSession = false;
        bool confirmingDisconnect = false;
        bool hostPageVisible = false;
        bool checkingInputAccess = false;
        bool checkingScreenAccess = false;
        bool checkedInputAccess = false;
        bool checkedScreenAccess = false;
        bool? inputAccessAllowed = null;
        bool? screenAccessAllowed = null;
        bool checkedGamepadSupport = false;
        bool? gamepadEntitled = null;
        string? inputAccessMessage = null;
        long hostPermissionsRevision = 0;
        long lastInputAccessUpdate = 0;
        long lastScreenAccessUpdate = 0;
        long observedPairingRevision = 0;
        long lastSessionUpdate = 0;
        MacHostSession? activeSession = null;
        Guid? retainedSession = null;
        bool haveSessionState = false;
        string? actionMessage = null;
        string? displayMessage = null;
        string? sessionMessage = null;
        string? switchDisplayMessage = null;
        CaptureDisplayChoice[] availableDisplays = [];
        Task? captureRefresh = null;
        Task? inputAccessRefresh = null;
        RadioButton? overviewSection = null;
        RadioButton? deviceSection = null;
        RadioButton? screenSection = null;
        RadioButton? networkSection = null;
        RadioButton? preferencesSection = null;
        bool? inviteAfterAccess = null;
        bool compactInviteAfterAccess = false;
        Window? compactAccess = null;
        (Window Window, MacHostPermission Permission)? permissionGuide = null;
        bool openingPermissionGuide = false;
        var logCard = HostCard("主机日志", Flow(viewLog));
        var hostFeedback = HostHint(string.Empty);
        var hostFeedbackCard = new Border { Classes = { "host-session" }, Child = hostFeedback, IsVisible = false };
        HostMenuBar? hostMenu = null;
        Action<bool> setConsole = _ => { };
        var home = CreateHostMatteHome(() => OpenSection(overviewSection));
        var page = CreateHostMatteShell(home.View, console, () => returnToClientConnection?.Invoke(), ClearPendingInvite, out setConsole);
        home.ScreenAccess.Click += async (_, _) => await OpenPermissionGuideAsync(MacHostPermission.ScreenRecording);
        home.InputAccess.Click += async (_, _) => await OpenPermissionGuideAsync(MacHostPermission.Accessibility);
        home.RecheckAccess.Click += async (_, _) => await RefreshStartupPermissionsAsync();
        bool CompactQrIsCurrent() => hostPageVisible && home.View.IsEffectivelyVisible && macHostRoute?.IsChecked == true;
        home.Start.Click += async (_, _) => await ChangeHostStateAsync(true);
        toggleMacHostState = start => ChangeHostStateAsync(start);
        runMacHostInviteAction = async act =>
        {
            switch (act)
            {
                case "enable":
                    if (homeInvites.EnsureOrRotate is { } ensure) await ensure(false);
                    break;
                case "rotate":
                    if (homeInvites.EnsureOrRotate is { } rotate) await rotate(true);
                    break;
                case "disable":
                    if (homeInvites.RevokeDirect is { } revoke) await revoke();
                    break;
                case "copy":
                    if (homeInvites.CopyLink is { } copy) await copy();
                    break;
            }
        };
        readWebHostSummary = () =>
        {
            var (preferred, _) = MacHostRuntime.GetConnectionAddresses();
            int port = host.HttpPort;
            var approval = host.IsRunning ? host.PendingAccessApproval : null;
            return new
            {
                Available = host.IsAvailable,
                Running = host.IsRunning,
                Changing = changing,
                CanStart = launch.IsEnabled,
                MachineName = System.Net.Dns.GetHostName(),
                EngineStatusText = home.Readiness.Text ?? "",
                ActiveSessionPeer = activeSession?.Address,
                PendingApproval = approval is null ? null : $"{approval.Name} · {approval.Address}",
                PendingApprovalId = approval?.Id,
                PendingApprovalCanTrust = approval?.CanTrust == true,
                HasAccessPassword = hasAccessPassword(),
                TrustedDeviceCount = host.IsRunning ? cachedTrustedCount : 0,
                PairedDeviceCount = host.IsRunning ? pairedDevices.Items.Count : 0,
                Error = actionMessage ?? host.LastError,
                Port = port,
                ListeningPort = port,
                Addresses = preferred.Take(2).Select(ip => MacHostPortConfig.FormatEndpoint(ip, port)).ToArray(),
                InviteActive = webInviteState?.Active == true,
                InviteBusy = webInviteState?.Busy == true,
                InviteLink = webInviteState?.Link,
                InviteQrSize = webInviteState?.QrSize ?? 0,
                InviteQrPath = webInviteState?.QrPath,
                InviteStatus = webInviteState?.Status,
                InputAccessAllowed = inputAccessAllowed,
                ScreenAccessAllowed = screenAccessAllowed,
                CheckingPermissions = checkingInputAccess || checkingScreenAccess,
            };
        };
        handleMacHostApproval = async (approvalId, decision) =>
        {
            if (host.PendingAccessApproval?.Id != approvalId)
            {
                RefreshHostState();
                return;
            }
            string mapped = decision switch
            {
                "allow" or "once" => "once",
                "trust" => "trust",
                _ => "deny",
            };
            await host.DecideDeviceAccessAsync(approvalId, mapped, lifetime.Token);
            await refreshDeviceAccess();
            RefreshHostState();
        };
        openMacHostAccess = async () =>
        {
            try { await ShowHostMattePageAsync("安全密码与访问授权", accessSlot, 560, dialog => compactAccess = dialog); }
            finally
            {
                compactAccess = null;
                RefreshWebMatte();
            }
        };
        openMacHostFiles = () => OpenSection(networkSection, filesCard);
        openMacHostDisplays = () => OpenSection(screenSection);
        openMacHostConsole = () => OpenSection(overviewSection);
        readMacHostTrustedSnapshot = async () =>
        {
            if (closed || !host.IsRunning)
                return new { Trusted = Array.Empty<object>(), Paired = Array.Empty<object>(), Error = "请先启动本机被控服务。" };
            try
            {
                var access = await host.ReadDeviceAccessAsync(lifetime.Token);
                var paired = await host.UpdateDevicesAsync(null, lifetime.Token);
                if (!closed)
                {
                    pairedDevices.ItemsSource = paired;
                    cachedTrustedCount = access.TrustedDevices?.Length ?? 0;
                    RefreshHostState();
                }
                return new
                {
                    Trusted = (access.TrustedDevices ?? []).Select(d => new
                    {
                        d.Name,
                        d.Fingerprint,
                        CreatedAt = (string?)null
                    }).ToArray(),
                    Paired = paired.Select(d => new
                    {
                        Id = d.Id.ToString("D"),
                        Name = d.DisplayName,
                        d.Enabled
                    }).ToArray(),
                    Error = (string?)null
                };
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested)
            {
                return new { Trusted = Array.Empty<object>(), Paired = Array.Empty<object>(), Error = "操作已取消。" };
            }
            catch (Exception error) when (error is IOException or ArgumentException or InvalidOperationException or TimeoutException)
            {
                return new { Trusted = Array.Empty<object>(), Paired = Array.Empty<object>(), Error = error.Message };
            }
        };
        revokeMacHostTrustedDevice = async fingerprint =>
        {
            if (closed || !host.IsRunning || string.IsNullOrWhiteSpace(fingerprint)) return false;
            var updated = await host.RevokeDeviceTrustAsync(fingerprint.Trim(), lifetime.Token);
            cachedTrustedCount = updated.TrustedDevices?.Length ?? 0;
            await refreshDeviceAccess();
            RefreshHostState();
            return true;
        };
        toggleMacHostPairedDevice = async (id, enabled) =>
        {
            if (closed || !host.IsRunning || !Guid.TryParse(id, out var deviceId) || deviceId == Guid.Empty) return false;
            var devices = await host.UpdateDevicesAsync(deviceId, lifetime.Token, enabled);
            if (!closed)
            {
                pairedDevices.ItemsSource = devices;
                RefreshHostState();
            }
            return true;
        };
        revokeMacHostPairedDevice = async id =>
        {
            if (closed || !host.IsRunning || !Guid.TryParse(id, out var deviceId) || deviceId == Guid.Empty) return false;
            var devices = await host.UpdateDevicesAsync(deviceId, lifetime.Token);
            if (!closed)
            {
                pairedDevices.ItemsSource = devices;
                RefreshHostState();
            }
            return true;
        };
        revokeAllMacHostPairedDevices = async () =>
        {
            if (closed || !host.IsRunning) return false;
            var devices = await host.RevokeAllDevicesAsync(lifetime.Token);
            if (!closed)
            {
                pairedDevices.ItemsSource = devices;
                await UpdateSessionAsync();
                await refreshInvites();
                await refreshFiles();
                RefreshHostState();
            }
            return true;
        };
        home.Generate.Click += async (_, _) =>
        {
            if (!hasAccessPassword())
            {
                setAccessHint("P2P 邀请需要设置连接密码。");
                try { await ShowHostMattePageAsync("安全密码与访问授权", accessSlot, 560, dialog => compactAccess = dialog); }
                finally
                {
                    compactAccess = null;
                    setAccessHint(null);
                }
                if (closed || !hasAccessPassword()) return;
            }
            await homeInvites.Generate();
        };
        home.ShowQr.Click += async (_, _) => await homeInvites.ShowQr(CompactQrIsCurrent);
        home.Revoke.Click += async (_, _) => await homeInvites.Revoke();
        home.Disconnect.Click += async (_, _) => await DisconnectSessionAsync();
        home.Pairing.Click += async (_, _) => await pollAccessApproval();
        homeInvites.Observe(invite =>
        {
            webInviteState = invite;
            bool available = host.IsRunning && !changing && !invite.Busy;
            home.Generate.IsVisible = home.ShowQr.IsVisible = host.IsRunning;
            home.Generate.IsEnabled = home.ShowQr.IsEnabled = available;
            home.Revoke.IsVisible = invite.Active;
            home.Revoke.IsEnabled = available && invite.Active;
            string label = invite.CanCopyExternal ? "复制 P2P 邀请" : "生成 P2P 邀请";
            home.GenerateText.Text = label;
            AutomationProperties.SetName(home.Generate, label);
            home.Hint.Text = invite.Status;
            home.Hint.IsVisible = !string.IsNullOrEmpty(invite.Status);
            RefreshWebMatte();
        });
        Avalonia.Automation.AutomationProperties.SetLiveSetting(hostFeedback, Avalonia.Automation.AutomationLiveSetting.Polite);
        void SetHostFeedback(string? message)
        {
            if (closed) return;
            hostFeedback.Text = message;
            hostFeedbackCard.IsVisible = !string.IsNullOrEmpty(message);
        }
        void OpenSection(RadioButton? route, Control? target = null)
        {
            if (route is null) return;
            if (!ReferenceEquals(route, macHostRoute))
            {
                if (macHostRoute is { } hostRoute) hostRoute.IsChecked = true;
                setConsole(true);
            }
            route.IsChecked = true;
            if (target is not null) Dispatcher.UIThread.Post(() => target.BringIntoView());
        }
        hostMenu = CreateHostMenuBar(new HostMenuActions(
            Show: () => OpenSection(macHostRoute),
            Start: () => launch.IsEnabled ? ChangeHostStateAsync(true) : Task.CompletedTask,
            Stop: () => stop.IsEnabled ? ChangeHostStateAsync(false) : Task.CompletedTask,
            Disconnect: DisconnectSessionAsync,
            Release: ReleaseSessionAsync,
            OpenInvites: () => OpenSection(overviewSection, inviteCard),
            CopyInvite: () => showLocalQr(true),
            OpenFiles: () => OpenSection(networkSection, filesCard),
            OpenScreens: () => OpenSection(screenSection),
            OpenPreferences: () => OpenSection(preferencesSection),
            OpenLogs: () => OpenSection(preferencesSection, logCard),
            SetLogin: enabled =>
            {
                OpenSection(overviewSection, startAtLogin);
                ChangeLoginStartup(enabled);
            },
            ReportError: message =>
            {
                OpenSection(overviewSection);
                SetHostFeedback(message);
            }));

        void RefreshHostState()
        {
            syncPublishedApps();
            syncDeviceAccess();
            syncInvites();
            bool running = host.IsRunning;
            syncDiagnostics(running, changing);
            syncPorts(running || changing || preparingLoginStart);
            microphone.Sync(running, changing || preparingLoginStart);
            virtualDisplays.Sync(running && !changing, activeSession?.DisplayId);
            syncFiles(running && !changing);
            bool selectDisplay = !changing && !running && !refreshingDisplays && !preparingLoginStart && host.CanListDisplays;
            var selectedDisplay = captureDisplay.SelectedItem as CaptureDisplayChoice;
            captureDisplay.IsEnabled = selectDisplay;
            refreshDisplays.IsEnabled = !changing && !refreshingDisplays && host.CanListDisplays;
            shareClipboard.IsEnabled = !running && !changing && !preparingLoginStart && host.IsAvailable && host.CanShareClipboard;
            if (!running) guardianEnabled = null;
            sessionGuardian.IsEnabled = running && !changing && !readingSession && guardianEnabled.HasValue;
            launch.IsEnabled = !changing && !running && !refreshingDisplays && !preparingLoginStart && host.IsAvailable && microphone.CanStart &&
                selectedDisplay is { Available: true };
            stop.IsEnabled = !changing && running;
            launch.IsVisible = !running;
            stop.IsVisible = running;
            if (loginStartup is { } login)
            {
                startAtLogin.IsChecked = login.OpensAtLogin;
                startAtLogin.IsEnabled = login.OpensAtLogin || login.Status != MacLoginItemStatus.Unavailable;
                startHostWithApp.IsChecked = login.StartsHost;
                startHostWithApp.IsEnabled = login.StartsHost || (host.IsAvailable &&
                    !changing && !refreshingDisplays && !preparingLoginStart && selectedDisplay is { Available: true });
                loginSettings.IsVisible = login.Status == MacLoginItemStatus.NeedsApproval ||
                    (!login.OpensAtLogin && login.Status == MacLoginItemStatus.Enabled);
                loginHint.Text = loginMessage ?? (login.Status switch
                {
                    MacLoginItemStatus.NeedsApproval when login.OpensAtLogin => "请在 macOS 登录项设置中允许 PiuLink。",
                    MacLoginItemStatus.Off when login.OpensAtLogin => "登录项已移除。关闭后重新启用此选项可重新注册。",
                    _ => null
                }) ?? autoStartMessage;
            }
            loginHint.IsVisible = !string.IsNullOrEmpty(loginHint.Text);
            displayHint.Text = running ? "停止主机后可更改启动时的默认屏幕。"
                : refreshingDisplays ? "正在读取屏幕…"
                : selectedDisplay is { Available: false } ? "所选屏幕已断开。请选择另一块屏幕。"
                : displayMessage ?? "启动主机时使用此屏幕。";
            viewLog.IsEnabled = File.Exists(host.LogPath);
            bool manageDevices = running && !changing && !updatingDevices;
            pairedDevices.IsEnabled = manageDevices && pairedDevices.Items.Count != 0;
            refreshDevices.IsEnabled = manageDevices;
            revokeAllDevices.IsEnabled = manageDevices && pairedDevices.Items.Count != 0;
            if (!running && !changing)
            {
                pairedDevices.ItemsSource = null;
                devicesHint.Text = "启动主机后可管理已配对设备。";
                activeSession = null;
                retainedSession = null;
                haveSessionState = false;
                sessionMessage = null;
                switchDisplayMessage = null;
                checkedGamepadSupport = false;
                gamepadEntitled = null;
            }
            requestInputAccess.IsEnabled = host.IsAvailable && !changing && !checkingInputAccess && inputAccessAllowed != true;
            inputAccessHint.Text = inputAccessMessage ?? (inputAccessAllowed switch
                {
                    true => "远程键盘和鼠标已获辅助功能授权。",
                    false => "远程键盘和鼠标尚未获辅助功能授权。",
                    null => "尚未确认远程键盘和鼠标权限。"
                });
            gamepadHint.IsVisible = running && gamepadEntitled.HasValue;
            gamepadHint.Text = gamepadEntitled switch
            {
                true => "主机签名包含虚拟手柄权限。",
                false => "主机签名缺少虚拟手柄权限。",
                null => null
            };
            sessionState.Text = !running ? "主机停止时没有串流。"
                : activeSession is { Phase: "streaming" } ? "正在串流"
                : activeSession is not null ? "正在启动串流"
                : retainedSession.HasValue ? "客户端已断开，仍可恢复上一次会话"
                : haveSessionState ? "等待客户端连接"
                : "等待会话状态";
            sessionPeer.IsVisible = activeSession is not null;
            sessionPeer.Text = activeSession is { } currentSession
                ? $"{currentSession.Address} · {currentSession.Width} × {currentSession.Height} · {currentSession.Fps} fps"
                : null;
            sessionHint.Text = sessionMessage;
            sessionHint.IsVisible = !string.IsNullOrEmpty(sessionMessage);
            liveSession.IsVisible = running && (activeSession is not null || retainedSession.HasValue || sessionHint.IsVisible);
            disconnectSession.IsVisible = activeSession is not null;
            disconnectSession.IsEnabled = running && !changing && !readingSession && !confirmingDisconnect &&
                !updatingDevices && activeSession is not null;
            releaseSession.IsVisible = retainedSession.HasValue;
            releaseSession.IsEnabled = running && !changing && !readingSession && !confirmingDisconnect &&
                !updatingDevices && retainedSession.HasValue;
            hostMenu?.Update(new HostMenuState(running, changing, haveSessionState, activeSession,
                launch.IsEnabled, stop.IsEnabled, disconnectSession.IsEnabled, true,
                running ? host.PendingAccessApproval?.Id : null,
                retainedSession, releaseSession.IsEnabled, loginStartup is not null, startAtLogin.IsChecked == true,
                startAtLogin.IsVisible && startAtLogin.IsEnabled));
            var activeDisplayId = activeSession is { Phase: "streaming" } ? activeSession.DisplayId : null;
            onlineDot.Background = running ? HostOnline : HostMuted;
            onlineLabel.Text = activeDisplayId.HasValue ? "正在远程串流" : running ? "可连接" : "主机已停止";
            localHostStatus.Text = running && host.PendingAccessApproval is not null
                ? "有设备请求连接"
                : changing ? "正在更新主机状态…"
                : host.IsAvailable ? onlineLabel.Text : "主机组件不可用";
            localHostIndicator.Background = running ? HostOnline : HostMuted;
            deviceCount.Content = $"已授权 {pairedDevices.Items.OfType<MacHostDevice>().Count(item => item.Enabled)} 台设备";
            sessionDisplayControls.IsVisible = running && activeDisplayId.HasValue;
            bool canVisitDisplays = sessionDisplayControls.IsVisible && !changing && !readingSession &&
                !confirmingDisconnect && !refreshingDisplays && host.CanListDisplays;
            currentDisplayHint.Text = activeDisplayId is { } currentId
                ? "正在采集：" + (availableDisplays.FirstOrDefault(display => display.Id == currentId)?.Label ?? $"屏幕 {currentId}")
                : null;
            refreshSessionDisplays.IsEnabled = canVisitDisplays;
            sessionDisplay.IsEnabled = canVisitDisplays && availableDisplays.Length > 0;
            switchDisplay.IsEnabled = sessionDisplay.IsEnabled &&
                sessionDisplay.SelectedItem is CaptureDisplayChoice { Id: { } target } && target != activeDisplayId;
            switchDisplayHint.Text = switchDisplayMessage;
            switchDisplayHint.IsVisible = !string.IsNullOrEmpty(switchDisplayMessage);
            updateTopology(displayInventory, activeSession, displayInventory
                .Where(display => virtualDisplays.Contains(display.Id)).Select(display => display.Id).ToHashSet());
            state.Text = actionMessage ?? host.LastError ?? (running
                ? "主机正在运行。退出 PiuLink 会停止主机。"
                : host.IsAvailable ? null
                : OperatingSystem.IsMacOSVersionAtLeast(13) ? "此安装包缺少内置的 Rust 主机。"
                : "本机被控需要 macOS 13 或更新版本。");
            state.IsVisible = !string.IsNullOrEmpty(state.Text);
            home.Start.IsVisible = !running && host.IsAvailable;
            home.Start.IsEnabled = launch.IsEnabled;
            bool screenMissing = screenAccessAllowed == false;
            bool inputMissing = inputAccessAllowed == false;
            bool permissionUnknown = (checkedScreenAccess && screenAccessAllowed is null) ||
                (checkedInputAccess && inputAccessAllowed is null);
            bool permissionReady = screenAccessAllowed == true && inputAccessAllowed == true;
            string readinessText = actionMessage ?? (changing ? "正在更新主机状态…"
                : !host.IsAvailable ? "主机组件不可用"
                : screenMissing ? "需要屏幕录制权限"
                : inputMissing ? "需要辅助功能权限"
                : permissionUnknown ? "暂时无法确认主机权限"
                : !permissionReady ? "正在检查主机权限…"
                : running ? "主机在线，可远程控制" : "权限已就绪，可以启动主机");
            if (home.Readiness.Text != readinessText)
            {
                home.Readiness.Text = readinessText;
                if (permissionReady && home.Readiness.IsLoaded && home.Readiness.IsEffectivelyVisible)
                    _ = MacPageMotion.EnterAsync(home.Readiness, lifetime.Token);
            }
            home.ReadinessDot.Background = running && permissionReady ? HostMatteSuccess : HostMatteSubtle;
            home.PermissionGuide.Text = screenMissing
                ? "要让手机看到桌面，请在「隐私与安全性 → 录屏与系统录音」中打开 PiuLink，再回到这里。"
                : inputMissing
                ? "要用手机移动鼠标和点击，请在「隐私与安全性 → 辅助功能」中打开 PiuLink，再回到这里。"
                : "请重新检查。确认权限后就可以用手机控制桌面。";
            home.ScreenAccess.IsVisible = screenMissing;
            home.ScreenAccess.IsEnabled = !checkingScreenAccess;
            home.InputAccess.IsVisible = inputMissing && !screenMissing;
            home.InputAccess.IsEnabled = requestInputAccess.IsEnabled;
            home.RecheckAccess.IsVisible = permissionUnknown && !screenMissing && !inputMissing;
            home.RecheckAccess.IsEnabled = !checkingScreenAccess && !checkingInputAccess;
            bool showPermissions = host.IsAvailable && !changing && (screenMissing || inputMissing || permissionUnknown);
            bool revealPermissions = showPermissions && !home.Permissions.IsVisible && home.View.IsEffectivelyVisible;
            home.Permissions.IsVisible = showPermissions;
            if (revealPermissions) _ = MacPageMotion.EnterAsync(home.Permissions, lifetime.Token);
            home.Session.IsVisible = disconnectSession.IsVisible;
            home.Disconnect.IsEnabled = disconnectSession.IsEnabled;
            home.PairingPill.IsVisible = running && host.PendingAccessApproval is not null;
            home.PairingText.Text = "收到远程访问请求";
            RefreshWebMatte();
        }

        void RefreshAddresses()
        {
            var (preferred, additional) = MacHostRuntime.GetConnectionAddresses();
            int port = host.HttpPort;
            address.Text = preferred.Length == 0 ? "暂未获取到局域网地址。"
                : string.Join("\n", preferred.Select(ip => MacHostPortConfig.FormatEndpoint(ip, port)));
            copyAddress.IsEnabled = preferred.Length != 0;
            otherAddresses.Text = string.Join("\n", additional.Select(ip => MacHostPortConfig.FormatEndpoint(ip, port)));
            otherConnections.IsVisible = additional.Length > 0;
        }

        Task UpdateCaptureDisplaysAsync() => captureRefresh is { IsCompleted: false } pending
            ? pending : captureRefresh = ReadCaptureDisplaysAsync();

        async Task RefreshCaptureInventoryAfterVirtualChangeAsync()
        {
            if (captureRefresh is { IsCompleted: false } pending) await pending;
            await UpdateCaptureDisplaysAsync();
        }

        async Task ReadCaptureDisplaysAsync()
        {
            if (closed || changing || refreshingDisplays || !host.CanListDisplays) return;
            refreshingDisplays = true;
            var selected = captureDisplay.SelectedItem as CaptureDisplayChoice;
            RefreshHostState();
            try
            {
                var displays = await host.ListDisplaysAsync(lifetime.Token);
                if (closed) return;
                virtualDisplays.UpdateCaptureInventory(displays);
                displayInventory = displays;
                var choices = new List<CaptureDisplayChoice> { automaticDisplay };
                var activeSelection = (sessionDisplay.SelectedItem as CaptureDisplayChoice)?.Id ?? activeSession?.DisplayId;
                foreach (var display in displays.OrderByDescending(item => item.Main).ThenBy(item => item.Y).ThenBy(item => item.X))
                {
                    string name = virtualDisplays.Contains(display.Id) ? VirtualDisplayName(display.Id)
                        : display.Main ? "主屏幕" : $"屏幕 {choices.Count}";
                    choices.Add(new CaptureDisplayChoice(display.Id, $"{name} · {display.Width} × {display.Height}"));
                }
                availableDisplays = choices.Skip(1).ToArray();
                sessionDisplay.ItemsSource = availableDisplays;
                sessionDisplay.SelectedItem = availableDisplays.FirstOrDefault(choice => choice.Id == activeSelection);
                if (selected?.Id is { } selectedId && !choices.Any(choice => choice.Id == selectedId))
                    choices.Add(selected with { Available = false });
                captureDisplay.ItemsSource = choices;
                captureDisplay.SelectedItem = choices.First(choice => choice.Id == selected?.Id);
                displayMessage = displays.Count == 0 ? "没有检测到活动屏幕。自动模式将在连接时选择主屏幕。" : null;
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception error)
            {
                if (!closed)
                {
                    displayMessage = "读取屏幕失败：" + error.Message;
                    availableDisplays = [];
                    displayInventory = [];
                    sessionDisplay.ItemsSource = null;
                    if (activeSession is not null) switchDisplayMessage = "无法读取可用屏幕。请刷新后重试。";
                }
            }
            finally
            {
                refreshingDisplays = false;
                if (!closed) RefreshHostState();
            }
        }

        async Task UpdateDeviceListAsync(MacHostDevice? device = null, bool? enabled = null, bool revokeAll = false)
        {
            if (closed || changing || updatingDevices || !host.IsRunning) return;
            updatingDevices = true;
            observedPairingRevision = host.PairingRevision;
            string action = revokeAll ? "撤销全部配对" : device is null ? "读取设备" : enabled switch
            {
                true => "启用设备",
                false => "停用设备",
                null => "撤销配对"
            };
            devicesHint.Text = $"正在{action}…";
            RefreshHostState();
            try
            {
                var devices = revokeAll
                    ? await host.RevokeAllDevicesAsync(lifetime.Token)
                    : await host.UpdateDevicesAsync(device?.Id, lifetime.Token, enabled);
                if (closed) return;
                pairedDevices.ItemsSource = devices;
                devicesHint.Text = revokeAll ? "已撤销全部设备配对。"
                    : device is not null ? enabled switch
                {
                    true => $"已启用「{device.DisplayName}」。",
                    false => $"已停用「{device.DisplayName}」。",
                    null => $"已撤销「{device.DisplayName}」的配对。"
                }
                    : devices.Count == 0 ? "还没有已配对设备。" : $"已配对 {devices.Count} 台设备。";
                if (revokeAll)
                {
                    await UpdateSessionAsync();
                    await refreshInvites();
                    await refreshFiles();
                }
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception error)
            {
                if (!closed)
                {
                    pairedDevices.ItemsSource = null;
                    devicesHint.Text = $"{action}失败：{error.Message}";
                }
            }
            finally
            {
                updatingDevices = false;
                if (!closed) RefreshHostState();
            }
        }

        async Task UpdateSessionAsync(Guid? target = null, bool releaseRetained = false)
        {
            if (closed || changing || readingSession || !host.IsRunning) return;
            if (!target.HasValue && (confirmingDisconnect || updatingDevices)) return;
            readingSession = true;
            lastSessionUpdate = Stopwatch.GetTimestamp();
            if (target.HasValue) sessionMessage = releaseRetained ? "正在清除可恢复会话…" : "正在断开串流…";
            RefreshHostState();
            try
            {
                var reply = releaseRetained && target is { } retained
                    ? await host.ReleaseRetainedSessionAsync(retained, lifetime.Token)
                    : await host.UpdateSessionAsync(target, lifetime.Token);
                if (closed) return;
                bool enteredStream = reply.Session is { Phase: "streaming", DisplayId: not null } next &&
                    (activeSession is not { Phase: "streaming", DisplayId: not null } current || current.Id != next.Id);
                ApplySession(reply.Session, reply.RetainedSessionId);
                guardianEnabled = reply.GuardianEnabled;
                sessionGuardian.IsChecked = guardianEnabled ?? true;
                haveSessionState = true;
                if (reply.Ok)
                    sessionMessage = !target.HasValue ? null : releaseRetained ? "已清除可恢复会话。" : "已断开这次串流。";
                else
                    sessionMessage = reply.Error switch
                    {
                        "retained_session_changed" => "原会话已变更。当前会话未受影响。",
                        "Session is no longer active" => "该会话已结束。当前会话未受影响。",
                        _ => reply.Error ?? "主机未接受会话操作。"
                    };
                if (enteredStream) await UpdateCaptureDisplaysAsync();
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception error)
            {
                if (!closed)
                {
                    haveSessionState = false;
                    ApplySession(null);
                    string failure = !target.HasValue ? "读取会话状态失败："
                        : releaseRetained ? "清除可恢复会话失败：" : "断开会话失败：";
                    sessionMessage = failure + error.Message;
                }
            }
            finally
            {
                readingSession = false;
                if (!closed) RefreshHostState();
            }
        }

        void ApplySession(MacHostSession? snapshot, Guid? retained = null)
        {
            var previous = activeSession;
            var previousRetained = retainedSession;
            activeSession = snapshot;
            retainedSession = retained;
            if (previous?.Id != snapshot?.Id) switchDisplayMessage = null;
            if (previous?.Id != snapshot?.Id || previous?.DisplayId != snapshot?.DisplayId)
                sessionDisplay.SelectedItem = availableDisplays.FirstOrDefault(choice => choice.Id == snapshot?.DisplayId);
            if (snapshot is null && retained is null && (previous is not null || previousRetained is not null) && host.IsRunning && !closed)
                Dispatcher.UIThread.Post(async () =>
                {
                    if (closed || !host.IsRunning) return;
                    await host.RevokeUntrustedPairedDevicesAsync(lifetime.Token);
                    if (!closed && host.IsRunning) await UpdateDeviceListAsync();
                });
        }

        sessionGuardian.Click += async (_, _) =>
        {
            if (guardianEnabled is not { } previous || !sessionGuardian.IsEnabled) return;
            bool requested = sessionGuardian.IsChecked == true;
            readingSession = true;
            RefreshHostState();
            try
            {
                var reply = await host.SetSessionGuardianAsync(requested, lifetime.Token);
                if (closed) return;
                guardianEnabled = reply.GuardianEnabled;
                ApplySession(reply.Session, reply.RetainedSessionId);
                if (!reply.Ok || guardianEnabled != requested)
                    SetHostFeedback("主机未能保存会话守护设置。");
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception)
            {
                if (!closed) SetHostFeedback("暂时无法确认会话守护设置。");
                guardianEnabled = null;
            }
            finally
            {
                readingSession = false;
                lastSessionUpdate = 0;
                if (!closed)
                {
                    sessionGuardian.IsChecked = guardianEnabled ?? previous;
                    RefreshHostState();
                }
            }
        };

        async Task SwitchSessionDisplayAsync()
        {
            if (closed || !switchDisplay.IsEnabled || activeSession is not { } session ||
                sessionDisplay.SelectedItem is not CaptureDisplayChoice { Id: { } id } target) return;
            readingSession = true;
            switchDisplayMessage = $"正在切换到「{target.Label}」…";
            RefreshHostState();
            try
            {
                var reply = await host.SwitchSessionDisplayAsync(session.Id, id, lifetime.Token);
                if (closed || changing || !host.IsRunning) return;
                ApplySession(reply.Session, reply.RetainedSessionId);
                if (reply is { Ok: true, Session: { Phase: "streaming" } confirmed } && confirmed.Id == session.Id && confirmed.DisplayId == id)
                    switchDisplayMessage = $"已切换到「{target.Label}」。";
                else if (reply.Session?.Id != session.Id)
                    sessionMessage = "原会话已结束。";
                else
                    switchDisplayMessage = "主机未确认切换。请刷新可用屏幕后重试。";
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception)
            {
                if (!closed && !changing && host.IsRunning)
                    switchDisplayMessage = "无法确认这次切换。请查看当前采集屏幕。";
            }
            finally
            {
                readingSession = false;
                lastSessionUpdate = 0;
                if (!closed) RefreshHostState();
            }
        }

        Task RefreshInputAccessAsync(bool prompt = false) => inputAccessRefresh is { IsCompleted: false } pending
            ? pending : inputAccessRefresh = ReadInputAccessAsync(prompt);

        async Task ReadInputAccessAsync(bool prompt)
        {
            if (closed || changing || checkingInputAccess || !host.IsAvailable) return;
            if (prompt && !requestInputAccess.IsEnabled) return;
            checkingInputAccess = true;
            long revision = hostPermissionsRevision;
            lastInputAccessUpdate = Stopwatch.GetTimestamp();
            if (prompt) inputAccessMessage = "正在请求 macOS 辅助功能授权…";
            RefreshHostState();
            try
            {
                bool allowed = await host.ReadInputAccessAsync(prompt, lifetime.Token);
                if (closed || changing || revision != hostPermissionsRevision) return;
                bool justGranted = allowed && inputAccessAllowed != true;
                checkedInputAccess = true;
                inputAccessAllowed = allowed;
                inputAccessMessage = prompt && !allowed ? "当前尚未授权。可在辅助功能设置中允许主机使用远程键盘和鼠标。" : null;
                if (justGranted && permissionGuide is { Permission: MacHostPermission.Accessibility } guide)
                    guide.Window.Close();
                if (prompt && !allowed) await OpenPermissionGuideAsync(MacHostPermission.Accessibility);
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception)
            {
                if (!closed && !changing && revision == hostPermissionsRevision)
                {
                    checkedInputAccess = true;
                    if (!prompt) inputAccessAllowed = null;
                    inputAccessMessage = "暂时无法读取主机的辅助功能授权状态。";
                    if (prompt) await OpenPermissionGuideAsync(MacHostPermission.Accessibility);
                }
            }
            finally
            {
                checkingInputAccess = false;
                if (!closed) RefreshHostState();
            }
        }

        Task RefreshStartupPermissionsAsync() => Task.WhenAll(RefreshScreenAccessAsync(), RefreshInputAccessAsync());

        async Task RefreshScreenAccessAsync()
        {
            if (closed || checkingScreenAccess || !host.IsAvailable) return;
            checkingScreenAccess = true;
            lastScreenAccessUpdate = Stopwatch.GetTimestamp();
            RefreshHostState();
            try
            {
                bool allowed = await host.ReadScreenAccessAsync(false, lifetime.Token);
                if (closed) return;
                bool justGranted = allowed && screenAccessAllowed != true;
                checkedScreenAccess = true;
                screenAccessAllowed = allowed;
                if (justGranted && permissionGuide is { Permission: MacHostPermission.ScreenRecording } guide)
                {
                    guide.Window.Close();
                    if (inputAccessAllowed == false)
                        await ShowFirstMissingPermissionAsync();
                }
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception)
            {
                if (closed) return;
                checkedScreenAccess = true;
                screenAccessAllowed = null;
            }
            finally
            {
                checkingScreenAccess = false;
                if (!closed) RefreshHostState();
            }
        }

        async Task RefreshGamepadSupportAsync()
        {
            if (closed || changing || !host.IsRunning || checkedGamepadSupport) return;
            checkedGamepadSupport = true;
            long revision = hostPermissionsRevision;
            try
            {
                bool entitled = await host.ReadGamepadSupportAsync(lifetime.Token);
                if (closed || changing || !host.IsRunning || revision != hostPermissionsRevision) return;
                gamepadEntitled = entitled;
                RefreshHostState();
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception error)
            {
                await LocalLog.WriteAsync($"Could not read Host virtual gamepad permission: {error.GetType().Name}");
            }
        }

        async Task ChangeHostStateAsync(bool start, bool useConfiguredMedia = true)
        {
            if (changing) return;
            var selectedDisplay = captureDisplay.SelectedItem as CaptureDisplayChoice;
            if (start && (selectedDisplay is not { Available: true } || (useConfiguredMedia && !microphone.CanStart)))
            {
                actionMessage = selectedDisplay is not { Available: true }
                    ? "未检测到可用显示器，请先检查采集权限或显示器设置。"
                    : "虚拟音频/麦克风尚未就绪，请在独立控制台检查音频设置。";
                SetHostFeedback(actionMessage);
                RefreshHostState();
                return;
            }
            string? microphoneDeviceId = useConfiguredMedia ? microphone.DeviceId : null;
            SetHostFeedback(null);
            changing = true;
            ++hostPermissionsRevision;
            checkedInputAccess = false;
            inputAccessAllowed = null;
            inputAccessMessage = null;
            checkedGamepadSupport = false;
            gamepadEntitled = null;
            actionMessage = start ? "正在启动主机…" : "正在停止主机…";
            RefreshHostState();
            try
            {
                await inviteChanges.WaitAsync(lifetime.Token);
                try
                {
                    await stopExternalInviteAsync();
                    if (start)
                        await host.StartAsync(selectedDisplay!.Id, lifetime.Token, useConfiguredMedia && shareClipboard.IsChecked == true,
                            microphoneDeviceId: microphoneDeviceId,
                            microphoneDefaultInput: useConfiguredMedia && microphone.UseAsDefaultInput);
                    else
                        await host.StopAsync(lifetime.Token);
                }
                finally { inviteChanges.Release(); }
                actionMessage = null;
                if (loginStartup is { } login)
                {
                    try
                    {
                        if (!login.SetStartHost(start, start ? selectedDisplay?.Id : null) && start)
                            login.SetStartHost(true, null);
                    }
                    catch (Exception error) when (error is IOException or UnauthorizedAccessException) { }
                }
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception error)
            {
                actionMessage = (start ? "主机启动失败：" : "主机停止失败：") + error.Message;
            }
            finally
            {
                changing = false;
                if (!closed)
                {
                    RefreshAddresses();
                    RefreshHostState();
                }
            }
            if (inputAccessRefresh is { IsCompleted: false } preflight) await preflight;
            await RefreshStartupPermissionsAsync();
            if (start)
            {
                await RefreshGamepadSupportAsync();
                await microphone.RefreshStatusAsync();
                await virtualDisplays.RefreshAsync();
                await refreshDeviceAccess();
                await refreshInvites();
                await UpdateSessionAsync();
                await UpdateDeviceListAsync();
                await refreshPublishedApps();
                await refreshFiles();
            }
            else
            {
                await UpdateCaptureDisplaysAsync();
                await microphone.RefreshDevicesAsync();
            }
        }

        async Task StartHostWithAppAsync()
        {
            if (loginStartup is not { StartsHost: true } login || StartupHostProbe is not null ||
                !host.IsAvailable || closed || host.IsRunning || preparingLoginStart) return;
            preparingLoginStart = true;
            RefreshHostState();
            try
            {
                autoStartMessage = await login.StartOnceAsync(async () =>
                {
                    await UpdateCaptureDisplaysAsync();
                    return closed ? [] : displayInventory;
                }, async id =>
                {
                    if (closed || host.IsRunning) return;
                    captureDisplay.SelectedItem = id is { } displayId
                        ? availableDisplays.Single(item => item.Id == displayId) : automaticDisplay;
                    await ChangeHostStateAsync(true, useConfiguredMedia: false);
                });
            }
            finally
            {
                preparingLoginStart = false;
                if (!closed) RefreshHostState();
            }
        }

        async Task OpenHostItemAsync(Func<Task<bool>> open, string failure)
        {
            SetHostFeedback(null);
            try
            {
                if (!await open()) SetHostFeedback(failure);
            }
            catch (Exception error)
            {
                SetHostFeedback(failure + " " + error.Message);
            }
        }

        launch.Click += async (_, _) => await ChangeHostStateAsync(true);
        microphone.ConfigurationChanged += RefreshHostState;
        virtualDisplays.RefreshCaptureInventory = RefreshCaptureInventoryAfterVirtualChangeAsync;
        stop.Click += async (_, _) => await ChangeHostStateAsync(false);
        refreshDisplays.Click += async (_, _) => await UpdateCaptureDisplaysAsync();
        refreshSessionDisplays.Click += async (_, _) =>
        {
            if (!refreshSessionDisplays.IsEnabled) return;
            switchDisplayMessage = null;
            await UpdateCaptureDisplaysAsync();
        };
        captureDisplay.SelectionChanged += (_, _) =>
        {
            if (!refreshingDisplays && !preparingLoginStart && loginStartup is { StartsHost: true } login &&
                captureDisplay.SelectedItem is CaptureDisplayChoice { Available: true } selection)
            {
                try { autoStartMessage = login.SaveDisplay(selection.Id) ? null : "未更新自启屏幕。系统无法识别这块屏幕。"; }
                catch (Exception error) when (error is IOException or UnauthorizedAccessException)
                { autoStartMessage = "无法保存自启屏幕。"; }
            }
            RefreshHostState();
        };
        void ChangeLoginStartup(bool enabled)
        {
            if (loginStartup is not { } login) return;
            try { loginMessage = login.SetOpenAtLogin(enabled); }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            { loginMessage = "无法保存登录项设置。"; }
            RefreshHostState();
        }
        async Task ChangeStartHostWithAppAsync(bool enabled)
        {
            if (loginStartup is not { } login) return;
            try
            {
                autoStartMessage = login.SetStartHost(enabled, (captureDisplay.SelectedItem as CaptureDisplayChoice)?.Id)
                    ? null : "无法识别所选屏幕。请选择主屏幕（自动）或另一块屏幕。";
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            { autoStartMessage = "无法保存主机自启设置。"; }
            RefreshHostState();
            if (enabled && autoStartMessage is null) await StartHostWithAppAsync();
        }
        startAtLogin.Click += (_, _) => ChangeLoginStartup(startAtLogin.IsChecked == true);
        startHostWithApp.Click += async (_, _) => await ChangeStartHostWithAppAsync(startHostWithApp.IsChecked == true);
        loginSettings.Click += (_, _) => loginStartup?.OpenSettings();
        sessionDisplay.SelectionChanged += (_, _) => RefreshHostState();
        switchDisplay.Click += async (_, _) => await SwitchSessionDisplayAsync();
        refreshDevices.Click += async (_, _) => await UpdateDeviceListAsync();
        async Task ToggleDeviceAsync(MacHostDevice device)
        {
            if (device.Enabled && !await ConfirmHostActionAsync("停用设备",
                $"停用「{device}」？这台设备的串流会断开。可在此重新启用。", "停用设备")) return;
            if (pairedDevices.Items.OfType<MacHostDevice>().Any(current => current.Id == device.Id && current.Enabled == device.Enabled))
                await UpdateDeviceListAsync(device, !device.Enabled);
        }
        async Task RevokeDeviceAsync(MacHostDevice device)
        {
            bool approved = await ConfirmHostActionAsync("撤销设备配对",
                $"撤销「{device}」的配对？这台设备的串流会断开，重新连接需要再次配对。", "撤销配对");
            if (approved && pairedDevices.Items.OfType<MacHostDevice>().Any(current => current.Id == device.Id))
                await UpdateDeviceListAsync(device);
        }
        pairedDevices.ItemTemplate = new FuncDataTemplate<MacHostDevice>((device, _) => device is null ? null :
            HostPairedDeviceRow(device, ToggleDeviceAsync, RevokeDeviceAsync));
        revokeAllDevices.Click += async (_, _) =>
        {
            if (!revokeAllDevices.IsEnabled) return;
            int count = pairedDevices.Items.Count;
            bool approved = await ConfirmHostActionAsync("撤销全部配对",
                $"撤销这台 Mac 的全部设备配对（当前列表 {count} 台）？正在进行的串流将断开，所有设备需要重新配对。",
                "撤销全部配对");
            if (approved && revokeAllDevices.IsEnabled)
                await UpdateDeviceListAsync(revokeAll: true);
        };
        async Task DisconnectSessionAsync()
        {
            if (!disconnectSession.IsEnabled || activeSession is not { } session) return;
            confirmingDisconnect = true;
            RefreshHostState();
            try
            {
                if (await ConfirmHostActionAsync("断开串流",
                    $"断开来自 {session.Address} 的这次串流？主机会继续等待后续连接。", "断开串流"))
                    await UpdateSessionAsync(session.Id);
            }
            finally
            {
                confirmingDisconnect = false;
                if (!closed) RefreshHostState();
            }
        }
        disconnectSession.Click += async (_, _) => await DisconnectSessionAsync();
        disconnectMacHostSession = DisconnectSessionAsync;
        async Task ReleaseSessionAsync()
        {
            if (!releaseSession.IsEnabled || retainedSession is not { } session) return;
            confirmingDisconnect = true;
            RefreshHostState();
            try
            {
                if (await ConfirmHostActionAsync("清除可恢复会话",
                    "清除后，客户端需要重新发起串流。", "清除会话"))
                    await UpdateSessionAsync(session, releaseRetained: true);
            }
            finally
            {
                confirmingDisconnect = false;
                if (!closed) RefreshHostState();
            }
        }
        releaseSession.Click += async (_, _) => await ReleaseSessionAsync();
        viewLog.Click += async (_, _) => await OpenHostItemAsync(
            () => Launcher.LaunchFileInfoAsync(new FileInfo(host.LogPath)), "无法打开主机日志。");
        async Task OpenPermissionGuideAsync(MacHostPermission permission)
        {
            if (closed || openingPermissionGuide) return;
            openingPermissionGuide = true;
            try
            {
                if (permissionGuide is { } current && current.Permission != permission) current.Window.Close();
                if (permissionGuide is null && MacAppBundlePath() is { } path &&
                    await ShowMacPermissionGuideAsync(path, permission) is { } guide)
                {
                    permissionGuide = (guide, permission);
                    guide.Closed += (_, _) => permissionGuide = null;
                }
                if (closed) return;
                bool isScreen = permission == MacHostPermission.ScreenRecording;
                string pane = isScreen ? "Privacy_ScreenCapture" : "Privacy_Accessibility";
                await OpenHostItemAsync(
                    () => Launcher.LaunchUriAsync(new Uri($"x-apple.systempreferences:com.apple.preference.security?{pane}")),
                    isScreen ? "无法打开录屏与系统录音设置。" : "无法打开辅助功能设置。");
            }
            finally { openingPermissionGuide = false; }
        }

        async Task ShowFirstMissingPermissionAsync()
        {
            if (closed || StartupHostProbe is not null || permissionGuide is not null || MacAppBundlePath() is not { } bundlePath)
                return;
            string? installFolder = Path.GetDirectoryName(bundlePath);
            if (installFolder != "/Applications" &&
                installFolder != Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Applications"))
                return;
            MacHostPermission permission;
            string seenFile;
            if (screenAccessAllowed == false)
            {
                permission = MacHostPermission.ScreenRecording;
                seenFile = "recording-guide-shown";
            }
            else if (inputAccessAllowed == false)
            {
                permission = MacHostPermission.Accessibility;
                seenFile = "accessibility-guide-shown";
            }
            else return;
            string seenPath = Path.Combine(DesktopPlatform.Config, seenFile);
            if (File.Exists(seenPath)) return;
            OpenSection(macHostRoute);
            await OpenPermissionGuideAsync(permission);
            if (permissionGuide?.Permission != permission) return;
            try
            {
                Directory.CreateDirectory(DesktopPlatform.Config);
                File.WriteAllText(seenPath, bundlePath);
            }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }
        recording.Click += async (_, _) => await OpenPermissionGuideAsync(MacHostPermission.ScreenRecording);
        accessibility.Click += async (_, _) => await OpenPermissionGuideAsync(MacHostPermission.Accessibility);
        requestInputAccess.Click += async (_, _) => await RefreshInputAccessAsync(prompt: true);

        var heroStatus = HostStatusPill(new StackPanel
        {
            Orientation = Orientation.Horizontal, Spacing = 6, Children = { onlineDot, onlineLabel },
        });
        heroStatus.HorizontalAlignment = HorizontalAlignment.Left;
        var hostIdentity = new StackPanel
        {
            Orientation = Orientation.Horizontal, Spacing = 10,
            Children =
            {
                new Border { Width = 30, Height = 30, Background = HostBrush("#E6FFFFFF"), CornerRadius = new CornerRadius(9),
                    Child = HostNavigationIcon(HostScreenIcon, 16) },
                new TextBlock { Text = Environment.MachineName, FontSize = 22, FontWeight = FontWeight.SemiBold,
                    TextTrimming = TextTrimming.CharacterEllipsis, VerticalAlignment = VerticalAlignment.Center },
            },
        };
        var addressPass = new Border
        {
            Background = HostBrush("#DCE9E7"), BorderBrush = HostBrush("#ADFFFFFF"), BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(10), Padding = new Thickness(10, 7), Child = address,
        };
        address.FontFamily = new FontFamily("Menlo");
        copyAddress.Click += async (_, _) =>
        {
            if (Clipboard is not { } clipboard || !copyAddress.IsEnabled || address.Text is not { } current) return;
            await clipboard.SetTextAsync(current);
            SetHostFeedback("已复制连接地址。");
        };
        var addressRow = new Grid { ColumnDefinitions = new ColumnDefinitions("*,Auto"), ColumnSpacing = 8,
            Children = { addressPass, copyAddress } };
        Grid.SetColumn(copyAddress, 1);
        var addressInfo = HostCard("本机连接地址", addressRow, otherConnections);
        var hero = HostOverview(new StackPanel
        {
            Spacing = 8,
            Children = { Flow(heroStatus, deviceCount), hostIdentity, state, Flow(launch, stop, configureAccess) },
        }, inviteQrCard, inviteCard, inviteOptions);
        var openNetwork = new Button { Content = "查看网络" };
        void OpenDevices()
        {
            OpenSection(deviceSection);
        }
        deviceCount.Click += (_, _) => OpenDevices();
        void OpenAccess(bool? finishInvite, bool returnToCompact = false)
        {
            inviteAfterAccess = finishInvite;
            compactInviteAfterAccess = returnToCompact;
            setAccessHint(finishInvite.HasValue
                ? "设置连接密码后保存，PiuLink 会返回连接页生成局域网二维码。连接密码可留空，由机主在 Mac 上批准连接。"
                : null);
            OpenDevices();
            Dispatcher.UIThread.Post(() => accessCard.BringIntoView());
        }
        void ClearPendingInvite()
        {
            inviteAfterAccess = null;
            compactInviteAfterAccess = false;
            setAccessHint(null);
        }
        configureAccess.Click += (_, _) => OpenAccess(null);
        onAccessSaved = async settings =>
        {
            if (compactAccess is { } dialog && settings is { Enabled: true, HasPassword: true })
            {
                dialog.Close();
                return;
            }
            if (inviteAfterAccess is not { } copyLink || !hostPageVisible ||
                macHostRoute?.IsChecked != true || !console.IsEffectivelyVisible || deviceSection?.IsChecked != true) return;
            bool openCompactQr = compactInviteAfterAccess && !copyLink;
            if (compactInviteAfterAccess) setConsole(false);
            ClearPendingInvite();
            if (overviewSection is { } overviewRoute) overviewRoute.IsChecked = true;
            if (openCompactQr) await homeInvites.ShowQr(CompactQrIsCurrent);
            else await showLocalQr(copyLink);
        };
        var loginTile = HostCard("启动设置", startAtLogin, startHostWithApp, loginHint, loginSettings);
        loginTile.IsVisible = loginStartup is not null;
        var controlHeading = HostGroupHeader("快捷控制中心");
        var guardianTile = HostCard("会话守护", sessionGuardian,
            HostHint("断开后保留 12 秒供客户端重连。超时后清除恢复记录。"));
        var engineAdmissionOpen = new Button { Content = "设备授权与密码" };
        engineAdmissionOpen.Click += (_, _) => OpenAccess(null);
        var engineAdmissionCard = HostCard("串流引擎与准入",
            HostHint("管理 PiuLinkHost 准入密码、一次性授权与已受信设备。"),
            Flow(engineAdmissionOpen));
        var inviteChannelOpen = new Button { Content = "查看/管理邀请" };
        inviteChannelOpen.Click += async (_, _) => await showLocalQr(false);
        var inviteChannelCard = HostCard("邀请通道与直连",
            HostHint("生成局域网或 P2P 加密邀请二维码，快速配对客户端。"),
            Flow(inviteChannelOpen));
        var overview = new Control[]
        {
            liveSession, hostFeedbackCard, hero,
            controlHeading, loginTile, guardianTile,
            HostGroupHeader("直连通道与服务状态"), addressInfo, engineAdmissionCard, inviteChannelCard,
            HostCard("网络与唤醒", HostHint("在同一网络下连接、查看私有组网或从客户端远程唤醒。"), Flow(openNetwork)),
        };

        var openSystemDisplays = new Button { Content = "打开系统显示器设置" };
        openSystemDisplays.Click += async (_, _) => await OpenHostItemAsync(
            () => Launcher.LaunchUriAsync(new Uri("x-apple.systempreferences:com.apple.Displays-Settings.extension")),
            "无法打开系统显示器设置。");
        var refreshDisplaysToolbox = new Button { Content = "刷新显示器拓扑" };
        refreshDisplaysToolbox.Click += async (_, _) => await UpdateCaptureDisplaysAsync();
        var displayToolboxCard = HostCard("桌面与窗口修复工具箱",
            HostHint("串流或切换虚拟屏后若窗口位置异常，可刷新采集列表或前往系统显示器设置调整排列。"),
            Flow(refreshDisplaysToolbox, openSystemDisplays));
        var guideScreenBtn = new Button { Content = "屏幕录制权限" };
        guideScreenBtn.Click += async (_, _) => await OpenPermissionGuideAsync(MacHostPermission.ScreenRecording);
        var guideInputBtn = new Button { Content = "辅助功能权限" };
        guideInputBtn.Click += async (_, _) => await OpenPermissionGuideAsync(MacHostPermission.Accessibility);
        var displayGuideExpander = new Expander
        {
            Header = "虚拟显示器与录屏权限指南",
            Content = new StackPanel
            {
                Spacing = 10,
                Children =
                {
                    HostHint("macOS 使用 ScreenCaptureKit 采集物理或虚拟显示器。如果无法发现屏幕或画面黑屏，请确认已开启「屏幕录制」与「辅助功能」权限。"),
                    Flow(guideScreenBtn, guideInputBtn)
                }
            }
        };
        var screens = new Control[]
        {
            HostGroupHeader("显示器采集拓扑"), topologyView,
            HostGroupHeader("屏幕管理"),
            HostCard("当前采集目标", displayHint, Label("显示器", captureDisplay), Flow(refreshDisplays), sessionDisplayControls),
            virtualDisplays.View,
            displayToolboxCard,
            displayGuideExpander,
        };

        var pairedDevicesCard = HostCard("已配对与授信设备", devicesHint, pairedDevices, Flow(refreshDevices, revokeAllDevices));
        var endDeviceSessionBtn = new Button { Content = "断开当前串流" };
        endDeviceSessionBtn.Click += async (_, _) => await DisconnectSessionAsync();
        var openOverviewFromDevice = new Button { Content = "管理会话守护" };
        openOverviewFromDevice.Click += (_, _) => OpenSection(overviewSection);
        var deviceSessionCard = HostCard("会话状态与守护",
            HostHint("查看并断开当前活动串流，或前往「连接」页调整 12 秒断线守护开关。"),
            Flow(endDeviceSessionBtn, openOverviewFromDevice));
        var devices = new Control[]
        {
            HostGroupHeader("设备授权"), pairedDevicesCard,
            accessSlot,
            HostGroupHeader("远端应用、会话与输入"), deviceSessionCard, publishedAppsCard, microphone.View,
            HostCard("输入与剪贴板", shareClipboard, inputAccessHint, gamepadHint, Flow(requestInputAccess)),
        };

        var privateNetStatus = HostHint("正在读取局域网与私有组网地址…");
        void RefreshPrivateNetSummary()
        {
            var (preferred, additional) = MacHostRuntime.GetConnectionAddresses();
            var allIps = preferred.Concat(additional).Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
            var tailscaleIps = allIps.Where(ip => ip.StartsWith("100.", StringComparison.Ordinal)).ToArray();
            privateNetStatus.Text = tailscaleIps.Length > 0
                ? $"检测到私有组网（Tailscale / CGNAT）地址：{string.Join(" · ", tailscaleIps)}"
                : allIps.Length > 0
                    ? $"当前局域网地址：{string.Join(" · ", allIps.Take(3))}。如需跨网直连，可安装 Tailscale 或使用 P2P 邀请。"
                    : "暂未检测到可用局域网或私有组网地址。";
        }
        RefreshPrivateNetSummary();
        var refreshPrivateNet = new Button { Content = "刷新网络地址" };
        refreshPrivateNet.Click += (_, _) =>
        {
            RefreshAddresses();
            RefreshPrivateNetSummary();
        };
        var privateNetworkCard = HostCard("私有组网（Tailscale / 局域网）", privateNetStatus, Flow(refreshPrivateNet));
        var network = new Control[]
        {
            HostGroupHeader("连接与私有组网"), privateNetworkCard, portsCard, CreateHostWakeCard(),
            HostGroupHeader("文件传输"), filesCard,
        };

        var langPath = Path.Combine(DesktopPlatform.Config, "language.txt");
        string activeLang = File.Exists(langPath) ? File.ReadAllText(langPath).Trim() : "system";
        if (activeLang is not ("system" or "zh-CN" or "zh-TW" or "en-US")) activeLang = "system";
        var langBar = new WrapPanel { Margin = new Thickness(0, 2, 0, 0) };
        var langStatus = HostHint("更改将在下次启动或刷新页面时生效。");
        foreach (var (code, label) in new[]
        {
            ("system", "跟随系统"), ("zh-CN", "简体中文"), ("zh-TW", "繁體中文"), ("en-US", "English")
        })
        {
            var radio = new RadioButton
            {
                Classes = { "client-filter" },
                Content = label,
                GroupName = "MacHostLanguage",
                IsChecked = activeLang == code,
                Margin = new Thickness(0, 0, 6, 4),
            };
            radio.IsCheckedChanged += (_, _) =>
            {
                if (radio.IsChecked != true) return;
                try
                {
                    Directory.CreateDirectory(DesktopPlatform.Config);
                    File.WriteAllText(langPath, code);
                    langStatus.Text = $"已保存语言偏好：{label}。";
                }
                catch (IOException) { langStatus.Text = "无法保存语言偏好。"; }
            };
            langBar.Children.Add(radio);
        }
        var languageCard = HostCard("界面语言", langBar, langStatus);
        var hostVersionText = typeof(MainWindow).Assembly.GetName().Version?.ToString(3) ?? "0.1.23";
        var checkUpdateFromHost = new Button { Content = "检查更新" };
        checkUpdateFromHost.Click += (_, _) => macWebUpdateButton?.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
        var exportSkillFromHost = new Button { Content = "导出诊断 Skill" };
        exportSkillFromHost.Click += async (_, _) => await ExportDiagnoseSkillAsync();
        var versionUpdateCard = HostCard("版本与诊断支持",
            HostHint($"PiuLink Host · v{hostVersionText}"),
            Flow(checkUpdateFromHost, exportSkillFromHost));
        var openSharingPrefs = new Button { Content = "打开系统共享设置" };
        openSharingPrefs.Click += async (_, _) => await OpenHostItemAsync(
            () => Launcher.LaunchUriAsync(new Uri("x-apple.systempreferences:com.apple.Sharing-Settings.extension")),
            "无法打开系统共享设置。");
        var sshCard = HostCard("OpenSSH 远程终端",
            HostHint("macOS 端可在「系统设置 → 通用 → 共享 → 远程登录」开启 SSH，客户端即可从设备菜单一键打开终端。"),
            Flow(openSharingPrefs));
        var openConfigFolder = new Button { Content = "打开配置目录" };
        openConfigFolder.Click += async (_, _) => await OpenHostItemAsync(
            () => Launcher.LaunchUriAsync(new Uri(new DirectoryInfo(DesktopPlatform.Config).FullName)),
            "无法打开配置目录。");
        var exportSkillFromAdvanced = new Button { Content = "导出诊断 Skill (ZIP)" };
        exportSkillFromAdvanced.Click += async (_, _) => await ExportDiagnoseSkillAsync();
        var advancedConfigExpander = new Expander
        {
            Header = "高级配置与诊断包",
            Content = new StackPanel
            {
                Spacing = 10,
                Children =
                {
                    HostHint($"配置目录：{DesktopPlatform.Config}"),
                    Flow(exportSkillFromAdvanced, openConfigFolder)
                }
            }
        };
        var settings = new Control[]
        {
            HostGroupHeader("语言与版本"), languageCard, versionUpdateCard, sshCard,
            HostGroupHeader("系统权限与自检"), diagnosticsCard,
            HostCard("macOS 权限",
                HostHint("第一次串流时，macOS 可能提示允许屏幕与系统录音。当前串流会随远程键鼠操作重新检查辅助功能权限。"),
                Flow(accessibility, recording)),
            advancedConfigExpander,
            HostGroupHeader("运行日志"), logCard,
        };
        readMacHostSettingsSnapshot = async () =>
        {
            var (preferred, additional) = MacHostRuntime.GetConnectionAddresses();
            var allIps = preferred.Concat(additional).Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
            var tailscaleIps = allIps.Where(ip => ip.StartsWith("100.", StringComparison.Ordinal)).ToArray();
            string inboxPath = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Downloads", "PiuLink");
            string currentLang = File.Exists(langPath) ? File.ReadAllText(langPath).Trim() : "system";
            if (currentLang is not ("system" or "zh-CN" or "zh-TW" or "en-US")) currentLang = "system";

            MacHostAccessSettings? access = null;
            IReadOnlyList<MacHostDevice> paired = [];
            MacHostVirtualDisplayState? vddState = null;
            MacHostMicrophoneStatus? micStatus = null;
            string? readError = null;
            if (host.IsRunning && !closed)
            {
                try
                {
                    access = await host.ReadDeviceAccessAsync(lifetime.Token);
                    paired = await host.UpdateDevicesAsync(null, lifetime.Token);
                    cachedTrustedCount = access.TrustedDevices?.Length ?? 0;
                    pairedDevices.ItemsSource = paired;
                }
                catch (Exception error) when (error is IOException or InvalidOperationException or TimeoutException)
                {
                    readError = error.Message;
                }
                try { vddState = await host.ListVirtualDisplaysAsync(lifetime.Token); }
                catch (Exception error) when (error is IOException or InvalidOperationException or TimeoutException) { }
                try { micStatus = await host.ReadMicrophoneStatusAsync(lifetime.Token); }
                catch (Exception error) when (error is IOException or InvalidOperationException or TimeoutException) { }
            }

            var trustedList = access?.TrustedDevices ?? [];
            var authorizedDevices = trustedList.Select(d => new
            {
                Key = $"trusted:{d.Fingerprint}",
                d.Name,
                Kind = "trusted",
                Fingerprint = (string?)d.Fingerprint,
                PairedId = (string?)null,
                Trusted = true,
                Enabled = true
            }).Concat(paired.Select(d => new
            {
                Key = $"paired:{d.Id:D}",
                Name = d.DisplayName,
                Kind = "paired",
                Fingerprint = (string?)null,
                PairedId = (string?)d.Id.ToString("D"),
                Trusted = false,
                d.Enabled
            })).ToArray();

            string vddText = !host.IsRunning ? "主机未运行"
                : vddState?.Available == true
                    ? (vddState.Displays.Length > 0 ? $"已创建 {vddState.Displays.Length} 块" : "可用（未创建）")
                    : "不可用";
            string micText = !host.IsRunning ? "主机未运行"
                : micStatus is { Enabled: true }
                    ? (micStatus.Active ? "回传中" : $"已启用（{micStatus.DeviceName ?? "虚拟麦克风"}）")
                    : "未启用";

            return new
            {
                Installed = host.IsAvailable,
                Ready = host.IsRunning && !changing,
                Running = host.IsRunning,
                HasPassword = access?.HasPassword ?? hasAccessPassword(),
                Port = host.HttpPort,
                DefaultPort = MacHostPortConfig.DefaultHttpPort,
                Addresses = allIps.Take(6).ToArray(),
                VirtualDisplayStatus = vddText,
                VirtualDisplays = (vddState?.Displays ?? []).Select(d => new { d.Id, d.Width, d.Height, d.Fps }).ToArray(),
                CanCreateVirtualDisplay = host.IsRunning && vddState?.Available == true,
                MicrophoneStatus = micText,
                OpenSshStatus = "系统共享（远程登录）",
                AuthorizedDeviceCount = authorizedDevices.Length,
                AuthorizedDevices = authorizedDevices,
                ActiveStreamCount = activeSession is null ? 0 : 1,
                ActiveSessionPeer = activeSession?.Address,
                Fingerprint = access?.HostFingerprint,
                AutoStart = startAtLogin.IsChecked == true,
                SilentStart = startHostWithApp.IsChecked == true,
                SessionGuardian = sessionGuardian.IsChecked == true,
                TailscaleStatus = tailscaleIps.Length > 0 ? $"已连接 ({string.Join(", ", tailscaleIps)})" : "未检测到",
                AllowPublicDirect = webInviteState?.Active == true,
                CustomPortEnabled = host.HttpPort != MacHostPortConfig.DefaultHttpPort,
                CustomPort = host.HttpPort,
                OpenSshRunning = false,
                CompanionStatus = host.IsRunning ? $"运行中 · {MacHostPortConfig.CompanionPort}" : "未运行",
                FileTransferStatus = host.IsRunning ? $"运行中 · {MacHostPortConfig.FileTransferPort}" : "未运行",
                InboxPath = inboxPath,
                HostLanguage = currentLang,
                InputAccessAllowed = inputAccessAllowed,
                ScreenAccessAllowed = screenAccessAllowed,
                InputAccessStatus = inputAccessAllowed switch { true => "已授权", false => "未授权（仅可观看）", null => "检测中" },
                ScreenAccessStatus = screenAccessAllowed switch { true => "已授权", false => "未授权", null => "检测中" },
                Error = readError
            };
        };
        runMacHostSettingsAction = async (cmd, value, flag) =>
        {
            if (closed) return;
            switch (cmd)
            {
                case "refresh":
                    if (host.IsRunning)
                    {
                        await refreshDeviceAccess();
                        await UpdateDeviceListAsync();
                        await UpdateSessionAsync();
                        await refreshInvites();
                    }
                    break;
                case "set-password":
                    if (host.IsRunning)
                    {
                        await SaveAccessAsync(true, string.IsNullOrWhiteSpace(value) ? null : value.Trim(), lifetime.Token);
                        await refreshDeviceAccess();
                    }
                    break;
                case "untrust-device":
                    if (host.IsRunning && !string.IsNullOrWhiteSpace(value))
                    {
                        var updated = await host.RevokeDeviceTrustAsync(value.Trim(), lifetime.Token);
                        cachedTrustedCount = updated.TrustedDevices?.Length ?? 0;
                        await refreshDeviceAccess();
                    }
                    break;
                case "remove-device":
                    var rawRemoveVal = value?.Trim() ?? "";
                    var cleanPaired = rawRemoveVal.StartsWith("paired:", StringComparison.Ordinal) ? rawRemoveVal["paired:".Length..] : rawRemoveVal;
                    var cleanTrusted = rawRemoveVal.StartsWith("trusted:", StringComparison.Ordinal) ? rawRemoveVal["trusted:".Length..] : rawRemoveVal;
                    if (host.IsRunning && Guid.TryParse(cleanPaired, out var removeId) && removeId != Guid.Empty)
                        pairedDevices.ItemsSource = await host.UpdateDevicesAsync(removeId, lifetime.Token);
                    else if (host.IsRunning && !string.IsNullOrWhiteSpace(cleanTrusted))
                    {
                        var updated = await host.RevokeDeviceTrustAsync(cleanTrusted, lifetime.Token);
                        cachedTrustedCount = updated.TrustedDevices?.Length ?? 0;
                        await refreshDeviceAccess();
                    }
                    break;
                case "toggle-device":
                    var rawToggleVal = value?.Trim() ?? "";
                    var cleanToggleId = rawToggleVal.StartsWith("paired:", StringComparison.Ordinal) ? rawToggleVal["paired:".Length..] : rawToggleVal;
                    if (host.IsRunning && Guid.TryParse(cleanToggleId, out var toggleId) && toggleId != Guid.Empty && flag is bool en)
                        pairedDevices.ItemsSource = await host.UpdateDevicesAsync(toggleId, lifetime.Token, en);
                    break;
                case "toggle-autostart":
                    ChangeLoginStartup(flag ?? !(startAtLogin.IsChecked == true));
                    break;
                case "toggle-silentstart":
                    await ChangeStartHostWithAppAsync(flag ?? !(startHostWithApp.IsChecked == true));
                    break;
                case "toggle-session-guardian":
                    if (host.IsRunning)
                    {
                        var reply = await host.SetSessionGuardianAsync(flag ?? !(sessionGuardian.IsChecked == true), lifetime.Token);
                        guardianEnabled = reply.GuardianEnabled;
                        sessionGuardian.IsChecked = guardianEnabled ?? true;
                    }
                    break;
                case "create-vdd":
                    if (host.IsRunning)
                    {
                        await host.CreateVirtualDisplayAsync(1920, 1080, 60, lifetime.Token);
                        await UpdateCaptureDisplaysAsync();
                    }
                    break;
                case "remove-vdd":
                    if (host.IsRunning && uint.TryParse(value, out var vddId))
                    {
                        await host.RemoveVirtualDisplayAsync(vddId, lifetime.Token);
                        await UpdateCaptureDisplaysAsync();
                    }
                    break;
                case "disconnect-stream":
                    await DisconnectSessionAsync();
                    break;
                case "mic-settings":
                    OpenSection(deviceSection, microphone.View);
                    break;
                case "toggle-public-direct":
                    if (runMacHostInviteAction != null)
                        await runMacHostInviteAction((flag ?? webInviteState?.Active != true) ? "enable" : "disable");
                    break;
                case "save-host-port":
                    int? nextPort = string.IsNullOrWhiteSpace(value) ? null
                        : MacHostPortConfig.TryParse(value.Trim(), out var parsedPort) ? parsedPort
                            : throw new ArgumentException("请输入 1024–65514 之间且与 PiuLink 服务无冲突的端口。");
                    if (host.HttpPort == (nextPort ?? MacHostPortConfig.DefaultHttpPort)) break;
                    bool wasRunning = host.IsRunning;
                    if (wasRunning) await ChangeHostStateAsync(false);
                    try { await host.SaveHttpPortAsync(nextPort, lifetime.Token); }
                    finally
                    {
                        if (wasRunning && !closed && !host.IsRunning) await ChangeHostStateAsync(true);
                    }
                    break;
                case "toggle-openssh":
                    await Launcher.LaunchUriAsync(new Uri("x-apple.systempreferences:com.apple.Sharing-Settings.extension"));
                    break;
                case "request-input-access":
                    await RefreshInputAccessAsync(prompt: true);
                    break;
                case "open-screen-access":
                    await OpenPermissionGuideAsync(MacHostPermission.ScreenRecording);
                    break;
                case "recheck-permissions":
                    await RefreshStartupPermissionsAsync();
                    break;
                case "view-current-password":
                    if (host.IsRunning) await ShowMacHostPasswordAsync(host);
                    break;
                case "send-files":
                    OpenSection(networkSection, filesCard);
                    break;
                case "open-inbox":
                    var inbox = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Downloads", "PiuLink");
                    Directory.CreateDirectory(inbox);
                    await Launcher.LaunchUriAsync(new Uri(inbox));
                    break;
                case "set-language":
                    if (value is "system" or "zh-CN" or "zh-TW" or "en-US")
                    {
                        Directory.CreateDirectory(DesktopPlatform.Config);
                        File.WriteAllText(langPath, value);
                    }
                    break;
                case "open-logs":
                    OpenSection(preferencesSection, logCard);
                    break;
                case "open-console":
                    OpenSection(overviewSection);
                    break;
            }
            if (!closed) RefreshHostState();
        };
        var tabs = new (string Title, string Subtitle, string Icon, Control[] Controls)[]
        {
            ("连接", "管理这台 Mac 的远程访问。", "M3,3 H17 V13 H3 Z M10,13 V17 M6,17 H14", overview),
            ("屏幕", "查看多显示器采集拓扑，管理物理显示器和虚拟屏幕。", "M2,3 H14 V13 H2 Z M6,17 H18 V8 H14", screens),
            ("设备", "管理已配对授信设备、串流应用与远端麦克风。", "M3,4 H15 V13 H3 Z M11,16 H17 V8 H15", devices),
            ("网络", "查看本机连接地址，管理文件传输和远程唤醒。", "M3,8 Q10,1 17,8 M6,11 Q10,7 14,11 M9,14 Q10,13 11,14 M10,16 V17", network),
            ("偏好设置", "管理 macOS 权限并运行系统自检。", "M3,5 H17 M3,10 H17 M3,15 H17 M7,3 V7 M13,8 V12 M8,13 V17", settings),
        };
        foreach (var (title, subtitle, icon, children) in tabs)
        {
            var section = new MacBentoPanel([liveSession, hostFeedbackCard, hero, topologyView,
                publishedAppsCard, diagnosticsCard, filesCard, accessSlot, pairedDevicesCard,
                displayGuideExpander, advancedConfigExpander, .. children.OfType<TextBlock>()]);
            foreach (var child in children) section.Children.Add(child);
            var tab = new RadioButton
            {
                Classes = { "route", "mac-route" },
                Content = new StackPanel
                {
                    Orientation = Orientation.Horizontal, Spacing = 9,
                    Children = { HostNavigationIcon(icon), new TextBlock { Text = title, VerticalAlignment = VerticalAlignment.Center } },
                },
                GroupName = "MacHostSections",
                HorizontalAlignment = HorizontalAlignment.Stretch,
                MinHeight = 38,
            };
            AutomationProperties.SetName(tab, title);
            tab.IsCheckedChanged += (_, _) =>
            {
                if (tab.IsChecked != true)
                {
                    if (ReferenceEquals(children, devices))
                        ClearPendingInvite();
                    return;
                }
                pageTitle.Text = title;
                pageSubtitle.Text = subtitle;
                viewport.Content = section;
                scroll.Offset = default;
                if (section.IsLoaded) _ = MacPageMotion.EnterAsync(section, lifetime.Token);
            };
            if (ReferenceEquals(children, devices)) deviceSection = tab;
            if (ReferenceEquals(children, screens)) screenSection = tab;
            if (ReferenceEquals(children, network))
            {
                networkSection = tab;
                openNetwork.Click += (_, _) => tab.IsChecked = true;
            }
            if (ReferenceEquals(children, settings))
            {
                preferencesSection = tab;
                navigation.Children.Add(new Border { Height = 1, Background = HostDivider, Margin = new Thickness(10, 9) });
            }
            navigation.Children.Add(tab);
            if (ReferenceEquals(children, overview))
            {
                overviewSection = tab;
                tab.IsChecked = true;
            }
        }
        refreshStatus.Click += async (_, _) =>
        {
            refreshStatus.IsEnabled = false;
            try
            {
                RefreshAddresses();
                await virtualDisplays.RefreshAsync();
                await UpdateCaptureDisplaysAsync();
                await UpdateSessionAsync();
                await UpdateDeviceListAsync();
                await refreshInvites();
                await RefreshStartupPermissionsAsync();
            }
            finally { refreshStatus.IsEnabled = true; }
        };

        var timer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
        timer.Tick += async (_, _) =>
        {
            RefreshHostState();
            var approval = pollAccessApproval();
            if (host.PairingRevision != observedPairingRevision) await UpdateDeviceListAsync();
            if ((permissionGuide?.Permission == MacHostPermission.Accessibility || (hostPageVisible && host.IsRunning)) &&
                Stopwatch.GetElapsedTime(lastInputAccessUpdate) >= TimeSpan.FromSeconds(5))
                await RefreshInputAccessAsync();
            if (permissionGuide?.Permission == MacHostPermission.ScreenRecording &&
                Stopwatch.GetElapsedTime(lastScreenAccessUpdate) >= TimeSpan.FromSeconds(5))
                await RefreshScreenAccessAsync();
            if ((hostPageVisible || hostMenu != null) && Stopwatch.GetElapsedTime(lastSessionUpdate) >= TimeSpan.FromSeconds(2))
                await UpdateSessionAsync();
            if (hostPageVisible) await microphone.RefreshStatusAsync();
            await approval;
        };
        Opened += async (_, _) =>
        {
            timer.Start();
            loginStartup?.Refresh();
            RefreshHostState();
            await Task.WhenAll(RefreshStartupPermissionsAsync(), StartHostWithAppAsync());
            await ShowFirstMissingPermissionAsync();
            if (!closed && StartupHostProbe is null && loginStartup is { StartsHost: true } &&
                (screenAccessAllowed == false || inputAccessAllowed == false))
                OpenSection(macHostRoute);
        };
        page.AttachedToVisualTree += async (_, _) =>
        {
            hostPageVisible = true;
            await UpdateCaptureDisplaysAsync();
            await microphone.RefreshDevicesAsync();
            await microphone.RefreshStatusAsync();
            await virtualDisplays.RefreshAsync();
            await RefreshStartupPermissionsAsync();
            await refreshDeviceAccess();
            await refreshInvites();
            await UpdateSessionAsync();
            await refreshPublishedApps();
            await refreshFiles();
        };
        page.DetachedFromVisualTree += (_, _) =>
        {
            hostPageVisible = false;
            ClearPendingInvite();
        };
        Activated += async (_, _) =>
        {
            loginStartup?.Refresh();
            RefreshAddresses();
            RefreshHostState();
            await RefreshStartupPermissionsAsync();
            if (hostPageVisible) await virtualDisplays.RefreshAsync();
        };
        Closed += (_, _) =>
        {
            timer.Stop();
            host.Dispose();
        };
        RefreshAddresses();
        RefreshHostState();
        return page;
    }

    private (Control View, Action Sync, Func<Task> Refresh) CreatePublishedAppsCard(MacHostRuntime host)
    {
        var published = new ComboBox { PlaceholderText = "选择已发布应用" };
        var name = new TextBox { Watermark = "客户端显示的名称", MaxLength = 160 };
        var path = new TextBox { Watermark = "/Applications/应用.app", MaxLength = 4096 };
        var hint = HostHint("启动主机后可管理发布应用。");
        var choose = new Button { Content = "选择 Mac 应用" };
        var publish = new Button { Content = "发布应用" };
        var unpublish = new Button { Content = "取消发布" };
        var refresh = new Button { Content = "刷新发布列表" };
        bool updating = false;

        string AppPath() => Path.TrimEndingDirectorySeparator(path.Text?.Trim() ?? "");
        bool CanPublish()
        {
            var bundle = AppPath();
            return name.Text?.Trim() is { Length: > 0 } label &&
                label.EnumerateRunes().Count() <= 80 && !label.Any(char.IsControl) &&
                Path.IsPathFullyQualified(bundle) && bundle.EndsWith(".app", StringComparison.OrdinalIgnoreCase) &&
                Encoding.UTF8.GetByteCount(bundle) <= 4096;
        }

        void Sync()
        {
            bool running = host.IsRunning;
            bool editable = running && !updating;
            name.IsEnabled = path.IsEnabled = choose.IsEnabled = refresh.IsEnabled = editable;
            publish.IsEnabled = editable && CanPublish();
            published.IsEnabled = editable && published.Items.Count != 0;
            unpublish.IsEnabled = published.IsEnabled && published.SelectedItem is MacHostApp { Desktop: false };
            if (!running)
            {
                published.ItemsSource = null;
                hint.Text = "启动主机后可管理发布应用。";
            }
        }

        async Task UpdateAsync(Func<CancellationToken, Task<IReadOnlyList<MacHostApp>>> action, string progress,
            string? success = null, bool clearDraft = false)
        {
            if (closed || updating || !host.IsRunning) return;
            updating = true;
            hint.Text = progress;
            int? selected = (published.SelectedItem as MacHostApp)?.Id;
            Sync();
            try
            {
                var apps = await action(lifetime.Token);
                if (closed) return;
                published.ItemsSource = apps;
                published.SelectedItem = apps.FirstOrDefault(app => app.Id == selected) ?? apps.First();
                hint.Text = success ?? (apps.Count == 1 ? "当前发布桌面。" : $"当前发布 {apps.Count} 项。");
                if (clearDraft) name.Text = path.Text = "";
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception error)
            {
                if (!closed) hint.Text = "应用管理失败：" + error.Message;
            }
            finally
            {
                updating = false;
                if (!closed) Sync();
            }
        }

        Task Refresh() => UpdateAsync(host.ListAppsAsync, "正在读取发布列表…");

        name.TextChanged += (_, _) => Sync();
        path.TextChanged += (_, _) => Sync();
        published.SelectionChanged += (_, _) => Sync();
        refresh.Click += async (_, _) => await Refresh();
        bool pickingBundle = false;
        choose.Click += (_, _) =>
        {
            if (pickingBundle) return;
            pickingBundle = true;
            try
            {
                if (!OperatingSystem.IsMacOS() || MacApplicationPicker.SelectBundle() is not { } bundle || closed) return;
                path.Text = Path.TrimEndingDirectorySeparator(bundle);
                if (string.IsNullOrWhiteSpace(name.Text)) name.Text = Path.GetFileNameWithoutExtension(AppPath());
            }
            catch (Exception error)
            {
                if (!closed) hint.Text = "无法选择 Mac 应用：" + error.Message;
            }
            finally
            {
                pickingBundle = false;
            }
        };
        publish.Click += async (_, _) =>
        {
            if (!CanPublish()) return;
            string title = name.Text!.Trim();
            string bundle = AppPath();
            await UpdateAsync(token => host.PublishAppAsync(title, bundle, token), "正在发布应用…",
                $"已发布「{title}」。", clearDraft: true);
        };
        unpublish.Click += async (_, _) =>
        {
            if (published.SelectedItem is not MacHostApp { Desktop: false } app) return;
            bool approved = await ConfirmHostActionAsync("取消发布应用",
                $"从客户端应用列表移除「{app.Name}」？已打开的应用会继续运行。", "取消发布");
            if (approved && published.SelectedItem is MacHostApp current && current.Id == app.Id)
                await UpdateAsync(token => host.UnpublishAppAsync(app.Id, token), "正在取消发布…", $"已取消发布「{app.Name}」。");
        };
        var view = HostCard("发布应用",
            HostHint("客户端打开已发布的应用时，应用会在这台 Mac 上启动，并串流当前选定的完整屏幕。"),
            hint, Label("已发布应用", published), Flow(refresh, unpublish),
            Label("显示名称", name), Label("Mac 应用路径", path), Flow(choose, publish));
        Sync();
        return (view, Sync, Refresh);
    }

    private static TextBlock HostHint(string text) =>
        new() { Classes = { "hint" }, Text = text, TextWrapping = TextWrapping.Wrap };
}
