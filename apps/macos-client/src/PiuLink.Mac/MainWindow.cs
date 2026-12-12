using System.Collections.ObjectModel;
using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Security.Authentication;
using System.Security.Cryptography;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Layout;
using Avalonia.Media;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Storage;
using PiuLink.Client.Core.Streaming;

namespace PiuLink.Mac;

public sealed partial class MainWindow : Window
{
    private const string LocalNetworkGuidance = "Mac 无法连接所选主机。如果主机在同一局域网，请在「系统设置 → 隐私与安全性 → 本地网络」允许 PiuLink，然后重试。";
    private static readonly Uri LocalNetworkSettings = new("x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork");
    private static bool IsAppStoreBuild =>
#if PIULINK_APP_STORE
        true;
#else
        false;
#endif
    internal string? StartupHostProbe { private get; init; }
    internal string? StartupConnectHost { private get; init; }
    internal string? StartupConnectPassword { private get; set; }
    private readonly JsonHostRepository repository;
    private readonly CancellationTokenSource lifetime = new();
    private readonly Panel controls = OperatingSystem.IsMacOS() ? new StackPanel { Spacing = 14 } : new Grid();
    private readonly ComboBox hosts = new() { HorizontalAlignment = HorizontalAlignment.Stretch };
    private readonly ComboBox managedHosts = new() { HorizontalAlignment = HorizontalAlignment.Stretch };
    private readonly ComboBox apps = new() { HorizontalAlignment = HorizontalAlignment.Stretch };
    private readonly TextBox name = new() { Watermark = "主机备注（可选）" };
    private readonly TextBox address = new() { Watermark = "Host 邀请链接、IP 或 Tailscale 地址" };
    private static string EngineName => OperatingSystem.IsLinux() ? "串流引擎" : "PiuLink 接收器";
    private readonly TextBox engine = new() { Text = DesktopPlatform.FindEngine(), Watermark = $"{EngineName}可执行文件路径" };
    private readonly TextBlock status = new() { TextWrapping = TextWrapping.Wrap, Text = "正在读取主机…" };
    private readonly TextBlock accessNotice = new() { IsVisible = false, TextWrapping = TextWrapping.Wrap };
    private readonly ComboBox resolution = Options("1920x1080", "1280x720", "1920x1200", "2560x1440", "2560x1600", "3440x1440", "3840x2160");
    private readonly ComboBox fps = Options("60", "30", "90", "120", "144", "165");
    private readonly ComboBox bitrate = Options("20000", "10000", "40000", "80000");
    private readonly ComboBox bitrateMode = LabeledOptions(("fixed", "固定"), ("balanced", "自动 · 均衡"),
        ("stable", "自动 · 稳定"), ("quality", "自动 · 画质"));
    private readonly ComboBox displayMode = LabeledOptions(("windowed", "窗口"), ("fullscreen", "全屏"), ("borderless", "无边框窗口"));
    private readonly ComboBox hostGamepad = LabeledOptions(("default", "主机默认"), ("x360", "Xbox 360"), ("ds4", "DualShock 4"), ("ds5", "DualSense（USB/IP）"));
    private readonly ComboBox hostMicrophone = LabeledOptions(("auto", "主机默认"), ("wasapi", "Windows 虚拟音频"), ("usbip", "USB/IP 麦克风"));
    private readonly ComboBox codec = LabeledOptions(("auto", "自动"), ("H.264", "H.264（兼容）"), ("HEVC", "HEVC"), ("AV1", "AV1"));
    private readonly ComboBox audioMode = LabeledOptions(("stereo", "立体声"), ("5.1-surround", "5.1 环绕声"), ("7.1-surround", "7.1 环绕声"));
    private readonly CheckBox hdr = new() { Content = "高动态范围画面（HDR）" };
    private readonly CheckBox yuv444 = new() { Content = "色度采样 4:4:4", IsChecked = false };
    private readonly CheckBox vsync = new() { Content = "减少画面撕裂" };
    private readonly CheckBox framePacing = new() { Content = "减少画面抖动" };
    private readonly CheckBox desktopMouse = new() { Content = "为桌面操作优化鼠标" };
    private readonly CheckBox muteOnBlur = new() { Content = "切到其他窗口时静音" };
    private readonly CheckBox multipleGamepads = new() { Content = "允许多个手柄" };
    private readonly CheckBox audioOnHost = new() { Content = "两端同时播放声音" };
    private readonly CheckBox macClipboard = new() { Content = "串流时双向同步文字剪贴板", IsChecked = false };
    private readonly CheckBox sharedRustReceiver = new() { Content = "优先使用共享 Rust 接收器" };
    private readonly ComboBox hostDisplay = new() { HorizontalAlignment = HorizontalAlignment.Stretch };
    private readonly TextBlock displayHint = new() { Classes = { "hint" } };
    private readonly Button connect;
    private readonly Button refreshApps;
    private readonly Button pair;
    private readonly Button remove;
    private readonly Button? editRemark;
    private readonly Button disconnectInvite;
    private readonly Button saveSettings;
    private readonly Button refreshDisplays;

    private List<HostProfile> saved = [];
    private (Guid HostId, HostEndpoint Endpoint, string? Invite, string Permit, long Issued)? pendingPermit;
    private bool loaded;
    private bool busy;
    private bool closed;
    private LinuxFileSendWindow? fileWindow;
    private HostDisplayInventory? displayInventory;
    private PiuLink.Updates.UpdateInfo? offeredUpdate;
    private string? previousInstaller;
    private Button? macWebUpdateBaseButton;
    private Process? activeClientStreamProcess;
    private bool userRequestedStreamDisconnect;
    private sealed record DisplayChoice(string? Id, string Label)
    {
        public override string ToString() => Label;
    }
    private sealed record SettingChoice(string Value, string Label)
    {
        public override string ToString() => Label;
    }

    public MainWindow() : this(new JsonHostRepository(Path.Combine(DesktopPlatform.Config, "hosts.json")),
        OperatingSystem.IsMacOS() ? MacHostLoginStartup.Create() : null, true) { }

    internal MainWindow(JsonHostRepository repository) : this(repository, null, false) { }

    internal MainWindow(JsonHostRepository repository, bool useMatteWeb) : this(repository, null, useMatteWeb) { }

    private MainWindow(JsonHostRepository repository, MacHostLoginStartup? loginStartup, bool useMatteWeb)
    {
        this.repository = repository;
        this.useMatteWeb = useMatteWeb;
        bool mac = OperatingSystem.IsMacOS();
        SyncMacThemeVariant();
        Classes.Add("matte-workspace");
        if (mac)
        {
            ReadMacAppearance();
        }
        Title = mac ? "PiuLink" : $"PiuLink · {DesktopPlatform.Name}";
        Width = mac ? 1040 : 1080;
        Height = 720;
        MinWidth = 640;
        MinHeight = 500;
        var home = Page(mac ? "设备" : "远程控制", mac
            ? ""
            : "选择已保存的电脑和应用，开始远程连接。");
        var devices = Page("我的设备", "添加主机、发现局域网设备或管理保存的记录。");
        var settings = Page(mac ? "画面与输入" : "画面、声音与输入", "为所选电脑选择串流参数。");
        var support = Page(mac ? "应用设置" : "帮助与更新", $"PiuLink for {DesktopPlatform.Name} · {typeof(MainWindow).Assembly.GetName().Version?.ToString(3)} 预览版");
        var deviceControls = new StackPanel { Spacing = 14 };

        deviceControls.Children.Add(Card("添加电脑", Label("主机地址或邀请链接", address), Label("显示名称", name),
            Flow(Action("添加主机", () => AddHost(false), "resolve", primary: true),
                Action("用邀请链接打洞", () => AddHost(true), "p2p"))));
        remove = Action("移除所选主机", RemoveHost);
        disconnectInvite = Action("断开 P2P 连接", async () =>
        {
            await DisconnectMacHostTunnelsAsync(SelectedHost());
        });
        var deviceActions = Flow(Action("发现设备", DiscoverHosts), disconnectInvite, remove);
        if (mac)
        {
            editRemark = Action("编辑备注", EditMacDeviceRemarkAsync);
            deviceActions.Children.Insert(1, editRemark);
        }
        deviceControls.Children.Add(Card("设备管理", Label("已保存的电脑", managedHosts), deviceActions));
        if (OperatingSystem.IsMacOS()) deviceControls.Children.Add(CreateClientWakeCard());
        devices.Children.Add(deviceControls);
        if (mac) SetClientPageHeader(devices, CreateBackToMatteHomeButton());

        connect = Action("开始串流", () => mac ? StartMacConnectionAsync(null) : Stream(), "stream", primary: true);
        refreshApps = Action("刷新应用", RefreshApps, "host");
        pair = Action("授权并连接", AuthorizeHostAsync, "pair");
        if (mac)
        {
            sendToHost = Action("发送文件到所选电脑", () => OpenClientFileSender());
            sendFolderToHost = Action("发送文件夹", () => OpenClientFileSender(directory: true));
            sendFolderToHost.IsVisible = MacDirectoryTransfer.IsAvailable;
            controls.Children.Add(CreateMacClientControls(sendToHost, sendFolderToHost));
            var addDevice = ClientButton("添加设备", OpenMacAddDevice);
            var history = ClientButton("连接历史", ShowMacClientHistory);
            addDevice.IsVisible = history.IsVisible = false;
            hosts.SelectionChanged += (_, _) => addDevice.IsVisible = history.IsVisible = hosts.SelectedIndex >= 0;
            var settingsMenu = ClientButton("设置", () => macClientRoutes["应用设置"].IsChecked = true);
            SetClientPageHeader(home, history, addDevice, settingsMenu);
            home.Children.Insert(0, new Border
            {
                Classes = { "matte-brand-header" },
                Child = CreateAboutButton()
            });
        }
        else
            controls.Children.Add(CreateLinuxHomeClientCard());
        if (mac)
        {
            home.Children.Add(controls);
            home.Children.Add(liveStreamModeButton);
        }
        else
        {
            home.MaxWidth = 1040;
            AttachLinuxHomeHeader(home);
            home.Children.Add(CreateLinuxHomeSplitBody(controls));
            home.Children.Add(CreateLinuxMicrophonePanel());
        }
        status.Classes.Add("hint");
        if (mac) status.Classes.Add("client-status-text");
        Avalonia.Automation.AutomationProperties.SetLiveSetting(status, Avalonia.Automation.AutomationLiveSetting.Polite);
        var updateButton = new Button { Content = "检查更新" };
        macWebUpdateButton = updateButton;
        var chooseBase = new Button { Content = "选择旧安装包", IsVisible = false };
        macWebUpdateBaseButton = chooseBase;
        string? preparedUpdatePath = null;
        var openUpdateButton = new Button { Content = "打开安装包", IsVisible = false };
        openUpdateButton.Click += (_, _) => {
            if (string.IsNullOrWhiteSpace(preparedUpdatePath)) return;
            try {
                System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(preparedUpdatePath) { UseShellExecute = true });
            } catch (Exception launchError) when (launchError is System.ComponentModel.Win32Exception or InvalidOperationException) {
                try {
                    System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(
                        System.IO.Path.GetDirectoryName(preparedUpdatePath)!) { UseShellExecute = true });
                } catch {
                    status.Text = "无法直接打开，请手动打开：" + preparedUpdatePath;
                }
            }
        };
        chooseBase.Click += async (_, _) => await ChooseUpdateBaseAsync();
        updateButton.Click += async (_, _) => {
            updateButton.IsEnabled = false;
            chooseBase.IsEnabled = false;
            openUpdateButton.IsEnabled = false;
            try {
                var channel = PiuLink.Updates.ReleaseDownload.Channel(false);
                if (offeredUpdate == null) {
                    preparedUpdatePath = null;
                    offeredUpdate = await PiuLink.Updates.ReleaseDownload.CheckAsync(channel);
                    status.Text = offeredUpdate == null ? "当前已是最新版本。" : $"发现 {offeredUpdate.Version} 版，可复用本机旧安装包。";
                } else {
                    var prepared = await PiuLink.Updates.ReleaseDownload.PrepareAsync(channel, offeredUpdate, previousInstaller);
                    string preparedVersion = offeredUpdate.Version;
                    offeredUpdate = null;
                    previousInstaller = null;
                    preparedUpdatePath = prepared.Path;
                    status.Text = $"已校验 {preparedVersion} 安装包，下载 {prepared.Downloaded / 1048576.0:F1} MiB，复用 {prepared.Reused / 1048576.0:F1} MiB。点击「打开安装包」继续安装。";
                    try {
                        System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(
                            System.IO.Path.GetDirectoryName(prepared.Path)!) { UseShellExecute = true });
                    } catch (Exception launchError) when (launchError is System.ComponentModel.Win32Exception or InvalidOperationException) {
                        status.Text += " 文件位于 " + prepared.Path;
                    }
                }
            } catch (Exception error) {
                offeredUpdate = null;
                status.Text = "更新未完成：" + error.Message;
            }
            finally {
                chooseBase.IsVisible = offeredUpdate != null;
                chooseBase.IsEnabled = true;
                openUpdateButton.IsVisible = !string.IsNullOrWhiteSpace(preparedUpdatePath);
                openUpdateButton.IsEnabled = true;
                updateButton.Content = offeredUpdate == null ? "检查更新" : "下载更新";
                updateButton.IsEnabled = true;
                RefreshWebMatte();
            }
        };
        var keyMappingsButton = new Button { Content = "键盘按键映射" };
        keyMappingsButton.Click += async (_, _) => await OpenKeyMappingsAsync();
        var updates = Card("软件更新", Flow(openUpdateButton, updateButton, chooseBase));
        if (!mac)
            Activated += (_, _) => linuxHostState?.SyncUi?.Invoke();
        var options = new StackPanel { Spacing = 12 };
        saveSettings = Action("保存到所选电脑", SaveStreamSettings, primary: true);
        refreshDisplays = Action("读取主机屏幕", RefreshDisplays, "host");
        var displays = Card("主机屏幕", Label("连接时使用的屏幕", hostDisplay), displayHint, Flow(refreshDisplays));
        ToolTip.SetTip(yuv444, "在主机和解码器支持时，保留彩色文字和图形的边缘细节。");
        ToolTip.SetTip(macClipboard, "仅与支持此功能的主机同步串流期间新复制的文字。");
        if (mac)
        {
            SetClientPageHeader(settings, CreateBackToMatteHomeButton(), saveSettings);
            options.Children.Add(CreateMacClientSettings(keyMappingsButton, displays));
            settings.Children.Add(options);
        }
        else
        {
            options.Children.Add(Flow(Label("分辨率", resolution), Label("帧率", fps), Label("码率 kbps", bitrate)));
            options.Children.Add(Flow(Label("窗口模式", displayMode), Label("视频编解码器", codec), Label("码率模式", bitrateMode)));
            options.Children.Add(Flow(hdr, yuv444, vsync, framePacing));
            options.Children.Add(Label("声道", audioMode));
            options.Children.Add(Flow(audioOnHost, muteOnBlur));
            options.Children.Add(Flow(desktopMouse, multipleGamepads));
            options.Children.Add(Flow(Label("主机手柄类型", hostGamepad), Label("主机麦克风后端", hostMicrophone)));
            options.Children.Add(Flow(keyMappingsButton));
            options.Children.Add(sharedRustReceiver);
            options.Children.Add(new TextBlock { Classes = { "hint" },
                Text = "已验证的 PiuLink 局域网连接优先使用共享 Rust，支持 H.264 或 HEVC SDR 和立体声。" });
            options.Children.Add(new TextBlock { Text = $"{EngineName}路径", FontWeight = FontWeight.SemiBold });
            options.Children.Add(new TextBlock { Classes = { "hint" },
                Text = "整合版默认使用随包安装的接收引擎，也可填写其他兼容引擎的绝对路径。" });
            options.Children.Add(engine);
            settings.Children.Add(Card("串流设置", options));
            settings.Children.Add(displays);
            settings.Children.Add(Flow(saveSettings));
            settings.Children.Add(CreateLinuxClientPortCard());
        }
        var diagnostics = Card("诊断", Action("查看日志", ShowLogs));
        if (mac)
        {
            SetClientPageHeader(support, CreateBackToMatteHomeButton());
            support.Children.Add(CreateMacApplicationSettings(diagnostics, updates));
        }
        else support.Children.AddRange([updates, diagnostics]);
        // Engine path and format controls must share the connection's busy state.
        controls.PropertyChanged += (_, change) =>
        {
            if (change.Property == IsEnabledProperty)
                options.IsEnabled = displays.IsEnabled = deviceControls.IsEnabled = controls.IsEnabled;
        };
        Closed += (_, _) => { closed = true; DisposeLinuxHostResources(); lifetime.Cancel(); };
        var pages = new List<(string Label, Control Page)> { (mac ? "连接" : "远程控制", home) };
        if (mac)
        {
            pages.AddRange([("画面与输入", settings), ("我的设备", devices)]);
            if (!IsAppStoreBuild) pages.Add((HostRoute, CreateMacHostPage(loginStartup)));
            pages.Add(("应用设置", support));
        }
        else
            pages.AddRange([("我的设备", devices), ("串流设置", settings), (HostRoute, CreateLinuxHostPage()),
                ("帮助与更新", support)]);
        Content = Workspace(pages.ToArray());

        hosts.SelectionChanged += (_, _) =>
        {
            managedHosts.SelectedIndex = hosts.SelectedIndex;
            accessNotice.IsVisible = false;
            apps.ItemsSource = null; apps.SelectedIndex = -1;
            var profile = hosts.SelectedIndex >= 0 && hosts.SelectedIndex < saved.Count ? SelectedHost().StreamSettings : null;
            ApplyStreamSettings(profile);
            displayInventory = null;
            SetDisplayChoices(hosts.SelectedIndex >= 0 ? SelectedHost().DisplayId : null);
            if (hosts.SelectedIndex >= 0 && hosts.SelectedIndex < saved.Count)
            {
                var host = SelectedHost();
                var recent = OperatingSystem.IsMacOS() && host.AppAuthorizationRequired ? [] : host.RecentApplications?
                    .Where(n => !string.IsNullOrWhiteSpace(n) && !n.StartsWith('-'))
                    .Distinct(StringComparer.Ordinal).ToArray() ?? [];
                apps.ItemsSource = recent;
                apps.SelectedIndex = recent.Length > 0 ? 0 : -1;
                status.Text = OperatingSystem.IsMacOS() ? MacClientIdleStatus()
                    : recent.Length > 0 ? "已选中上次使用的应用，可直接开始串流。" : "刷新应用后即可连接。";
            }
            UpdateControls();
        };
        managedHosts.SelectionChanged += (_, _) =>
        {
            if (managedHosts.SelectedIndex >= 0) hosts.SelectedIndex = managedHosts.SelectedIndex;
        };
        apps.SelectionChanged += (_, _) => UpdateControls();
        Opened += async (_, _) => await Run(async () =>
        {
            if (loaded) return;
            await LocalLog.WriteAsync($"{DesktopPlatform.Name} client started");
            saved = (await repository.LoadAsync(lifetime.Token)).ToList();
            loaded = true; RenderHosts(saved.MaxBy(h => h.LastConnectedAt)?.Id);
            if (saved.Count == 0) status.Text = mac ? MacClientIdleStatus()
                : "添加主机后点击“授权并连接”。已授权的主机可直接刷新应用。";
            if (!mac) _ = RefreshLinuxHostStatusAsync(quiet: true);
            if (StartupHostProbe is { } requestedHost)
            {
                var endpoint = HostEndpoint.Parse(requestedHost, EffectiveDefaultPort);
                var probe = await GameStreamHostProbe.ReadAsync(endpoint, lifetime.Token);
                status.Text = probe.Ok ? $"已验证 {probe.Host} 的配对和应用列表。"
                    : probe.Error is "not_paired" or "authentication_failed" ? "主机可达，请重新完成「授权并连接」。"
                    : $"暂未验证 {endpoint.MoonlightTarget} 的连接。";
                await LocalLog.WriteAsync($"Host probe {endpoint.MoonlightTarget}: {probe.Error ?? "paired"}");
            }
            var startupPassword = StartupConnectPassword;
            StartupConnectPassword = null;
            if (StartupConnectHost is { } connectTarget && !string.IsNullOrWhiteSpace(connectTarget))
            {
                var matched = saved.FirstOrDefault(h =>
                    string.Equals(h.Id.ToString(), connectTarget, StringComparison.OrdinalIgnoreCase) ||
                    string.Equals(h.Name, connectTarget, StringComparison.OrdinalIgnoreCase) ||
                    string.Equals(h.Address, connectTarget, StringComparison.OrdinalIgnoreCase));
                if (matched is not null)
                {
                    RenderHosts(matched.Id);
                    await LocalLog.WriteAsync($"Auto-connecting saved host {matched.Name} ({matched.Address})");
                    Avalonia.Threading.Dispatcher.UIThread.Post(async () =>
                    {
                        await Task.Delay(1500);
                        if (closed || hosts.SelectedIndex < 0 || SelectedHost().Id != matched.Id) return;
                        await Run(() => StartMacConnectionAsync("Desktop", startupPassword: startupPassword), "stream");
                    });
                }
            }
        });
        SetDisplayChoices(null);
        UpdateControls();
    }

    private static StackPanel Page(string title, string description) => new()
    {
        MaxWidth = 820, Margin = new Thickness(26, 24, 26, 20), Spacing = 16,
        Children = {
            new TextBlock { Text = title, Classes = { "page-title" } },
            new TextBlock { Text = description, IsVisible = !string.IsNullOrEmpty(description), Classes = { "hint" } }
        }
    };

    private Control Workspace(params (string Label, Control Page)[] pages)
    {
        bool mac = OperatingSystem.IsMacOS();
        if (mac) return MacClientWorkspace(pages);
        var viewport = new ScrollViewer { Content = pages[0].Page };
        var panel = new Grid { ColumnDefinitions = new ColumnDefinitions("172,*"), RowDefinitions = new RowDefinitions("*,Auto") };
        var nav = new StackPanel { Spacing = 7 };
        nav.Children.Add(new TextBlock { Text = "PiuLink", Classes = { "brand" } });
        var sidebar = new Border { Classes = { "sidebar" }, Child = nav };
        var footer = new Border
        {
            Classes = { "status" },
            Child = new StackPanel
            {
                Spacing = 6,
                Children =
                {
                    new ScrollViewer { MaxHeight = 72, Content = status },
                    CreateCommunityStrip(),
                },
            }
        };
        Grid.SetRowSpan(sidebar, 2);
        panel.Children.Add(sidebar);
        foreach (var (label, page) in pages)
        {
            var item = new RadioButton { Classes = { "route" }, Content = label, GroupName = "Workspace",
                IsChecked = ReferenceEquals(page, pages[0].Page) };
            linuxRoutes[label] = item;
            item.IsCheckedChanged += (_, _) =>
            {
                if (item.IsChecked != true) return;
                viewport.Content = page;
                viewport.Offset = default;
            };
            nav.Children.Add(item);
        }
        Grid.SetColumn(viewport, 1);
        panel.Children.Add(viewport);
        Grid.SetColumn(footer, 1);
        Grid.SetRow(footer, 1);
        panel.Children.Add(footer);
        return panel;
    }

    private static Border Card(string title, params Control[] children)
    {
        var stack = new StackPanel { Spacing = 12 };
        stack.Children.Add(new TextBlock { Text = title, FontSize = 18, FontWeight = FontWeight.SemiBold });
        foreach (var child in children) stack.Children.Add(child);
        return new Border { Classes = { "card" }, Child = stack };
    }

    private static ComboBox Options(params string[] items)
    {
        var box = new ComboBox { MinWidth = 100 };
        foreach (var item in items) box.Items.Add(item);
        box.SelectedIndex = 0;
        return box;
    }
    private static void SelectOption(ComboBox box, string value)
    {
        var item = box.Items.FirstOrDefault(item => OptionValue(item) == value);
        if (item == null) box.Items.Add(item = value);
        box.SelectedItem = item;
    }
    private static ComboBox LabeledOptions(params (string Value, string Label)[] choices)
    {
        var box = new ComboBox { MinWidth = 100 };
        foreach (var choice in choices) box.Items.Add(new SettingChoice(choice.Value, choice.Label));
        box.SelectedIndex = 0;
        return box;
    }

    private static string? OptionValue(object? item) => item is SettingChoice option ? option.Value : item as string;
    private static WrapPanel Flow(params Control[] children)
    {
        var panel = new WrapPanel();
        foreach (var child in children)
        {
            child.Margin = new Thickness(0, 0, 8, 6);
            panel.Children.Add(child);
        }
        return panel;
    }

    private Task<bool> ConfirmPeer(bool pairing, string? compare = null, HostProfile? connectionHost = null)
    {
        var host = connectionHost ?? SelectedHost();
        string peerAddress = host.Address;
        if (OperatingSystem.IsMacOS() &&
            host.ConnectionRoutes?.FirstOrDefault(route => route.Id == host.PreferredRouteId) is { } preferred)
            peerAddress = $"{preferred.Label} · {DescribeRoute(preferred.Address)}";
        var address = compare == null ? peerAddress : $"请与主机首页核对设备标识 {compare}，一致后再继续。";
        var warning = pairing
            ? "反诈骗提醒：授权连接会保存设备关系。请通过熟悉的联系方式核对电脑主人，只授权自己或认识的人的电脑。"
            : "反诈骗提醒：请核对目标电脑。有人以退款、贷款或办案为由要求远程操作时，请取消连接。";
        if (StartupConnectHost is not null && !pairing && compare is null)
            return Task.FromResult(true);
        return ConfirmAsync(this, pairing ? "核对授权设备" : "核对本次连接",
            $"{host.Name}\n{address}\n\n{warning}", pairing ? "确认授权" : "连接此电脑");
    }

    private static StackPanel Label(string text, Control control)
    {
        var label = new TextBlock { Text = text };
        Avalonia.Automation.AutomationProperties.SetLabeledBy(control, label);
        return new StackPanel { Spacing = 6, Children = { label, control } };
    }
    private Button Action(string text, Func<Task> action, string? stage = null, bool primary = false)
    {
        var button = new Button { Content = text, MinHeight = 40 };
        if (primary) button.Classes.Add("connect");
        button.Click += async (_, _) => await Run(action, stage);
        return button;
    }
    private void UpdateControls()
    {
        controls.IsEnabled = loaded && !busy;
        if (OperatingSystem.IsMacOS()) hosts.IsEnabled = managedHosts.IsEnabled = !busy;
        bool selected = hosts.SelectedIndex >= 0;
        pair.IsEnabled = refreshApps.IsEnabled = remove.IsEnabled = refreshDisplays.IsEnabled = selected;
        saveSettings.IsEnabled = selected && loaded && !busy;
        disconnectInvite.IsEnabled = selected && MacHostInvites(SelectedHost()).Any(IsP2pInvite);
        connect.IsEnabled = selected && apps.SelectedItem is string;
        if (editRemark != null) editRemark.IsEnabled = selected && loaded && !busy;
        if (sendToHost != null) sendToHost.IsEnabled = selected && loaded && !busy;
        if (sendFolderToHost != null) sendFolderToHost.IsEnabled = selected && loaded && !busy;
        SyncWakeControls();
        RefreshWebMatte();
    }
    private async Task Run(Func<Task> action, string? stage = null)
    {
        if (busy || closed) return;
        busy = true; UpdateControls();
        try { await action(); }
        catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
        catch (OperationCanceledException) when (!lifetime.IsCancellationRequested && !closed) { status.Text = "操作已取消或等待超时。"; }
        catch (Exception error) {
            if (stage != null) PiuLink.Diagnostics.DiagnosticUpload.ConnectionFailure(stage, error);
            await LocalLog.WriteAsync("Operation failed: " + error);
            if (!closed) {
                status.Text = "未完成：" + error.Message;
                if (OperatingSystem.IsMacOS() && IsNetworkRouteError(error)) {
                    status.Text = LocalNetworkGuidance;
                    var dialog = new Window { Title = "无法连接主机", Width = 440, SizeToContent = SizeToContent.Height,
                        CanResize = false, WindowStartupLocation = WindowStartupLocation.CenterOwner };
                    var settings = new Button { Content = "打开本地网络设置", IsDefault = true };
                    var close = new Button { Content = "关闭", IsCancel = true };
                    settings.Click += async (_, _) => {
                        await Launcher.LaunchUriAsync(LocalNetworkSettings);
                        dialog.Close();
                    };
                    close.Click += (_, _) => dialog.Close();
                    dialog.Content = new StackPanel { Margin = new Thickness(22), Spacing = 14, Children = {
                        new TextBlock { Text = LocalNetworkGuidance, TextWrapping = TextWrapping.Wrap }, Flow(settings, close)
                    }};
                    await dialog.ShowDialog(this);
                } else if (error is PublicConnectionException) {
                    var dialog = new Window { Title = "跨网连接失败", Width = 440, SizeToContent = SizeToContent.Height,
                        CanResize = false, WindowStartupLocation = WindowStartupLocation.CenterOwner };
                    var close = new Button { Content = "关闭", IsDefault = true, IsCancel = true };
                    close.Click += (_, _) => dialog.Close();
                    dialog.Content = new StackPanel { Margin = new Thickness(22), Spacing = 14, Children = {
                        new TextBlock { Text = error.Message, TextWrapping = TextWrapping.Wrap }, close
                    }};
                    await dialog.ShowDialog(this);
                }
            }
        }
        finally { busy = false; if (!closed) UpdateControls(); }
    }
    private static bool IsNetworkRouteError(Exception error) => error is SocketException socket
        ? socket.SocketErrorCode is SocketError.HostUnreachable or SocketError.NetworkUnreachable or SocketError.AccessDenied
        : error.InnerException is { } inner && IsNetworkRouteError(inner);
    private HostProfile SelectedHost() => hosts.SelectedIndex >= 0 && hosts.SelectedIndex < saved.Count
        ? saved[hosts.SelectedIndex] : throw new InvalidOperationException("请先选择主机。");
    private MoonlightQtCommandService Engine()
    {
        var path = engine.Text?.Trim();
        if (string.IsNullOrEmpty(path) || !Path.IsPathFullyQualified(path) || !File.Exists(path))
            throw new IOException($"找不到{EngineName}。请在「{(OperatingSystem.IsMacOS() ? "画面与输入" : "串流设置")}」中填写可执行文件的完整路径。");
        return new(path);
    }
    private void RenderHosts(Guid? selected = null)
    {
        var names = new ObservableCollection<string>(saved.Select(HostChoiceLabel));
        hosts.ItemsSource = managedHosts.ItemsSource = names;
        hosts.SelectedIndex = selected.HasValue ? saved.FindIndex(h => h.Id == selected) : saved.Count > 0 ? 0 : -1;
        managedHosts.SelectedIndex = hosts.SelectedIndex;
        UpdateControls();
    }

    private static string HostChoiceLabel(HostProfile host) => $"{host.DisplayName} · {host.Address}";

    private async Task DiscoverHosts()
    {
        status.Text = "正在查找局域网中的电脑…";
        var found = await FindDiscoveredHostsAsync();
        int added = await SaveDiscoveredHostsAsync(found);
        status.Text = found.Count == 0 ? "附近没有找到可连接的电脑。" :
            added == 0 ? "发现的电脑已在列表中。" : $"已发现并添加 {added} 台电脑。";
    }

    private string CustomPortPath => Path.Combine(Path.GetDirectoryName(repository.FilePath)!, "custom-port.txt");

    private int? ConfiguredCustomPort()
    {
        try
        {
            if (!File.Exists(CustomPortPath)) return null;
            var raw = File.ReadAllText(CustomPortPath).Trim();
            if (int.TryParse(raw, out var port) &&
                port is >= LanHostDiscoveryService.MinCustomPort and <= LanHostDiscoveryService.MaxCustomPort)
                return port;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException) { }
        return null;
    }

    private int EffectiveDefaultPort => ConfiguredCustomPort() ?? HostEndpoint.DefaultSunshineHttpPort;

    private void SaveConfiguredCustomPort(int? port)
    {
        var path = CustomPortPath;
        if (port is not { } valid)
        {
            try { if (File.Exists(path)) File.Delete(path); }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException) { }
            RefreshWebMatte();
            return;
        }
        if (valid is < LanHostDiscoveryService.MinCustomPort or > LanHostDiscoveryService.MaxCustomPort)
            throw new ArgumentException($"端口必须在 {LanHostDiscoveryService.MinCustomPort} 到 {LanHostDiscoveryService.MaxCustomPort} 之间。");
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllText(path, valid.ToString(System.Globalization.CultureInfo.InvariantCulture));
        RefreshWebMatte();
    }

    private async Task<IReadOnlyList<DiscoveredHost>> FindDiscoveredHostsAsync()
    {
        var customPort = ConfiguredCustomPort();
        var known = new HashSet<string>(saved.Select(host => host.Address), StringComparer.OrdinalIgnoreCase);
        var discovery = new LanHostDiscoveryService();
        var subnet = discovery.DiscoverAsync(lifetime.Token, customPort);
        IReadOnlyList<DiscoveredHost> found;
        if (OperatingSystem.IsMacOS())
        {
            async Task<IReadOnlyList<DiscoveredHost>> DiscoverBonjourAsync()
            {
                try
                {
                    var endpoints = await MacLanDiscovery.DiscoverAsync(lifetime.Token);
                    return await discovery.ProbeEndpointsAsync(endpoints, lifetime.Token, customPort);
                }
                catch (IOException error)
                {
                    await LocalLog.WriteAsync(error.Message);
                    return [];
                }
            }
            var sources = await Task.WhenAll(DiscoverBonjourAsync(), subnet);
            found = MergeDiscoveredHosts(sources.SelectMany(source => source), known);
        }
        else
        {
            found = await subnet;
        }
        return found;
    }

    internal async Task<int> SaveDiscoveredHostsAsync(IReadOnlyList<DiscoveredHost> found)
    {
        var known = new HashSet<string>(saved.Select(host => host.Address), StringComparer.OrdinalIgnoreCase);
        var knownIds = saved.Select(host => host.PairedHostId).OfType<Guid>().ToHashSet();
        var additions = new List<HostProfile>();
        foreach (var host in found)
        {
            if (!known.Add(host.Address)) continue;
            if (host.HostId is { } observed && !knownIds.Add(observed)) continue;
            additions.Add(new HostProfile(Guid.NewGuid(), host.Name, host.Address, DateTimeOffset.UtcNow));
        }
        if (additions.Count == 0) return 0;

        var next = saved.Concat(additions).ToList();
        await repository.SaveAsync(next, lifetime.Token);
        saved = next;
        if (OperatingSystem.IsMacOS() && hosts.SelectedIndex >= 0 && hosts.ItemsSource is ObservableCollection<string> choices)
        {
            foreach (var addition in additions)
                choices.Add(HostChoiceLabel(addition));
            refreshMatteHome?.Invoke();
            UpdateControls();
        }
        else RenderHosts(additions[0].Id);
        return additions.Count;
    }

    internal static DiscoveredHost[] MergeDiscoveredHosts(IEnumerable<DiscoveredHost> hosts, IReadOnlySet<string> known) =>
        hosts.OrderByDescending(host => known.Contains(host.Address))
            .ThenBy(host => host.Address.StartsWith('['))
            .DistinctBy(host => host.HostId is { } id
                ? $"id:{id:D}"
                : !string.IsNullOrWhiteSpace(host.Name)
                    ? $"name:{host.Name.Trim()}"
                    : $"address:{host.Address}",
                StringComparer.OrdinalIgnoreCase)
            .OrderBy(host => host.Name).ToArray();

    private Task AddHost(bool useP2p) => AddHost(address.Text, name.Text, useP2p, lifetime.Token);

    private async Task AddHost(string? enteredAddress, string? enteredName, bool useP2p, CancellationToken token)
    {
        var input = enteredAddress?.Trim() ?? "";
        if (PresentationInvite.Parse(input) is { } presentation)
        {
            bool opened;
            try { opened = await Launcher.LaunchUriAsync(presentation); }
            catch (Exception error) when (error is System.ComponentModel.Win32Exception or InvalidOperationException)
            {
                opened = false;
            }
            if (!opened) throw new IOException("无法打开浏览器。");
            address.Clear();
            status.Text = "已在浏览器打开远程演示。";
            return;
        }
        var customPort = ConfiguredCustomPort();
        var defaultPort = customPort ?? HostEndpoint.DefaultSunshineHttpPort;
        var invite = PiuLink.Rendezvous.HostInvite.Parse(input);
        if (useP2p && invite == null) throw new ArgumentException("请粘贴 Host 的完整邀请链接。");
        var endpoint = await HostEndpoint.ResolveAsync(input, token: token, useP2p: useP2p, customPort: customPort);
        var title = enteredName?.Trim();
        if (string.IsNullOrEmpty(title)) title = IsTunnelEndpoint(endpoint.Host) && invite != null ? $"Host {invite.HostId.ToString("N")[..8]}" : endpoint.Host;
        var existing = saved.FirstOrDefault(h => invite != null && h.InviteLink == invite.Link)
            ?? saved.FirstOrDefault(h => HostEndpoint.Parse(h.Address, defaultPort).MoonlightTarget.Equals(endpoint.MoonlightTarget, StringComparison.OrdinalIgnoreCase) && (invite == null || h.InviteLink == null));
        if (existing != null && invite == null)
            throw new ArgumentException("该地址已经添加，请从列表选择主机。");
        var host = existing == null ? new HostProfile(Guid.NewGuid(), title, endpoint.MoonlightTarget, DateTimeOffset.UtcNow, InviteLink: invite?.Link)
            : existing with { Address = endpoint.MoonlightTarget, InviteLink = invite?.Link };
        var next = (existing == null ? saved.Append(host) : saved.Select(h => h.Id == host.Id ? host : h)).ToList();
        await repository.SaveAsync(next, token);
        saved = next; RenderHosts(host.Id); name.Text = ""; address.Text = "";
        status.Text = "主机已保存。首次使用请配对。";
    }
    private async Task RemoveHost()
    {
        var host = SelectedHost();
        if (!await ConfirmAsync(this, "移除电脑", $"移除「{host.Name}」在这台设备上的已保存记录？", "移除记录")) return;
        foreach (var invitation in MacHostInvites(host)) await HostEndpoint.DisconnectInviteAsync(invitation);
        PiuLink.Client.Core.Storage.UnlockCredentialStore.Remove(host.Id);
        var next = saved.Where(h => h.Id != host.Id).ToList();
        await repository.SaveAsync(next, lifetime.Token);
        saved = next; RenderHosts(); status.Text = "已移除本机的主机记录。";
    }

    private static async Task<bool> ConfirmAsync(Window owner, string title, string message, string action)
    {
        var dialog = new Window { Title = title, Width = 440, SizeToContent = SizeToContent.Height,
            CanResize = false, WindowStartupLocation = WindowStartupLocation.CenterOwner };
        var cancel = new Button { Content = "取消", IsCancel = true, IsDefault = true };
        var proceed = new Button { Content = action, Classes = { "connect" } };
        cancel.Click += (_, _) => dialog.Close(false);
        proceed.Click += (_, _) => dialog.Close(true);
        dialog.Opened += (_, _) => cancel.Focus();
        dialog.Content = new Border { Classes = { "dialog" }, Child = new StackPanel
        {
            Spacing = 16, Children =
            {
                new TextBlock { Text = title, Classes = { "dialog-title" } },
                new TextBlock { Text = message, Classes = { "hint" } },
                Flow(cancel, proceed),
            }
        }};
        if (OperatingSystem.IsMacOS() && owner is MainWindow mac)
            return mac.CanShowWebMattePrompt
                ? await mac.AskWebConfirmationAsync(title, message, action)
                : await mac.ShowMatteDialogAsync<bool>(dialog);
        return await dialog.ShowDialog<bool>(owner);
    }
    private async Task<(string? Password, bool Once)?> ChooseAccess(UnixAccessTarget target, string status, bool canRequestOwner, string? startupPassword)
    {
        if (startupPassword is { } autoPassword && status != "PasswordRejected")
        {
            if (autoPassword != "__ONCE__") return (autoPassword, false);
            if (canRequestOwner) return (null, true);
        }
        if (CanShowWebMattePrompt)
            return await AskWebAuthorizationAsync(target.Fingerprint[..16], status, canRequestOwner);
        var dialog = new Window
        {
            Title = "连接授权", SizeToContent = SizeToContent.Height, Width = 430, CanResize = false,
            WindowStartupLocation = WindowStartupLocation.CenterOwner
        };
        var password = new SecureEntryTextBox { PasswordChar = '●', MaxLength = 128, Watermark = "连接密码" };
        var submit = new Button { Content = "使用密码", IsEnabled = false, Classes = { "connect" } };
        var once = new Button { Content = "请求主机授权", IsVisible = canRequestOwner };
        var cancel = new Button { Content = "取消", IsCancel = true };
        password.TextChanged += (_, _) => submit.IsEnabled = !string.IsNullOrEmpty(password.Text);
        submit.Click += (_, _) => dialog.Close(1);
        once.Click += (_, _) => dialog.Close(2);
        cancel.Click += (_, _) => dialog.Close(0);
        var prompt = !canRequestOwner
            ? status == "PasswordRejected" ? "密码不正确，请重试。" : "请输入 Host 的连接密码。"
            : status switch
        {
            "PasswordRejected" => "密码不正确，可重试或请求主机授权。",
            "ApprovalTimedOut" => "等待主机确认已超时。可输入连接密码继续，也可以再次请求主机授权。",
            "ApprovalInterrupted" => "未收到主机的授权回复。可输入连接密码继续，也可以再次请求主机授权。",
            _ => "输入连接密码，或点击「请求主机授权」，让电脑主人在 Host 上确认本次连接。"
        };
        dialog.Content = new Border { Classes = { "dialog" }, Child = new StackPanel { Spacing = 14, Children =
        {
            new TextBlock { Text = $"{SelectedHost().Name} · {target.Fingerprint[..16]}", Classes = { "dialog-title" } },
            new TextBlock { Text = prompt,
                Classes = { "hint" } }, Label("连接密码", password), Flow(cancel, once, submit)
        }}};
        dialog.Opened += (_, _) => password.Focus();
        try
        {
            int choice = OperatingSystem.IsMacOS()
                ? await ShowMatteDialogAsync<int>(dialog) : await dialog.ShowDialog<int>(this);
            return choice == 0 ? null : (choice == 1 ? password.Text : null, choice == 2);
        }
        finally { password.Text = ""; }
    }

    private async Task<string?> RequestPermit(HostEndpoint endpoint, CancellationToken? operationToken = null, HostProfile? connectionHost = null, string? startupPassword = null)
    {
        var token = operationToken ?? lifetime.Token;
        var host = connectionHost ?? SelectedHost();
        var authorizationHost = host with { InviteLink = ActiveInviteLink(host) };
        var prior = pendingPermit;
        pendingPermit = null;
        if (prior is { } p && p.HostId == host.Id && p.Endpoint == endpoint && p.Invite == authorizationHost.InviteLink &&
            Environment.TickCount64 - p.Issued < 25_000)
            return p.Permit;
        string signerPath = Path.Combine(DesktopPlatform.MacHelpers, "PiuLinkDeviceSigner");
        var signer = OperatingSystem.IsMacOS() && File.Exists(signerPath) ? new MoonlightQtCommandService(signerPath) : null;
        var target = await UnixAccessTarget.FindAsync(endpoint, authorizationHost, Engine(), token, signer);
        if (target == null) return null;
        if (target.CompareOnHost && !await ConfirmPeer(false, target.Fingerprint[..16], host))
            throw new OperationCanceledException();
        bool canRequestOwner = authorizationHost.InviteLink == null || !IsTunnelEndpoint(endpoint.Host);
        status.Text = "正在验证连接身份…";
        if (OperatingSystem.IsMacOS()) await LocalLog.WriteAsync($"Starting device authorization for {endpoint.MoonlightTarget}");
        var result = await target.AuthorizeAsync(null, false, allowLocalApproval: !OperatingSystem.IsMacOS(), token);
        bool initialRecovery = (OperatingSystem.IsMacOS() && result.Status == "Declined") || result.Status == "ProofRejected";
        while (initialRecovery || result.CanEnterPassword)
        {
            initialRecovery = false;
            var decision = await ChooseAccess(target, result.Status, canRequestOwner, startupPassword);
            startupPassword = null;
            if (decision == null) throw new OperationCanceledException();
            token.ThrowIfCancellationRequested();
            status.Text = decision.Value.Once
                ? "正在等待被控电脑确认。请在 PiuLink Host 中处理「远程连接请求」。"
                : "正在核验连接密码…";
            if (OperatingSystem.IsMacOS() && decision.Value.Once)
                await LocalLog.WriteAsync($"Requesting one-time owner approval from {endpoint.MoonlightTarget}");
            result = await target.AuthorizeAsync(decision.Value.Password, decision.Value.Once, token);
            if (OperatingSystem.IsMacOS() && decision.Value.Once)
                await LocalLog.WriteAsync($"One-time owner approval result for {endpoint.MoonlightTarget}: {result.Status}");
        }
        if (result.Status != "Authorized" || result.LaunchPermit == null)
            throw new IOException(result.Status switch
            {
                "Declined" => "主机没有允许本次连接。",
                "ProofRejected" => "主机拒绝了这台设备的身份验证。请在主机的已授权设备列表中核对这台设备。",
                "InviteRequired" => "主机要求有效邀请。请从主机复制新的连接邀请。",
                "Unavailable" => "主机暂时无法登记此设备，请稍后重试。",
                _ => "主机未授权此设备。"
            });
        if (OperatingSystem.IsMacOS()) await LocalLog.WriteAsync($"Device authorization completed for {endpoint.MoonlightTarget}");
        if (host.AccessHostKey != target.Fingerprint)
        {
            var next = saved.Select(h => h.Id == host.Id ? h with { AccessHostKey = target.Fingerprint } : h).ToList();
            await repository.SaveAsync(next, token);
            saved = next;
        }
        var method = result.Method switch { "trusted" => "信任设备免密", "once" => "主机仅允许本次", _ => "密码已验证" };
        accessNotice.Text = $"{host.Name} · {target.Fingerprint[..16]} · {method}。请勿向陌生人共享验证码。";
        accessNotice.IsVisible = true;
        return result.LaunchPermit;
    }

    private async Task AuthorizeHostAsync()
    {
        var host = SelectedHost();
        var token = lifetime.Token;
        if (!await ConfirmPeer(true, connectionHost: host)) return;
        token.ThrowIfCancellationRequested();
        var endpoint = await ResolveHostAsync(host, token, allowBonjourRecovery: false);
        var permit = await RequestPermit(endpoint, token, host)
            ?? throw new InvalidOperationException("目标主机未启用设备授权（TCP 48011），请升级对方 PiuLink 后重试。");
        pendingPermit = (host.Id, endpoint, ActiveInviteLink(host), permit, Environment.TickCount64);
        if (OperatingSystem.IsMacOS()) await RefreshApps(endpoint, justAuthorized: true, operationToken: token);
        else await RefreshApps();
    }
    private async Task RefreshApps() => await RefreshApps(await ResolveSelectedAsync());

    private async Task RefreshApps(HostEndpoint endpoint, bool justAuthorized = false, CancellationToken? operationToken = null)
    {
        var token = operationToken ?? lifetime.Token;
        var selected = apps.SelectedItem as string;
        var host = SelectedHost();
        status.Text = "正在获取应用…";
        bool mac = OperatingSystem.IsMacOS();
        var enrollment = UnixDeviceAccessEnrollment.NotRequired;
        if (mac && !justAuthorized)
        {
            try { enrollment = await UnixAccessTarget.ReadEnrollmentAsync(endpoint, token); }
            catch (Exception error) when ((error is HttpRequestException or TimeoutException) && !IsNetworkRouteError(error))
            {
                // Older hosts can still be reached by the receiver's own discovery.
            }
        }
        async Task<IReadOnlyList<string>> ReadPairedApps()
        {
            using var paired = await GameStreamSessionControl.ConnectAsync(endpoint, token);
            return await paired.ListAppsAsync(token);
        }
        IReadOnlyList<string>? names = null;
        bool existingPairRejected = false;
        if (mac && (justAuthorized || enrollment == UnixDeviceAccessEnrollment.Enrolled))
        {
            try { names = await ReadPairedApps(); }
            catch (Exception error) when (IsPairingRejected(error))
            {
                if (justAuthorized)
                {
                    await SetAppAuthorizationRequiredAsync(host.Id, true);
                    throw;
                }
                existingPairRejected = true;
                await LocalLog.WriteAsync($"Host rejected the paired app list for {endpoint.MoonlightTarget}.");
            }
        }
        if (enrollment == UnixDeviceAccessEnrollment.Required || existingPairRejected)
        {
            await SetAppAuthorizationRequiredAsync(host.Id, true);
            string message = existingPairRejected
                ? $"「{host.Name}」未接受这台 Mac 的现有配对。重新授权后可读取应用列表。"
                : $"请先获得「{host.Name}」的授权，再读取它的应用列表。";
            if (!await ConfirmAsync(this, "需要主机授权", message, "授权并连接"))
            {
                status.Text = "可点击「授权并连接」后重试。";
                return;
            }
            var permit = await RequestPermit(endpoint, token, host) ?? throw new IOException("目标主机未启用设备授权（TCP 48011），请升级对方 PiuLink 后重试。");
            pendingPermit = (host.Id, endpoint, ActiveInviteLink(host), permit, Environment.TickCount64);
            status.Text = "已获得主机授权，正在读取应用…";
            names = await ReadPairedApps();
        }
        if (names == null)
        {
            var result = await Engine().ListAppsAsync(endpoint, TimeSpan.FromSeconds(20), token);
            if (!result.IsSuccess) throw new InvalidOperationException("获取应用失败，请确认主机在线、已配对且网络可达。");
            names = MoonlightProcessService.ParseAppList(result.StandardOutput);
            if (mac && names.Count == 0)
            {
                // The bundled Qt list can finish before the host update includes its apps.
                names = await ReadPairedApps();
            }
        }
        await SetAppAuthorizationRequiredAsync(host.Id, false);
        apps.ItemsSource = names;
        apps.SelectedItem = names.FirstOrDefault(n => n == selected) ?? names.FirstOrDefault();
        if (webModal == "apps") webVerifiedAppHostId = host.Id;
        status.Text = names.Count > 0 ? "选择应用即可连接。" : "主机尚未发布应用，请在 Host 中检查应用设置。";
    }

    private async Task SetAppAuthorizationRequiredAsync(Guid hostId, bool required)
    {
        int index = saved.FindIndex(host => host.Id == hostId);
        if (index < 0 || saved[index].AppAuthorizationRequired == required) return;
        saved[index] = saved[index] with { AppAuthorizationRequired = required };
        if (required && hosts.SelectedIndex >= 0 && SelectedHost().Id == hostId)
        {
            accessNotice.IsVisible = false;
            apps.ItemsSource = null;
            apps.SelectedIndex = -1;
            UpdateControls();
        }
        try { await repository.SaveAsync(saved, lifetime.Token); }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            await LocalLog.WriteAsync("Could not save host app authorization state: " + error.Message);
        }
    }

    internal static bool IsPairingRejected(Exception error) => error is AuthenticationException or
        HttpRequestException { HttpRequestError: HttpRequestError.SecureConnectionError } or
        HttpRequestException { StatusCode: HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden };

    private async Task Stream(string? requestedApp = null, CancellationToken? startupToken = null,
        IProgress<InviteConnectionStage>? progress = null, Action? receiverStarted = null, HostProfile? connectionHost = null,
        Action<Func<Task>>? tunnelCreated = null, Action? receiverReady = null, string? startupPassword = null)
    {
        var host = connectionHost ?? SelectedHost();
        userRequestedStreamDisconnect = false;
        if (!await ConfirmPeer(false, connectionHost: host) || hosts.SelectedIndex < 0 || SelectedHost().Id != host.Id) return;
        var token = startupToken ?? lifetime.Token;
        token.ThrowIfCancellationRequested();
        var app = requestedApp ?? apps.SelectedItem as string ?? throw new InvalidOperationException("请先刷新并选择应用。");
        var profile = ReadStreamSettings(host);
        var displayId = hostDisplay.SelectedItem is DisplayChoice choice ? choice.Id : host.DisplayId;
        var endpoint = await ResolveHostAsync(host, token, progress, tunnelCreated, allowBonjourRecovery: connectionHost is null);
        if (hosts.SelectedIndex < 0 || SelectedHost().Id != host.Id) throw new OperationCanceledException();
        if (string.IsNullOrWhiteSpace(app) || app.StartsWith("-", StringComparison.Ordinal))
            throw new ArgumentException("请选择有效的应用。");
        var receiver = Engine();
        bool mac = OperatingSystem.IsMacOS();
        using var companion = new HostCompanionClient();
        string? permit = await RequestPermit(endpoint, token, host, startupPassword);
        if (hosts.SelectedIndex < 0 || SelectedHost().Id != host.Id) throw new OperationCanceledException();
        bool wantsClipboard = mac && profile.MacClipboardOptIn;
        bool canUseClipboard = wantsClipboard && MacStreamClipboard.IsAvailable;
        bool bundledMac = mac && string.Equals(receiver.ExecutablePath, DesktopPlatform.BundledMacEngine, StringComparison.Ordinal);
        bool bundledLinux = OperatingSystem.IsLinux() && string.Equals(receiver.ExecutablePath, DesktopPlatform.BundledLinuxEngine, StringComparison.Ordinal);
        bool canPrepareLinuxMic = bundledLinux && HostCompanionClient.LinuxMicrophoneCaptureAvailable;
        using var control = mac && (permit != null || displayId != null)
            ? await GameStreamSessionControl.ConnectAsync(endpoint, token)
            : canUseClipboard || bundledMac || canPrepareLinuxMic ? await MacStreamClipboard.TryConnectAsync(endpoint, token) : null;
        HostDisplay? display = null;
        if (displayId != null)
        {
            var currentDisplays = control is null ? await companion.GetInventoryAsync(endpoint, token)
                : await companion.GetInventoryAsync(control, token);
            display = HostCompanionClient.ResolveStreamDisplay(currentDisplays, displayId, profile);
        }
        canUseClipboard = canUseClipboard && control is not null &&
            await MacStreamClipboard.CheckHostSupportAsync(companion, control, token);
        bool prepared = permit != null || display != null;
        Guid? scopedRequest = null;
        bool receiverMayBeRunning = false;
        try
        {
            string lease = "";
            if (prepared)
            {
                if (control is null)
                {
                    scopedRequest = Guid.NewGuid();
                    lease = await companion.PrepareAsync(endpoint, display, profile, token, permit, scopedRequest);
                }
                else lease = await companion.PrepareAsync(control, display, profile, token, permit, registerForEngine: false);
            }
            else if ((canUseClipboard || bundledMac || canPrepareLinuxMic) && control is not null)
            {
                lease = await MacStreamClipboard.TryPrepareStreamSessionAsync(companion, control, profile, token) ?? "";
                canUseClipboard &= lease.Length != 0;
            }
            bool reportLiveMode = bundledMac && !string.IsNullOrEmpty(lease);
            bool preferSharedRust = mac && profile.MacSharedRustReceiver != false &&
                string.Equals(receiver.ExecutablePath, DesktopPlatform.BundledMacEngine, StringComparison.Ordinal);
            Process launched;
            {
                token.ThrowIfCancellationRequested();
                if (mac) await GameStreamSessionControl.TriggerSavedMacUnlockAsync(endpoint, host.Id, token);
                launched = receiver.LaunchExternalStream(endpoint, app, profile, lease,
                    reportLiveStreamMode: bundledMac, preferSharedRustClient: preferSharedRust);
            }
            using var process = launched;
            activeClientStreamProcess = process;
            var firstFrame = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
            using var liveMode = reportLiveMode && control is not null
                ? new LiveModeSession(this, host.Id, companion, control, lease!, profile.HostMicrophone, process.Id, process.StandardOutput, firstFrame) : null;
            if (bundledMac && liveMode == null)
                _ = LiveModeSession.ObserveOutputAsync(process.StandardOutput, firstFrame, null, lifetime.Token);
            receiverMayBeRunning = true;
            receiverStarted?.Invoke();
            RefreshWebMatte();
            status.Text = $"正在启动 {EngineName}…";
            var exit = process.WaitForExitAsync(lifetime.Token);
            if (bundledMac)
            {
                status.Text = "正在等待远端首帧画面…";
                await Task.WhenAny(exit, firstFrame.Task);
                lifetime.Token.ThrowIfCancellationRequested();
            }
            if (bundledMac ? !firstFrame.Task.IsCompletedSuccessfully || !firstFrame.Task.Result : await Task.WhenAny(exit, Task.Delay(750, lifetime.Token)) == exit && process.HasExited)
            {
                receiverMayBeRunning = !process.HasExited;
                throw new IOException($"{EngineName} 未确认收到远端画面。请检查引擎路径、配对和串流参数。");
            }
            // A canceled wait can leave the receiver running after the window closes.
            if (!mac || bundledMac) receiverReady?.Invoke();
            status.Text = wantsClipboard && !canUseClipboard
                ? $"{EngineName} 正在运行。此连接的文字剪贴板同步不可用。" : $"{EngineName} 正在运行。";
            var connectedAt = DateTimeOffset.UtcNow;
            var usedRoute = ActiveRoute(host);
            var routeAddress = ActiveInviteLink(host) != null && IsTunnelEndpoint(endpoint.Host)
                ? "P2P 直连" : endpoint.MoonlightTarget;
            HostProfile UpdateConnectedHost(HostProfile item) => item.Id != host.Id ? item : item with
            {
                StreamSettings = profile, DisplayId = displayId, RecentApplications = [app],
                LastConnectedAt = connectedAt,
                Address = usedRoute is null && connectionHost is null ? endpoint.MoonlightTarget : item.Address,
                ConnectionHistory = mac ? new[] { new HostConnectionHistory(connectedAt, routeAddress, usedRoute?.Id) }
                    .Concat(item.ConnectionHistory ?? []).Take(16).ToArray() : item.ConnectionHistory
            };
            try
            {
                if (!mac || bundledMac)
                {
                    await repository.MutateAsync(existing => existing.Select(UpdateConnectedHost).ToArray(), lifetime.Token);
                    saved = saved.Select(UpdateConnectedHost).ToList();
                }
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            {
                status.Text = $"{EngineName} 正在运行。本次串流设置未能保存。";
                await LocalLog.WriteAsync("Could not save stream preferences: " + error.Message);
            }
            await using var linuxMic = OperatingSystem.IsLinux() ? new LinuxMicrophoneSession(this, companion, control, lease, bundledLinux, profile.HostMicrophone) : null;
            liveMode?.EnableSaving();
            if (canUseClipboard && control is not null && !string.IsNullOrEmpty(lease))
                await WaitForStreamWithClipboardAsync(exit, companion.OpenClipboard(control, lease));
            else await exit;
            receiverMayBeRunning = false;
            bool normalExit = process.ExitCode == 0 || userRequestedStreamDisconnect;
            if (!normalExit) PiuLink.Diagnostics.DiagnosticUpload.ConnectionFailure("ended", value: process.ExitCode);
            status.Text = normalExit ? "串流已结束。" : "串流未正常结束，请检查主机和网络后重试。";
        }
        finally
        {
            activeClientStreamProcess = null;
            RefreshWebMatte();
            // Closing the managed window can leave the receiver running. Its live lease must stay with it.
            if (!receiverMayBeRunning && (control != null || scopedRequest != null))
            {
                try
                {
                    if (control != null) await companion.AbortAsync(control);
                    else await companion.AbortAsync(endpoint, scopedRequest!.Value.ToString());
                }
                catch (Exception error) when (error is IOException or HttpRequestException or OperationCanceledException)
                {
                    await LocalLog.WriteAsync("Could not release prepared display: " + error.Message);
                }
            }
        }
    }

    private async Task WaitForStreamWithClipboardAsync(Task exit, HostCompanionClient.ClipboardChannel clipboard)
    {
        using (clipboard)
        using (var session = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token))
        {
            if (exit.IsCompleted)
            {
                await exit;
                return;
            }

            async Task SynchronizeAsync()
            {
                try { await MacStreamClipboard.RunAsync(clipboard, session.Token); }
                catch (OperationCanceledException) when (session.IsCancellationRequested) { }
                catch (Exception error) when (MacStreamClipboard.IsUnavailable(error))
                {
                    if (!closed && !exit.IsCompleted) status.Text = $"{EngineName} 正在运行。文字剪贴板同步已停止。";
                    await LocalLog.WriteAsync($"Stream clipboard unavailable: {error.GetType().Name}");
                }
            }

            var sync = SynchronizeAsync();
            try { await exit; }
            finally
            {
                session.Cancel();
                await sync;
            }
        }
    }

    private async Task RefreshDisplays()
    {
        var endpoint = await ResolveSelectedAsync();
        status.Text = "正在读取主机屏幕…";
        using var companion = new HostCompanionClient();
        var selected = (hostDisplay.SelectedItem as DisplayChoice)?.Id;
        displayInventory = await companion.GetInventoryAsync(endpoint, lifetime.Token);
        SetDisplayChoices(selected);
        status.Text = $"已读取 {displayInventory.Displays.Length} 块屏幕。";
    }

    private void SetDisplayChoices(string? selected)
    {
        var choices = new List<DisplayChoice> { new(null, "主机自动选择") };
        if (displayInventory != null)
            choices.AddRange(displayInventory.Displays.Select(display => new DisplayChoice(display.DeviceId, display.Label)));
        if (!string.IsNullOrEmpty(selected) && !choices.Any(choice => string.Equals(choice.Id, selected, StringComparison.OrdinalIgnoreCase)))
            choices.Add(new DisplayChoice(selected, displayInventory == null ? "上次保存的屏幕" : "上次保存的屏幕已断开"));
        hostDisplay.ItemsSource = choices;
        hostDisplay.SelectedItem = choices.FirstOrDefault(choice => string.Equals(choice.Id, selected, StringComparison.OrdinalIgnoreCase)) ?? choices[0];
        hostDisplay.IsEnabled = displayInventory != null;
        displayHint.Text = displayInventory == null ? "配对后读取主机屏幕，再选择具体屏幕。" : "将使用所选屏幕建立下次连接。";
    }

    private void ApplyStreamSettings(StreamProfile? savedProfile)
    {
        var profile = savedProfile ?? StreamProfile.Default with { Resolution = "1920x1080", DisplayMode = "windowed" };
        SelectOption(resolution, profile.Resolution);
        SelectOption(fps, profile.FramesPerSecond.ToString());
        SelectOption(bitrate, profile.BitrateKbps.ToString());
        SelectOption(bitrateMode, profile.AutoBitrate ? profile.AutoBitratePreference : "fixed");
        SelectOption(displayMode, profile.DisplayMode);
        SelectOption(codec, profile.VideoCodec);
        SelectOption(hostGamepad, profile.HostGamepad);
        SelectOption(hostMicrophone, profile.HostMicrophone);
        SelectOption(audioMode, profile.AudioConfiguration);
        hdr.IsChecked = profile.EnableHdr;
        yuv444.IsChecked = profile.EnableYuv444;
        vsync.IsChecked = profile.EnableVsync;
        framePacing.IsChecked = profile.FramePacing;
        desktopMouse.IsChecked = profile.DesktopMouseMode;
        audioOnHost.IsChecked = profile.PlayAudioOnHost;
        muteOnBlur.IsChecked = profile.MuteOnFocusLoss;
        multipleGamepads.IsChecked = profile.MultiController;
        macClipboard.IsChecked = profile.MacClipboardOptIn;
        sharedRustReceiver.IsChecked = profile.MacSharedRustReceiver != false;
    }

    private StreamProfile ReadStreamSettings(HostProfile host)
    {
        var previous = host.StreamSettings ?? StreamProfile.Default;
        bool desktopParity = OperatingSystem.IsMacOS() || OperatingSystem.IsLinux();
        string? rate = desktopParity ? OptionValue(bitrateMode.SelectedItem) : null;
        var profile = previous with
        {
            Resolution = (string)resolution.SelectedItem!,
            FramesPerSecond = int.Parse((string)fps.SelectedItem!),
            BitrateKbps = int.Parse((string)bitrate.SelectedItem!),
            AutoBitrate = rate is null ? previous.AutoBitrate : rate != "fixed",
            AutoBitratePreference = rate is null or "fixed" ? previous.AutoBitratePreference : rate,
            DisplayMode = OptionValue(displayMode.SelectedItem)!,
            VideoCodec = OptionValue(codec.SelectedItem)!,
            HostGamepad = OptionValue(hostGamepad.SelectedItem) ?? "default",
            HostMicrophone = OptionValue(hostMicrophone.SelectedItem) ?? "auto",
            AudioConfiguration = OptionValue(audioMode.SelectedItem)!,
            EnableHdr = hdr.IsChecked == true,
            EnableYuv444 = desktopParity ? yuv444.IsChecked == true : host.StreamSettings?.EnableYuv444 ?? false,
            EnableVsync = vsync.IsChecked == true,
            FramePacing = framePacing.IsChecked == true,
            DesktopMouseMode = desktopMouse.IsChecked == true,
            PlayAudioOnHost = audioOnHost.IsChecked == true,
            MuteOnFocusLoss = muteOnBlur.IsChecked == true,
            MultiController = multipleGamepads.IsChecked == true,
            MacClipboardOptIn = OperatingSystem.IsMacOS() ? macClipboard.IsChecked == true : host.StreamSettings?.MacClipboardOptIn ?? false,
            MacSharedRustReceiver = desktopParity ? sharedRustReceiver.IsChecked == true : host.StreamSettings?.MacSharedRustReceiver
        };
        profile.Validate();
        return profile;
    }

    private async Task SaveStreamSettings()
    {
        var host = SelectedHost();
        var profile = ReadStreamSettings(host);
        var displayId = hostDisplay.SelectedItem is DisplayChoice choice ? choice.Id : host.DisplayId;
        var next = saved.Select(item => item.Id == host.Id ? item with { StreamSettings = profile, DisplayId = displayId } : item).ToList();
        await repository.SaveAsync(next, lifetime.Token);
        saved = next;
        status.Text = $"已保存「{host.Name}」的串流设置，下次连接生效。";
    }

    private Task<HostEndpoint> ResolveSelectedAsync() => ResolveHostAsync(SelectedHost(), lifetime.Token);

    private static HostConnectionRoute? ActiveRoute(HostProfile host) =>
        OperatingSystem.IsMacOS() ? host.ConnectionRoutes?.FirstOrDefault(route => route.Id == host.PreferredRouteId) : null;

    private static string? ActiveInviteLink(HostProfile host) => ActiveRoute(host) is { } route
        ? PiuLink.Rendezvous.HostInvite.Parse(route.Address)?.Link : host.InviteLink;

    private async Task<HostEndpoint> ResolveHostAsync(HostProfile host, CancellationToken token,
        IProgress<InviteConnectionStage>? progress = null, Action<Func<Task>>? tunnelCreated = null,
        bool allowBonjourRecovery = true)
    {
        var customPort = ConfiguredCustomPort();
        var defaultPort = customPort ?? HostEndpoint.DefaultSunshineHttpPort;
        if (ActiveRoute(host) is { } preferred)
            return await HostEndpoint.ResolveAsync(preferred.Address, cached: null, token: token, useP2p: preferred.UseP2p, progress: progress,
                tunnelCreated: tunnelCreated, customPort: customPort);
        var endpoint = await HostEndpoint.ResolveAsync(host.InviteLink ?? host.Address, host.Address, token,
            useP2p: host.InviteLink != null && IsTunnelEndpoint(HostEndpoint.Parse(host.Address, defaultPort).Host), progress: progress,
            tunnelCreated: tunnelCreated, customPort: customPort);
        if (!allowBonjourRecovery || !OperatingSystem.IsMacOS() || host.InviteLink != null || host.PreferredRouteId != null)
            return endpoint;

        var route = await MacPairedRouteRecovery.ResolveAsync(host, endpoint, token);
        if (route.HostId is { } id && (route.Endpoint != endpoint || host.PairedHostId != id))
            await SaveVerifiedMacRouteAsync(host, route.Endpoint, id, token);
        return route.Endpoint;
    }

    private async Task SaveVerifiedMacRouteAsync(HostProfile original, HostEndpoint endpoint, Guid hostId, CancellationToken token)
    {
        string address = endpoint.MoonlightTarget;
        await MacPairedRouteRecovery.SaveVerifiedRouteAsync(repository, original, endpoint, hostId, token);
        int index = saved.FindIndex(host => host.Id == original.Id);
        if (index >= 0) saved[index] = saved[index] with { Address = address, PairedHostId = hostId };
        if (address != original.Address)
        {
            pendingPermit = null;
            if (!closed)
            {
                refreshMatteHome?.Invoke();
                status.Text = "已找到此电脑的新端口，正在继续连接…";
            }
        }
    }

    private static IEnumerable<string> MacHostInvites(HostProfile host) => (host.ConnectionRoutes ?? [])
        .Select(route => route.Address).Append(host.InviteLink).OfType<string>().Distinct(StringComparer.Ordinal);

    private static bool IsP2pInvite(string link) => PiuLink.Rendezvous.HostInvite.Parse(link) is { IsDirectOnly: false };

    private async Task DisconnectMacHostTunnelsAsync(HostProfile host)
    {
        foreach (var invite in MacHostInvites(host)) await HostEndpoint.DisconnectInviteAsync(invite);
        pendingPermit = null;
        status.Text = "已断开 P2P 连接。";
    }

    private static bool IsTunnelEndpoint(string address) =>
        System.Net.IPAddress.TryParse(address, out var ip) && System.Net.IPAddress.IsLoopback(ip);

    private Task ShowLogs()
    {
        var text = new TextBox
        {
            Text = string.IsNullOrWhiteSpace(LocalLog.ReadAll()) ? "暂时没有日志。" : LocalLog.ReadAll(),
            IsReadOnly = true,
            AcceptsReturn = true,
            TextWrapping = TextWrapping.NoWrap,
            FontFamily = FontFamily.Parse("Menlo, monospace")
        };
        var refresh = new Button { Content = "刷新" };
        refresh.Click += (_, _) => text.Text = LocalLog.ReadAll();
        var upload = new Button { Content = "上传连接与崩溃日志" };
        Window? window = null;
        upload.Click += async (_, _) => { if (window != null) await ShowDiagnosticUpload(window); };
        var clear = new Button { Content = "清空日志…" };
        clear.Click += async (_, _) =>
        {
            if (window == null || !await ConfirmAsync(window, "清空日志", "要删除这台设备上保存的 PiuLink 日志吗？", "清空日志")) return;
            try { LocalLog.Clear(); text.Text = "暂时没有日志。"; }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException) { text.Text = "无法清空日志：" + error.Message; }
        };
        window = new Window
        {
            Title = "PiuLink 日志", Width = 860, Height = 600,
            Content = new Grid
            {
                Margin = new Thickness(20), RowDefinitions = RowDefinitions.Parse("Auto,*"),
                Children =
                {
                    Flow(refresh, clear, upload),
                    text
                }
            }
        };
        Grid.SetRow(text, 1);
        window.Show(this);
        return Task.CompletedTask;
    }

    private static Task ShowDiagnosticUpload(Window owner)
    {
        var description = new TextBox
        {
            Watermark = "问题描述（可选）", MinHeight = 100, AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap, MaxLength = PiuLink.Diagnostics.DiagnosticUpload.MaxDescriptionLength
        };
        var status = new TextBlock { TextWrapping = TextWrapping.Wrap };
        var cancel = new Button { Content = "取消", IsCancel = true };
        var send = new Button { Content = "上传" };
        var dialog = new Window
        {
            Title = "上传诊断日志", Width = 520, SizeToContent = SizeToContent.Height,
            CanResize = false, WindowStartupLocation = WindowStartupLocation.CenterOwner,
            Content = new StackPanel
            {
                Margin = new Thickness(22), Spacing = 12, Children =
                {
                    new TextBlock { Text = "描述遇到的问题", FontSize = 22 },
                    new TextBlock
                    {
                        Text = "用了什么设备和功能？当时做了什么？遇到了什么？\n例如：Linux 笔记本打开 P2P 邀请，切换网络后提示连接超时。",
                        TextWrapping = TextWrapping.Wrap
                    },
                    description,
                    new TextBlock { Text = "描述随日志摘要发送。请勿填写密码、配对码或私人邀请链接。", TextWrapping = TextWrapping.Wrap },
                    status,
                    new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10, HorizontalAlignment = HorizontalAlignment.Right,
                        Children = { cancel, send } }
                }
            }
        };
        bool sending = false;
        dialog.Closing += (_, e) => e.Cancel = sending;
        cancel.Click += (_, _) => dialog.Close();
        send.Click += async (_, _) =>
        {
            sending = true;
            send.IsEnabled = cancel.IsEnabled = description.IsEnabled = false;
            status.Text = "上传中…";
            try
            {
                status.Text = "报告编号  " + await PiuLink.Diagnostics.DiagnosticUpload.SendAsync(description.Text);
                cancel.Content = "关闭";
                send.IsVisible = false;
            }
            catch (Exception error)
            {
                status.Text = "上传失败。" + error.Message;
                send.IsEnabled = description.IsEnabled = true;
            }
            finally
            {
                sending = false;
                cancel.IsEnabled = true;
            }
        };
        return dialog.ShowDialog(owner);
    }

    internal void SyncMacThemeVariant(string? theme = null)
    {
        var variant = NormalizeMacTheme(theme ?? appearance.Theme) switch
        {
            "dark" => Avalonia.Styling.ThemeVariant.Dark,
            "system" => Avalonia.Styling.ThemeVariant.Default,
            _ => Avalonia.Styling.ThemeVariant.Light,
        };
        RequestedThemeVariant = variant;
        if (Application.Current is { } app) app.RequestedThemeVariant = variant;
    }

    private bool HasOfferedUpdate => offeredUpdate != null;
    private string? OfferedUpdateVersion => offeredUpdate?.Version;
    private string? PreviousInstallerName => string.IsNullOrEmpty(previousInstaller) ? null : Path.GetFileName(previousInstaller);
    private bool IsClientStreamActive => activeClientStreamProcess is { HasExited: false } || macStartup != null;
    private bool IsLiveStreamModeAvailable => liveStreamModeButton.IsVisible;

    private async Task ChooseUpdateBaseAsync()
    {
        if (macWebUpdateBaseButton != null) macWebUpdateBaseButton.IsEnabled = false;
        if (macWebUpdateButton != null) macWebUpdateButton.IsEnabled = false;
        try
        {
            var files = await StorageProvider.OpenFilePickerAsync(new Avalonia.Platform.Storage.FilePickerOpenOptions
            {
                Title = "选择以前下载的 PiuLink 安装包",
                AllowMultiple = false
            });
            if (!closed && files.Count == 1 && files[0].Path.IsFile)
            {
                previousInstaller = files[0].Path.LocalPath;
                status.Text = $"将复用 {Path.GetFileName(previousInstaller)}。";
                RefreshWebMatte();
            }
        }
        catch (Exception error)
        {
            if (!closed) status.Text = "无法选择旧安装包：" + error.Message;
        }
        finally
        {
            if (macWebUpdateBaseButton != null) macWebUpdateBaseButton.IsEnabled = true;
            if (macWebUpdateButton != null) macWebUpdateButton.IsEnabled = true;
        }
    }

    private async Task OpenKeyMappingsAsync()
    {
        try { await Engine().OpenKeyboardMappingsAsync(); }
        catch (Exception error) { status.Text = error.Message; }
    }

    private async Task PickEnginePathAsync()
    {
        var files = await StorageProvider.OpenFilePickerAsync(new Avalonia.Platform.Storage.FilePickerOpenOptions
        {
            Title = $"选择{EngineName}",
            AllowMultiple = false
        });
        if (closed || files.Count != 1 || !files[0].Path.IsFile) return;
        engine.Text = files[0].Path.LocalPath;
        status.Text = $"已选择{EngineName}：{Path.GetFileName(engine.Text)}。";
        RefreshWebMatte();
    }

    private bool SelectHostDisplay(string? id)
    {
        var choice = hostDisplay.Items.OfType<DisplayChoice>()
            .FirstOrDefault(item => string.Equals(item.Id ?? "", id ?? "", StringComparison.Ordinal));
        if (choice == null) return false;
        hostDisplay.SelectedItem = choice;
        return true;
    }

    private async Task SaveWakeMacAsync(string? macInput)
    {
        if (wakeAddress != null) wakeAddress.Text = macInput?.Trim() ?? "";
        await SaveClientWakeAddressAsync();
    }

    private void DisconnectActiveClientStream()
    {
        userRequestedStreamDisconnect = true;
        macStartup?.Cancel();
        activeLiveMode?.SendDisconnectCommand();
        if (activeClientStreamProcess is { HasExited: false } proc)
        {
            _ = Task.Run(async () =>
            {
                try
                {
                    using var grace = new CancellationTokenSource(TimeSpan.FromMilliseconds(600));
                    await proc.WaitForExitAsync(grace.Token).ConfigureAwait(false);
                }
                catch (OperationCanceledException) { }
                catch (InvalidOperationException) { }
                try
                {
                    if (!proc.HasExited) proc.Kill(entireProcessTree: true);
                }
                catch (Exception error) when (error is InvalidOperationException or NotSupportedException or System.ComponentModel.Win32Exception) { }
            });
        }
    }
}
