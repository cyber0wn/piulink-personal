using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using PiuLink.Client.Core.Networking;
using QRCoder;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private readonly Dictionary<string, RadioButton> linuxRoutes = new(StringComparer.Ordinal);
    private LinuxHostPanelState? linuxHostState;

    private sealed class LinuxHostPanelState
    {
        internal bool Available;
        internal bool Busy;
        internal bool EngineReady;
        internal string ServiceState = "unknown";
        internal int HttpPort = HostEndpoint.DefaultSunshineHttpPort;
        internal int? CustomPort;
        internal string? HostName;
        internal string? CaptureBackend;
        internal string? InputBackend;
        internal string? Encoder;
        internal string? Inbox;
        internal bool Tailscale;
        internal bool AllowPublicDirect;
        internal string DoctorRawOutput = "";
        internal string? InviteLink;
        internal Bitmap? InviteQrBitmap;
        internal string InviteService = "";
        internal string ClientsSummary = "刷新状态后读取已授权客户端与文件收件设备。";
        internal string SshUser = "";
        internal int SshPort = 22;
        internal string? PendingSshId;
        internal string? PendingSshFingerprint;
        internal string PendingSshSummary = "暂无待审批的 SSH 请求。";
        internal string UpdateSummary = "";
        internal string StatusSummary = "正在检查本机被控状态…";
        internal string Feedback = "";
        internal bool InviteEnabled;
        internal Action? SyncUi;
    }

    private void SelectLinuxRoute(string label)
    {
        if (linuxRoutes.TryGetValue(label, out var route))
            route.IsChecked = true;
    }

    private void DisposeLinuxHostResources()
    {
        if (linuxHostState is null) return;
        linuxHostState.InviteLink = null;
        var previous = linuxHostState.InviteQrBitmap;
        linuxHostState.InviteQrBitmap = null;
        linuxHostState.SyncUi?.Invoke();
        previous?.Dispose();
    }

    private static Border LinuxCard(string title, string badgeText, Control body, Control? footer = null)
    {
        var header = new Grid
        {
            ColumnDefinitions = new ColumnDefinitions("*,Auto"),
            ColumnSpacing = 10,
        };
        header.Children.Add(new TextBlock
        {
            Text = title,
            FontSize = 18,
            FontWeight = FontWeight.SemiBold,
            VerticalAlignment = VerticalAlignment.Center,
        });
        if (!string.IsNullOrEmpty(badgeText))
        {
            var badge = new Border
            {
                Background = new SolidColorBrush(Color.FromArgb(200, 255, 255, 255)),
                BorderBrush = new SolidColorBrush(Color.FromArgb(45, 61, 89, 100)),
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(10),
                Padding = new Thickness(9, 3),
                VerticalAlignment = VerticalAlignment.Center,
                Child = new TextBlock
                {
                    Text = badgeText,
                    FontSize = 11.5,
                    FontWeight = FontWeight.SemiBold,
                    Foreground = new SolidColorBrush(Color.FromRgb(61, 89, 100)),
                },
            };
            Grid.SetColumn(badge, 1);
            header.Children.Add(badge);
        }

        var layout = new Grid
        {
            RowDefinitions = footer is null ? new RowDefinitions("Auto,*") : new RowDefinitions("Auto,*,Auto"),
            RowSpacing = 12,
        };
        layout.Children.Add(header);
        Grid.SetRow(body, 1);
        layout.Children.Add(body);
        if (footer is not null)
        {
            Grid.SetRow(footer, 2);
            layout.Children.Add(footer);
        }
        return new Border
        {
            Classes = { "card" },
            VerticalAlignment = VerticalAlignment.Stretch,
            Child = layout,
        };
    }

    private static Avalonia.Controls.Primitives.UniformGrid LinuxButtonBar(int columns, params Button[] buttons)
    {
        var bar = new Avalonia.Controls.Primitives.UniformGrid
        {
            Columns = columns,
            ColumnSpacing = 8,
            RowSpacing = 8,
        };
        foreach (var btn in buttons)
        {
            btn.HorizontalAlignment = HorizontalAlignment.Stretch;
            btn.HorizontalContentAlignment = HorizontalAlignment.Center;
            btn.MinHeight = 36;
            bar.Children.Add(btn);
        }
        return bar;
    }

    private Border CreateLinuxHomeClientCard()
    {
        var addHostBtn = new Button { Content = "添加电脑" };
        addHostBtn.Click += (_, _) => SelectLinuxRoute("我的设备");
        var discoverBtn = Action("发现电脑", DiscoverHosts);
        var streamOptBtn = new Button { Content = "串流设置" };
        streamOptBtn.Click += (_, _) => SelectLinuxRoute("串流设置");

        var body = new StackPanel
        {
            Spacing = 11,
            Children =
            {
                new TextBlock { Classes = { "hint" }, Text = "选择已保存主机发起低延迟串流，未写端口时默认使用 48989。" },
                Label("电脑", hosts),
                Label("应用", apps),
                Flow(connect, refreshApps),
                accessNotice,
            },
        };

        var footer = new StackPanel
        {
            Spacing = 10,
            Children =
            {
                new Border { Height = 1, Background = new SolidColorBrush(Color.FromArgb(36, 61, 89, 100)) },
                LinuxButtonBar(3, addHostBtn, discoverBtn, streamOptBtn),
            },
        };
        return LinuxCard("连接其他电脑", "控制端", body, footer);
    }

    private void AttachLinuxHomeHeader(StackPanel home)
    {
        if (home.Children.Count == 0) return;
        var title = home.Children[0];
        home.Children.RemoveAt(0);

        var addConnectionButton = new Button
        {
            Content = "+ 新连接",
            Classes = { "window-header-action" },
            VerticalAlignment = VerticalAlignment.Center,
        };
        addConnectionButton.Click += (_, _) => SelectLinuxRoute("我的设备");
        AutomationProperties.SetName(addConnectionButton, "新连接");

        var clientSettings = new MenuItem { Header = "客户端设置" };
        clientSettings.Click += (_, _) => SelectLinuxRoute("串流设置");
        var hostSettings = new MenuItem { Header = "被控端设置" };
        hostSettings.Click += (_, _) => SelectLinuxRoute(HostRoute);
        var aboutItem = new MenuItem { Header = "关于 PiuLink" };
        aboutItem.Click += (_, _) => ShowCommunityAbout();

        var settingsButton = new Button
        {
            Content = "设置 ▾",
            Classes = { "window-header-action" },
            VerticalAlignment = VerticalAlignment.Center,
            Flyout = new MenuFlyout { Items = { clientSettings, hostSettings, new Separator(), aboutItem } },
        };
        AutomationProperties.SetName(settingsButton, "设置菜单");

        var aboutButton = CreateAboutButton();
        aboutButton.VerticalAlignment = VerticalAlignment.Center;

        var rightActions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            VerticalAlignment = VerticalAlignment.Center,
            Children = { aboutButton, addConnectionButton, settingsButton },
        };

        var header = new Grid
        {
            ColumnDefinitions = new ColumnDefinitions("*,Auto"),
            ColumnSpacing = 12,
        };
        header.Children.Add(title);
        Grid.SetColumn(rightActions, 1);
        header.Children.Add(rightActions);
        home.Children.Insert(0, header);
    }

    private Control CreateLinuxHomeSplitBody(Control leftControls)
    {
        var rightCard = CreateLinuxHomeHostCard();
        var split = new Grid
        {
            MaxWidth = 1160,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            ColumnDefinitions = new ColumnDefinitions("1.62*,1*"),
            RowDefinitions = new RowDefinitions("Auto,Auto"),
            ColumnSpacing = 22,
            RowSpacing = 18,
        };
        leftControls.VerticalAlignment = VerticalAlignment.Stretch;
        rightCard.VerticalAlignment = VerticalAlignment.Stretch;
        split.Children.Add(leftControls);
        Grid.SetColumn(rightCard, 1);
        Grid.SetRow(rightCard, 0);
        split.Children.Add(rightCard);

        void UpdateLayout(double width)
        {
            bool stacked = width > 0 && width < 640;
            split.ColumnDefinitions = stacked
                ? new ColumnDefinitions("*")
                : new ColumnDefinitions("1.62*,1*");
            Grid.SetColumn(rightCard, stacked ? 0 : 1);
            Grid.SetRow(rightCard, stacked ? 1 : 0);
        }

        split.SizeChanged += (_, change) => UpdateLayout(change.NewSize.Width);
        return split;
    }

    private LinuxHostPanelState EnsureLinuxHostState() => linuxHostState ??= new LinuxHostPanelState();

    private Border CreateLinuxHomeHostCard()
    {
        var state = EnsureLinuxHostState();
        var subStatusText = new TextBlock
        {
            Classes = { "hint" },
            TextWrapping = TextWrapping.Wrap,
            FontSize = 12.5,
            Text = "开启邀请，分享二维码或链接。",
        };
        var inviteToggle = new ToggleSwitch
        {
            OnContent = "",
            OffContent = "",
            VerticalAlignment = VerticalAlignment.Center,
        };
        AutomationProperties.SetName(inviteToggle, "开启邀请");

        var viewInviteButton = new Button
        {
            Content = "查看邀请（二维码与链接）  ›",
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Left,
            MinHeight = 36,
            IsVisible = false,
        };
        var feedbackText = new TextBlock { Classes = { "hint" }, IsVisible = false, TextWrapping = TextWrapping.Wrap };

        var hostSettingsButton = new Button
        {
            Content = "连接设置（安全密码、状态信息、端口与服务）  ›",
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Left,
            MinHeight = 38,
        };

        Window? inviteDialog = null;
        Action? syncInviteModal = null;

        void OpenLinuxInviteModal()
        {
            if (inviteDialog is { IsVisible: true })
            {
                syncInviteModal?.Invoke();
                inviteDialog.Activate();
                return;
            }
            var modalQr = new Image { Width = 180, Height = 180 };
            RenderOptions.SetBitmapInterpolationMode(modalQr, BitmapInterpolationMode.None);
            var modalQrWait = new TextBlock
            {
                Text = "正在生成二维码…",
                Classes = { "hint" },
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            };
            var modalQrFrame = new Border
            {
                Width = 196,
                Height = 196,
                Background = Brushes.White,
                Padding = new Thickness(8),
                CornerRadius = new CornerRadius(14),
                BorderBrush = new SolidColorBrush(Color.FromArgb(34, 40, 83, 92)),
                BorderThickness = new Thickness(1),
                HorizontalAlignment = HorizontalAlignment.Center,
                Child = new Panel { Children = { modalQr, modalQrWait } },
            };
            var modalLinkBox = new TextBox { IsReadOnly = true, FontSize = 12 };
            var rotateButton = new Button { Content = "刷新二维码", MinHeight = 35 };
            var copyButton = new Button { Content = "复制链接", Classes = { "connect" }, MinHeight = 35 };
            var closeInviteButton = new Button { Content = "关闭邀请", MinHeight = 34, HorizontalAlignment = HorizontalAlignment.Stretch };
            var actionBar = LinuxButtonBar(2, rotateButton, copyButton);

            syncInviteModal = () =>
            {
                bool hasInvite = !string.IsNullOrEmpty(state.InviteLink) && state.InviteQrBitmap is not null;
                modalQr.Source = hasInvite ? state.InviteQrBitmap : null;
                modalQr.IsVisible = hasInvite;
                modalQrWait.IsVisible = !hasInvite;
                modalLinkBox.Text = state.InviteLink ?? "";
                modalLinkBox.IsVisible = hasInvite;
                actionBar.IsVisible = hasInvite;
                rotateButton.IsEnabled = copyButton.IsEnabled = !state.Busy;
                closeInviteButton.IsEnabled = !state.Busy;
            };

            rotateButton.Click += async (_, _) =>
            {
                await GenerateLinuxHostInviteAsync();
            };
            copyButton.Click += async (_, _) => await CopyLinuxHostInviteAsync();
            closeInviteButton.Click += async (_, _) =>
            {
                inviteDialog?.Close();
                await DisableLinuxHostInviteAsync();
            };

            inviteDialog = new Window
            {
                Title = "连接邀请",
                Width = 396,
                SizeToContent = SizeToContent.Height,
                CanResize = false,
                WindowStartupLocation = WindowStartupLocation.CenterOwner,
                Content = new Border
                {
                    Padding = new Thickness(22),
                    Child = new StackPanel
                    {
                        Spacing = 12,
                        Children = { modalQrFrame, modalLinkBox, actionBar, closeInviteButton },
                    },
                },
            };
            inviteDialog.Closed += (_, _) =>
            {
                inviteDialog = null;
                syncInviteModal = null;
            };
            syncInviteModal();
            inviteDialog.ShowDialog(this);
        }

        bool syncingToggle = false;
        inviteToggle.IsCheckedChanged += async (_, _) =>
        {
            if (syncingToggle || state.Busy) return;
            bool turnOn = inviteToggle.IsChecked == true;
            if (turnOn)
            {
                OpenLinuxInviteModal();
                await GenerateLinuxHostInviteAsync();
            }
            else
            {
                inviteDialog?.Close();
                await DisableLinuxHostInviteAsync();
            }
        };
        viewInviteButton.Click += async (_, _) =>
        {
            OpenLinuxInviteModal();
            if (state.InviteLink is null) await GenerateLinuxHostInviteAsync();
        };
        hostSettingsButton.Click += (_, _) => SelectLinuxRoute(HostRoute);

        Action? previousSync = state.SyncUi;
        state.SyncUi = () =>
        {
            previousSync?.Invoke();
            bool hasTool = state.Available || File.Exists(LinuxFileSendWindow.HostTool);
            bool hasInvite = state.InviteEnabled;
            subStatusText.Text = !hasTool ? "未检测到 piulink-host"
                : !state.AllowPublicDirect ? "已关闭公网直连，无法登记邀请。"
                : hasInvite ? "邀请已开启，可随时查看或刷新。"
                : state.Busy ? "正在生成二维码与邀请链接…"
                : "开启邀请，分享二维码或链接。";

            syncingToggle = true;
            inviteToggle.IsChecked = hasInvite;
            syncingToggle = false;
            inviteToggle.IsEnabled = hasTool && state.AllowPublicDirect && !state.Busy;

            viewInviteButton.IsVisible = hasInvite;
            hostSettingsButton.IsEnabled = true;

            feedbackText.Text = state.Feedback;
            feedbackText.IsVisible = !string.IsNullOrEmpty(state.Feedback);
            syncInviteModal?.Invoke();
        };
        state.SyncUi();

        var switchRow = new Grid
        {
            ColumnDefinitions = new ColumnDefinitions("*,Auto"),
            ColumnSpacing = 8,
            Margin = new Thickness(0, 6, 0, 4),
            Children =
            {
                new TextBlock { Text = "开启邀请", FontWeight = FontWeight.SemiBold, FontSize = 14, VerticalAlignment = VerticalAlignment.Center },
                inviteToggle,
            },
        };
        Grid.SetColumn(inviteToggle, 1);

        var body = new StackPanel
        {
            Spacing = 8,
            Children = { subStatusText, switchRow, feedbackText },
        };
        var footer = new StackPanel
        {
            Spacing = 4,
            Children =
            {
                new Border { Height = 1, Background = new SolidColorBrush(Color.FromArgb(36, 40, 83, 92)), Margin = new Thickness(0, 0, 0, 4) },
                viewInviteButton,
                hostSettingsButton,
            },
        };
        return LinuxCard("接收连接", "", body, footer);
    }

    private Control CreateLinuxHostPage()
    {
        var state = EnsureLinuxHostState();
        var page = Page(HostRoute, "管理本机被控服务、已授权设备、连接邀请、中继地址、端口与 SSH 授权。");
        page.MaxWidth = 1040;

        var statusSummary = new TextBlock { FontWeight = FontWeight.SemiBold, TextWrapping = TextWrapping.Wrap };
        var detailText = new TextBlock { Classes = { "hint" }, TextWrapping = TextWrapping.Wrap };
        var updateInfoText = new TextBlock { Classes = { "hint" }, IsVisible = false, TextWrapping = TextWrapping.Wrap };
        var refreshStatusButton = new Button { Content = "刷新本机状态", Classes = { "connect" } };
        var startServiceButton = new Button { Content = "启动服务" };
        var stopServiceButton = new Button { Content = "停止服务" };
        var restartServiceButton = new Button { Content = "重启服务" };
        var viewDiagnosticsButton = new Button { Content = "日志与 Doctor" };
        var virtualDevicesButton = new Button { Content = "虚拟屏、麦克风与手柄" };
        virtualDevicesButton.Click += async (_, _) => await ShowLinuxVirtualDevicesAsync();
        var disconnectStreamButton = new Button { Content = "断开当前串流" };
        var transferButton = new Button { Content = "文件传输" };
        var inboxButton = new Button { Content = "打开收件目录" };
        var checkHostUpdateButton = new Button { Content = "检查 Host 更新" };
        refreshStatusButton.Click += async (_, _) => await RefreshLinuxHostStatusAsync(quiet: false);
        startServiceButton.Click += async (_, _) => await ControlLinuxHostServiceAsync("start");
        stopServiceButton.Click += async (_, _) => await ControlLinuxHostServiceAsync("stop");
        restartServiceButton.Click += async (_, _) => await ControlLinuxHostServiceAsync("restart");
        viewDiagnosticsButton.Click += async (_, _) => await ShowLinuxHostDiagnosticsWindowAsync();
        disconnectStreamButton.Click += async (_, _) => await DisconnectLinuxHostStreamAsync();
        transferButton.Click += (_, _) => OpenLinuxFileSendWindow();
        inboxButton.Click += (_, _) =>
        {
            var inbox = state.Inbox;
            if (!string.IsNullOrWhiteSpace(inbox))
            {
                try
                {
                    Directory.CreateDirectory(inbox);
                    var psi = new ProcessStartInfo("xdg-open") { UseShellExecute = false };
                    psi.ArgumentList.Add(inbox);
                    Process.Start(psi);
                }
                catch { state.Feedback = $"收件目录：{inbox}"; state.SyncUi?.Invoke(); }
            }
        };
        checkHostUpdateButton.Click += async (_, _) => await CheckLinuxHostUpdateAsync();

        var refreshClientsButton = new Button { Content = "刷新已授权设备" };
        var clientsText = new TextBlock { Classes = { "hint" }, TextWrapping = TextWrapping.Wrap };
        refreshClientsButton.Click += async (_, _) => await RefreshLinuxHostClientsAsync();

        var qrImage = new Image { Width = 140, Height = 140 };
        RenderOptions.SetBitmapInterpolationMode(qrImage, BitmapInterpolationMode.None);
        AutomationProperties.SetName(qrImage, "本机被控邀请二维码");
        var qrContainer = new Border
        {
            Background = Brushes.White,
            Padding = new Thickness(8),
            CornerRadius = new CornerRadius(12),
            HorizontalAlignment = HorizontalAlignment.Left,
            IsVisible = false,
            Child = qrImage,
        };
        var inviteBox = new TextBox
        {
            IsReadOnly = true,
            IsVisible = false,
            FontSize = 12,
            Watermark = "邀请链接",
            HorizontalAlignment = HorizontalAlignment.Stretch,
        };
        var generateInviteButton = new Button { Content = "生成邀请与二维码", Classes = { "connect" } };
        var copyInviteButton = new Button { Content = "复制邀请", IsVisible = false };
        var closeInviteButton = new Button { Content = "关闭邀请", IsVisible = false };
        var inviteFeedback = new TextBlock { Classes = { "hint" }, IsVisible = false, TextWrapping = TextWrapping.Wrap };
        var inviteServiceInput = new TextBox { Watermark = "official 或 https://your-relay.example/", HorizontalAlignment = HorizontalAlignment.Stretch };
        var saveServiceButton = new Button { Content = "保存中继" };
        var resetServiceButton = new Button { Content = "官方中继" };
        var allowPublicDirectToggle = new CheckBox
        {
            Content = "允许公网直连（邀请注册）",
            IsChecked = state.AllowPublicDirect,
        };
        ToolTip.SetTip(allowPublicDirectToggle, "允许其他网络上的设备通过邀请与直连地址接入。关闭后将停止对外邀请注册，仅保留局域网连接。");
        bool syncingPublicDirect = false;
        allowPublicDirectToggle.IsCheckedChanged += async (_, _) =>
        {
            if (syncingPublicDirect || state.Busy) return;
            await SetLinuxAllowPublicDirectAsync(allowPublicDirectToggle.IsChecked == true);
        };
        generateInviteButton.Click += async (_, _) => await GenerateLinuxHostInviteAsync();
        copyInviteButton.Click += async (_, _) => await CopyLinuxHostInviteAsync();
        closeInviteButton.Click += async (_, _) => await DisableLinuxHostInviteAsync();
        saveServiceButton.Click += async (_, _) => await SaveLinuxInviteServiceAsync(inviteServiceInput.Text?.Trim());
        resetServiceButton.Click += async (_, _) => await SaveLinuxInviteServiceAsync("official");

        var customPortToggle = new CheckBox { Content = "启用自定义被控端 HTTP 端口（默认 48989）" };
        var customPortInput = new TextBox
        {
            Watermark = "48989",
            MaxLength = 5,
            Width = 140,
            HorizontalAlignment = HorizontalAlignment.Left,
        };
        var savePortButton = new Button { Content = "保存端口", Classes = { "connect" } };
        var resetPortButton = new Button { Content = $"恢复默认 {HostEndpoint.DefaultSunshineHttpPort}" };
        var portFeedback = new TextBlock { Classes = { "hint" }, IsVisible = false, TextWrapping = TextWrapping.Wrap };
        var sshInfoText = new TextBlock { Classes = { "hint" }, TextWrapping = TextWrapping.Wrap };
        var sshPendingButton = new Button { Content = "检查 SSH 请求" };
        var sshApproveButton = new Button { Content = "批准 SSH 登录", Classes = { "connect" }, IsEnabled = false };
        sshPendingButton.Click += async (_, _) => await CheckLinuxSshPendingAsync();
        sshApproveButton.Click += async (_, _) => await ApproveLinuxSshPendingAsync();
        bool syncingPortControls = false;
        int? lastKnownCustomPort = int.MinValue;
        string lastKnownService = "";

        customPortToggle.IsCheckedChanged += (_, _) =>
        {
            if (syncingPortControls) return;
            bool enabled = customPortToggle.IsChecked == true;
            customPortInput.IsEnabled = enabled && state.Available && !state.Busy;
            savePortButton.IsEnabled = enabled && state.Available && !state.Busy;
        };

        savePortButton.Click += async (_, _) =>
        {
            var raw = customPortInput.Text?.Trim();
            if (!int.TryParse(raw, NumberStyles.None, CultureInfo.InvariantCulture, out var port) ||
                !IsValidLinuxCustomPort(port))
            {
                portFeedback.Text = $"端口必须在 {LanHostDiscoveryService.MinCustomPort} 到 {LanHostDiscoveryService.MaxCustomPort} 之间，且不能与内部服务端口 48011/48012 冲突。";
                portFeedback.IsVisible = true;
                return;
            }
            var savedOk = await SaveLinuxHostPortAsync(port);
            if (!closed)
            {
                portFeedback.Text = state.Feedback;
                portFeedback.IsVisible = !string.IsNullOrEmpty(state.Feedback);
                if (savedOk) status.Text = state.Feedback;
            }
        };

        resetPortButton.Click += async (_, _) =>
        {
            var resetOk = await SaveLinuxHostPortAsync(null);
            if (!closed)
            {
                portFeedback.Text = state.Feedback;
                portFeedback.IsVisible = !string.IsNullOrEmpty(state.Feedback);
                if (resetOk) status.Text = state.Feedback;
            }
        };

        Action? previousSync = state.SyncUi;
        state.SyncUi = () =>
        {
            previousSync?.Invoke();
            bool hasTool = state.Available || File.Exists(LinuxFileSendWindow.HostTool);
            bool hasInvite = !string.IsNullOrEmpty(state.InviteLink) && state.InviteQrBitmap is not null;

            statusSummary.Text = state.StatusSummary;
            var details = new List<string>
            {
                $"HTTP 端口：{state.HttpPort}" + (state.CustomPort.HasValue ? "（自定义）" : "（默认）"),
                $"systemd 服务：{FormatLinuxServiceState(state.ServiceState)}"
            };
            if (!string.IsNullOrWhiteSpace(state.HostName)) details.Add($"主机名：{state.HostName}");
            if (!string.IsNullOrWhiteSpace(state.CaptureBackend)) details.Add($"采集：{state.CaptureBackend}");
            if (!string.IsNullOrWhiteSpace(state.InputBackend)) details.Add($"输入：{state.InputBackend}");
            if (!string.IsNullOrWhiteSpace(state.Encoder)) details.Add($"编码：{state.Encoder}");
            if (state.Tailscale) details.Add("Tailscale：在线");
            if (!string.IsNullOrWhiteSpace(state.Inbox)) details.Add($"收件目录：{state.Inbox}");
            detailText.Text = string.Join(" · ", details);
            updateInfoText.Text = state.UpdateSummary;
            updateInfoText.IsVisible = !string.IsNullOrEmpty(state.UpdateSummary);

            bool isLinux = OperatingSystem.IsLinux();
            refreshStatusButton.IsEnabled = !state.Busy;
            startServiceButton.IsEnabled = isLinux && !state.Busy && state.ServiceState != "active";
            stopServiceButton.IsEnabled = isLinux && !state.Busy && state.ServiceState == "active";
            restartServiceButton.IsEnabled = isLinux && !state.Busy;
            viewDiagnosticsButton.IsEnabled = !state.Busy;
            virtualDevicesButton.IsEnabled = state.Available && !state.Busy;
            disconnectStreamButton.IsEnabled = state.Available && state.EngineReady && !state.Busy;
            transferButton.IsEnabled = hasTool && !state.Busy;
            inboxButton.IsEnabled = !string.IsNullOrWhiteSpace(state.Inbox);
            checkHostUpdateButton.IsEnabled = state.Available && !state.Busy;

            refreshClientsButton.IsEnabled = state.Available && !state.Busy;
            clientsText.Text = state.ClientsSummary;

            qrImage.Source = hasInvite ? state.InviteQrBitmap : null;
            qrContainer.IsVisible = hasInvite;
            inviteBox.Text = state.InviteLink ?? "";
            inviteBox.IsVisible = hasInvite;
            syncingPublicDirect = true;
            allowPublicDirectToggle.IsChecked = state.AllowPublicDirect;
            syncingPublicDirect = false;
            allowPublicDirectToggle.IsEnabled = state.Available && !state.Busy;
            generateInviteButton.IsEnabled = state.Available && state.AllowPublicDirect && !state.Busy;
            copyInviteButton.IsVisible = hasInvite;
            closeInviteButton.IsVisible = state.InviteEnabled;
            copyInviteButton.IsEnabled = closeInviteButton.IsEnabled = !state.Busy;
            inviteFeedback.Text = state.Feedback;
            inviteFeedback.IsVisible = !string.IsNullOrEmpty(state.Feedback);
            if (!string.IsNullOrEmpty(state.InviteService) && lastKnownService != state.InviteService)
            {
                lastKnownService = state.InviteService;
                inviteServiceInput.Text = state.InviteService;
            }
            inviteServiceInput.IsEnabled = state.Available && !state.Busy;
            saveServiceButton.IsEnabled = resetServiceButton.IsEnabled = state.Available && !state.Busy;

            if (lastKnownCustomPort != state.CustomPort)
            {
                lastKnownCustomPort = state.CustomPort;
                syncingPortControls = true;
                customPortToggle.IsChecked = state.CustomPort.HasValue;
                customPortInput.Text = (state.CustomPort ?? HostEndpoint.DefaultSunshineHttpPort).ToString(CultureInfo.InvariantCulture);
                syncingPortControls = false;
            }
            customPortToggle.IsEnabled = state.Available && !state.Busy;
            bool customEnabled = customPortToggle.IsChecked == true;
            customPortInput.IsEnabled = state.Available && !state.Busy && customEnabled;
            savePortButton.IsEnabled = state.Available && !state.Busy && customEnabled;
            resetPortButton.IsEnabled = state.Available && !state.Busy;

            var sshBase = string.IsNullOrWhiteSpace(state.SshUser)
                ? "等待从 piulink-host 读取 SSH 信息"
                : $"SSH 账户：{state.SshUser} · 端口 {state.SshPort}";
            sshInfoText.Text = $"{sshBase}\n{state.PendingSshSummary}";
            sshPendingButton.IsEnabled = state.Available && !state.Busy;
            sshApproveButton.IsEnabled = state.Available && !state.Busy &&
                !string.IsNullOrWhiteSpace(state.PendingSshId) &&
                !string.IsNullOrWhiteSpace(state.PendingSshFingerprint);
        };
        state.SyncUi();

        var statusCard = LinuxCard("服务与采集诊断", "Doctor",
            new StackPanel { Spacing = 10, Children = { statusSummary, detailText, updateInfoText } },
            new StackPanel
            {
                Spacing = 8,
                Children =
                {
                    LinuxButtonBar(3, startServiceButton, stopServiceButton, restartServiceButton),
                    LinuxButtonBar(2, refreshStatusButton, viewDiagnosticsButton, disconnectStreamButton, transferButton, inboxButton, checkHostUpdateButton, virtualDevicesButton),
                }
            });

        var clientsCard = LinuxCard("已授权客户端", "设备授权",
            new StackPanel
            {
                Spacing = 10,
                Children =
                {
                    new TextBlock { Classes = { "hint" }, Text = "查看当前已授权的串流客户端与收件设备；新设备可通过邀请链接或二维码接入。" },
                    clientsText,
                },
            },
            Flow(refreshClientsButton));

        var inviteCard = LinuxCard("连接邀请与中继服务", "P2P",
            new StackPanel
            {
                Spacing = 10,
                Children =
                {
                    new TextBlock { Classes = { "hint" }, Text = "生成直连或 P2P 邀请链接，并可指定官方或自建邀请中继服务。" },
                    allowPublicDirectToggle,
                    qrContainer,
                    inviteBox,
                    Flow(generateInviteButton, copyInviteButton, closeInviteButton),
                    Label("邀请中继服务 URL", inviteServiceInput),
                    inviteFeedback,
                },
            },
            Flow(saveServiceButton, resetServiceButton));

        var portSshCard = LinuxCard("被控端端口与 SSH 审批", "高级",
            new StackPanel
            {
                Spacing = 10,
                Children =
                {
                    new TextBlock { Classes = { "hint" }, Text = "默认端口 48989（管理端口 48990），修改后请重启 piulink-host.service。" },
                    customPortToggle,
                    Label("自定义 HTTP 端口", customPortInput),
                    Flow(savePortButton, resetPortButton),
                    portFeedback,
                    new Border { Height = 1, Background = new SolidColorBrush(Color.FromArgb(36, 61, 89, 100)) },
                    sshInfoText,
                },
            },
            Flow(sshPendingButton, sshApproveButton));

        var grid = new Grid
        {
            ColumnDefinitions = new ColumnDefinitions("*,*"),
            RowDefinitions = new RowDefinitions("Auto,Auto,Auto,Auto"),
            ColumnSpacing = 16,
            RowSpacing = 16,
        };
        grid.Children.Add(statusCard);
        Grid.SetColumn(clientsCard, 1);
        grid.Children.Add(clientsCard);
        Grid.SetRow(inviteCard, 1);
        grid.Children.Add(inviteCard);
        Grid.SetColumn(portSshCard, 1);
        Grid.SetRow(portSshCard, 1);
        grid.Children.Add(portSshCard);

        grid.SizeChanged += (_, change) =>
        {
            bool stacked = change.NewSize.Width > 0 && change.NewSize.Width < 760;
            grid.ColumnDefinitions = stacked ? new ColumnDefinitions("*") : new ColumnDefinitions("*,*");
            Grid.SetColumn(statusCard, 0); Grid.SetRow(statusCard, 0);
            Grid.SetColumn(clientsCard, stacked ? 0 : 1); Grid.SetRow(clientsCard, stacked ? 1 : 0);
            Grid.SetColumn(inviteCard, 0); Grid.SetRow(inviteCard, stacked ? 2 : 1);
            Grid.SetColumn(portSshCard, stacked ? 0 : 1); Grid.SetRow(portSshCard, stacked ? 3 : 1);
        };

        page.Children.Add(grid);
        return page;
    }

    private async Task ShowLinuxVirtualDevicesAsync()
    {
        var body = new StackPanel { Margin = new Thickness(20), Spacing = 10 };
        var dialog = new Window {
            Title = "本机虚拟设备", Width = 440, SizeToContent = SizeToContent.Height,
            WindowStartupLocation = WindowStartupLocation.CenterOwner, Content = body,
        };
        body.Children.Add(new TextBlock {
            Text = "修改会保存到本机，下次启动被控服务时生效。",
            TextWrapping = TextWrapping.Wrap,
        });
        using var lifetimeDialog = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token);
        dialog.Closed += (_, _) => lifetimeDialog.Cancel();
        var token = lifetimeDialog.Token;

        async Task AddSetting(string command, string label, string[]? modes)
        {
            Control editor;
            Func<string> read;
            Action<string> show;
            if (modes is null)
            {
                var size = new TextBox { Watermark = "1920x1080", MaxLength = 9 };
                editor = size;
                read = () => size.Text?.Trim() ?? "";
                show = value => size.Text = value;
            }
            else
            {
                var picker = new ComboBox { ItemsSource = modes };
                editor = picker;
                read = () => picker.SelectedItem as string ?? "";
                show = value => picker.SelectedItem = value;
            }
            var result = new TextBlock { Text = "正在读取…", TextWrapping = TextWrapping.Wrap };
            var save = new Button { Content = "保存", IsEnabled = false };
            body.Children.Add(new TextBlock { Text = label });
            body.Children.Add(Flow(editor, save));
            body.Children.Add(result);

            async Task<string> ReadBack()
            {
                var probe = await RunLinuxHostCliAsync([command], token);
                string value = probe.Stdout.Trim();
                bool valid = modes is null
                    ? System.Text.RegularExpressions.Regex.IsMatch(value, @"^[1-9][0-9]{2,3}x[1-9][0-9]{2,3}$")
                    : modes.Contains(value, StringComparer.Ordinal);
                if (probe.ExitCode != 0 || !valid) throw new IOException("当前本机 Host 未提供此设置。");
                return value;
            }
            save.Click += async (_, _) =>
            {
                string requested = read();
                save.IsEnabled = false;
                try
                {
                    var write = await RunLinuxHostCliAsync([command, requested], token);
                    if (write.ExitCode != 0) throw new IOException(FirstMeaningfulLine(write.Stderr) ?? "Host 拒绝了此设置。");
                    string saved = await ReadBack();
                    show(saved);
                    result.Text = saved == requested ? "已保存，下次启动被控服务时生效。" : "回读设置与请求不一致。";
                }
                catch (Exception error) when (error is IOException or Win32Exception or OperationCanceledException)
                {
                    if (!token.IsCancellationRequested) result.Text = error.Message;
                }
                finally { if (!token.IsCancellationRequested) save.IsEnabled = true; }
            };
            try
            {
                show(await ReadBack());
                result.Text = "";
                save.IsEnabled = true;
            }
            catch (Exception error) when (error is IOException or Win32Exception or OperationCanceledException)
            {
                if (!token.IsCancellationRequested) result.Text = error.Message;
                editor.IsEnabled = false;
            }
        }

        var shown = dialog.ShowDialog(this);
        await Task.WhenAll(AddSetting("headless-size", "无屏桌面分辨率", null),
            AddSetting("microphone", "接收串流麦克风", ["off", "on"]),
            AddSetting("gamepad", "虚拟手柄类型", ["auto", "xone", "ds5", "switch", "off"]));
        await shown;
    }

    private Control CreateLinuxClientPortCard()
    {
        var initialCustom = ConfiguredCustomPort();
        var useCustom = new CheckBox
        {
            Content = "使用自定义默认与发现端口",
            IsChecked = initialCustom.HasValue,
        };
        var portBox = new TextBox
        {
            Watermark = HostEndpoint.DefaultSunshineHttpPort.ToString(CultureInfo.InvariantCulture),
            MaxLength = 5,
            Width = 140,
            HorizontalAlignment = HorizontalAlignment.Left,
            Text = (initialCustom ?? HostEndpoint.DefaultSunshineHttpPort).ToString(CultureInfo.InvariantCulture),
            IsEnabled = initialCustom.HasValue,
        };
        var applyButton = new Button
        {
            Content = "应用端口",
            Classes = { "connect" },
            IsEnabled = initialCustom.HasValue,
        };
        var resetButton = new Button
        {
            Content = $"恢复默认 {HostEndpoint.DefaultSunshineHttpPort}",
        };
        var feedback = new TextBlock { Classes = { "hint" }, IsVisible = false, TextWrapping = TextWrapping.Wrap };
        bool syncing = false;

        void SyncState(string? message = null)
        {
            bool customEnabled = useCustom.IsChecked == true;
            portBox.IsEnabled = customEnabled;
            applyButton.IsEnabled = customEnabled;
            if (message is not null)
            {
                feedback.Text = message;
                feedback.IsVisible = message.Length > 0;
            }
        }

        useCustom.IsCheckedChanged += (_, _) =>
        {
            if (syncing) return;
            bool enabled = useCustom.IsChecked == true;
            if (!enabled && ConfiguredCustomPort().HasValue)
            {
                SaveConfiguredCustomPort(null);
                status.Text = $"客户端默认与发现端口已恢复为 {HostEndpoint.DefaultSunshineHttpPort}。";
                SyncState($"已恢复默认端口 {HostEndpoint.DefaultSunshineHttpPort}。");
                return;
            }
            SyncState(enabled ? "请输入 1024 到 65514 之间的端口号后点击“应用端口”。" : "");
        };

        applyButton.Click += (_, _) =>
        {
            var raw = portBox.Text?.Trim();
            if (!int.TryParse(raw, NumberStyles.None, CultureInfo.InvariantCulture, out var port) ||
                port is < LanHostDiscoveryService.MinCustomPort or > LanHostDiscoveryService.MaxCustomPort)
            {
                var error = $"端口必须在 {LanHostDiscoveryService.MinCustomPort} 到 {LanHostDiscoveryService.MaxCustomPort} 之间。";
                SyncState(error);
                status.Text = error;
                return;
            }
            SaveConfiguredCustomPort(port);
            var applied = $"客户端默认与发现端口已设为 {port}。";
            status.Text = applied;
            SyncState(applied);
        };

        resetButton.Click += (_, _) =>
        {
            syncing = true;
            useCustom.IsChecked = false;
            portBox.Text = HostEndpoint.DefaultSunshineHttpPort.ToString(CultureInfo.InvariantCulture);
            syncing = false;
            SaveConfiguredCustomPort(null);
            var resetMessage = $"客户端默认与发现端口已恢复为 {HostEndpoint.DefaultSunshineHttpPort}。";
            status.Text = resetMessage;
            SyncState(resetMessage);
        };

        return Card("默认与发现端口（高级）",
            new TextBlock { Classes = { "hint" }, Text = "默认使用 48989 发现与连接未指定端口的主机；仅当对方主机使用自定义端口时启用。" },
            useCustom,
            Label("默认 HTTP 端口", portBox),
            Flow(applyButton, resetButton),
            feedback);
    }

    private void OpenLinuxFileSendWindow()
    {
        if (fileWindow != null) { fileWindow.Activate(); return; }
        fileWindow = new LinuxFileSendWindow();
        fileWindow.Closed += (_, _) => fileWindow = null;
        fileWindow.Show(this);
    }

    private static string? ResolveLinuxHostTool()
    {
        var overridePath = Environment.GetEnvironmentVariable("PIULINK_HOST_CLI");
        if (!string.IsNullOrWhiteSpace(overridePath) && File.Exists(overridePath))
            return overridePath;
        if (File.Exists(LinuxFileSendWindow.HostTool))
            return LinuxFileSendWindow.HostTool;
        if (OperatingSystem.IsLinux())
        {
            foreach (var dir in (Environment.GetEnvironmentVariable("PATH") ?? "").Split(Path.PathSeparator))
            {
                if (string.IsNullOrWhiteSpace(dir)) continue;
                var candidate = Path.Combine(dir, "piulink-host");
                if (File.Exists(candidate)) return candidate;
            }
        }
        return null;
    }

    private async Task<(int ExitCode, string Stdout, string Stderr)> RunLinuxHostCliAsync(
        string[] args, CancellationToken token, string? stdinLine = null)
    {
        var tool = ResolveLinuxHostTool()
            ?? throw new FileNotFoundException("未检测到 piulink-host。");
        using var callTimeout = CancellationTokenSource.CreateLinkedTokenSource(token);
        callTimeout.CancelAfter(TimeSpan.FromSeconds(20));
        var ct = callTimeout.Token;

        var start = new ProcessStartInfo(tool)
        {
            UseShellExecute = false,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            RedirectStandardInput = stdinLine is not null,
        };
        foreach (var arg in args) start.ArgumentList.Add(arg);

        using var process = Process.Start(start)
            ?? throw new IOException("无法启动 piulink-host。");
        using var killRegistration = ct.Register(() =>
        {
            try { if (!process.HasExited) process.Kill(entireProcessTree: true); }
            catch (Exception error) when (error is InvalidOperationException or Win32Exception) { }
        });

        if (stdinLine is not null)
        {
            await process.StandardInput.WriteLineAsync(stdinLine.AsMemory(), ct);
            process.StandardInput.Close();
        }

        var stdoutTask = process.StandardOutput.ReadToEndAsync(ct);
        var stderrTask = process.StandardError.ReadToEndAsync(ct);
        await Task.WhenAll(stdoutTask, stderrTask, process.WaitForExitAsync(ct));
        return (process.ExitCode, await stdoutTask, await stderrTask);
    }

    private async Task RefreshLinuxHostStatusAsync(bool quiet)
    {
        var state = EnsureLinuxHostState();
        if (closed || state.Busy) return;
        var tool = ResolveLinuxHostTool();
        if (tool is null)
        {
            state.Available = false;
            state.EngineReady = false;
            state.AllowPublicDirect = false;
            SetLinuxHostInviteQr(state, null);
            state.HttpPort = HostEndpoint.DefaultSunshineHttpPort;
            state.CustomPort = null;
            state.HostName = null;
            state.CaptureBackend = null;
            state.InputBackend = null;
            state.Encoder = null;
            state.Inbox = null;
            state.Tailscale = false;
            state.DoctorRawOutput = "";
            await RefreshLinuxServiceStateAsync(state);
            state.StatusSummary = "未安装 piulink-host（当前仅可使用客户端远程控制）。";
            if (!quiet) state.Feedback = "未在本机检测到 piulink-host。";
            state.SyncUi?.Invoke();
            return;
        }

        state.Busy = true;
        state.Available = true;
        if (!quiet) state.Feedback = "";
        state.SyncUi?.Invoke();
        try
        {
            var result = await RunLinuxHostCliAsync(["doctor"], lifetime.Token);
            if (closed) return;
            state.DoctorRawOutput = string.IsNullOrWhiteSpace(result.Stdout) ? result.Stderr : result.Stdout;
            await RefreshLinuxServiceStateAsync(state);
            if (!TryApplyDoctorJson(state, result.Stdout))
            {
                state.EngineReady = false;
                state.StatusSummary = "无法解析 piulink-host doctor 输出。";
                if (!quiet)
                {
                    var message = FirstMeaningfulLine(result.Stderr) ?? "piulink-host 未返回有效的状态 JSON。";
                    state.Feedback = message;
                    status.Text = message;
                }
            }
            else
            {
                if (!quiet)
                {
                    state.Feedback = state.EngineReady
                        ? $"本机被控运行中（HTTP {state.HttpPort}）。"
                        : "已读取本机状态：被控服务当前未运行。";
                }
                if (!state.AllowPublicDirect || !state.InviteEnabled) SetLinuxHostInviteQr(state, null);
                await LoadLinuxHostAuxInfoAsync(state, quiet);
            }
        }
        catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
        catch (OperationCanceledException)
        {
            if (!closed)
            {
                state.StatusSummary = "读取本机状态超时。";
                if (!quiet) state.Feedback = "piulink-host doctor 超时，请稍后重试。";
            }
        }
        catch (Exception error) when (error is IOException or Win32Exception or JsonException)
        {
            if (!closed)
            {
                state.Available = ResolveLinuxHostTool() is not null;
                state.EngineReady = false;
                state.StatusSummary = state.Available ? "读取本机状态失败。" : "未安装 piulink-host（当前仅可使用客户端远程控制）。";
                if (!quiet) state.Feedback = error.Message;
            }
        }
        finally
        {
            state.Busy = false;
            if (!closed) state.SyncUi?.Invoke();
        }
    }

    private static bool TryApplyDoctorJson(LinuxHostPanelState state, string stdout)
    {
        if (string.IsNullOrWhiteSpace(stdout)) return false;
        try
        {
            using var doc = JsonDocument.Parse(stdout);
            var root = doc.RootElement;
            if (root.ValueKind != JsonValueKind.Object) return false;
            state.Available = true;
            state.EngineReady = root.TryGetProperty("engineReady", out var ready) && ready.ValueKind == JsonValueKind.True;
            state.CustomPort = root.TryGetProperty("customPort", out var custom) && custom.ValueKind == JsonValueKind.Number
                ? custom.GetInt32()
                : null;
            state.HttpPort = root.TryGetProperty("httpPort", out var http) && http.ValueKind == JsonValueKind.Number
                ? http.GetInt32()
                : state.CustomPort ?? HostEndpoint.DefaultSunshineHttpPort;
            state.HostName = root.TryGetProperty("host", out var host) && host.ValueKind == JsonValueKind.String
                ? host.GetString() : null;
            state.CaptureBackend = root.TryGetProperty("captureBackend", out var cap) && cap.ValueKind == JsonValueKind.String
                ? cap.GetString() : null;
            state.InputBackend = root.TryGetProperty("inputBackend", out var input) && input.ValueKind == JsonValueKind.String
                ? input.GetString() : null;
            state.Encoder = root.TryGetProperty("encoder", out var enc) && enc.ValueKind == JsonValueKind.String
                ? enc.GetString() : null;
            state.Inbox = root.TryGetProperty("inbox", out var inbox) && inbox.ValueKind == JsonValueKind.String
                ? inbox.GetString() : null;
            if (root.TryGetProperty("ssh", out var ssh) && ssh.ValueKind == JsonValueKind.Object)
            {
                if (ssh.TryGetProperty("username", out var u) && u.ValueKind == JsonValueKind.String)
                    state.SshUser = u.GetString() ?? "";
                if (ssh.TryGetProperty("port", out var sp) && sp.ValueKind == JsonValueKind.Number)
                    state.SshPort = sp.GetInt32();
            }
            state.Tailscale = root.TryGetProperty("tailscale", out var ts) && ts.ValueKind == JsonValueKind.True;
            if (root.TryGetProperty("allowPublicDirect", out var apd) &&
                apd.ValueKind is JsonValueKind.True or JsonValueKind.False)
                state.AllowPublicDirect = apd.GetBoolean();
            if (root.TryGetProperty("inviteEnabled", out var invitation) &&
                invitation.ValueKind is JsonValueKind.True or JsonValueKind.False)
                state.InviteEnabled = invitation.GetBoolean();
            state.StatusSummary = state.EngineReady
                ? "被控服务运行中 · 可生成邀请或直接连接。"
                : "被控服务未运行（请启动 piulink-host.service）。";
            return true;
        }
        catch (JsonException)
        {
            return false;
        }
    }

    private async Task GenerateLinuxHostInviteAsync()
    {
        var state = EnsureLinuxHostState();
        if (closed || state.Busy || !state.AllowPublicDirect) return;
        if (ResolveLinuxHostTool() is null)
        {
            state.Available = false;
            state.Feedback = "未检测到 piulink-host，无法生成邀请。";
            state.SyncUi?.Invoke();
            return;
        }

        state.Busy = true;
        state.Feedback = "正在生成邀请链接…";
        state.SyncUi?.Invoke();
        try
        {
            var result = await RunLinuxHostCliAsync(["invite"], lifetime.Token);
            if (closed) return;
            if (result.ExitCode != 0)
            {
                state.Feedback = FirstMeaningfulLine(result.Stderr) ?? "生成邀请失败。";
                return;
            }
            var link = FirstMeaningfulLine(result.Stdout);
            if (string.IsNullOrWhiteSpace(link))
            {
                state.Feedback = "piulink-host invite 未返回邀请链接。";
                return;
            }
            SetLinuxHostInviteQr(state, link);
            state.Feedback = state.EngineReady
                ? "邀请已生成，可扫码或复制发送。"
                : "邀请已生成，请确认 piulink-host.service 已启动。";
            status.Text = "已生成本机连接邀请与二维码。";
        }
        catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
        catch (OperationCanceledException)
        {
            if (!closed) state.Feedback = "生成邀请超时，请检查网络与信令服务。";
        }
        catch (Exception error) when (error is IOException or Win32Exception or UnauthorizedAccessException or ArgumentException or InvalidOperationException)
        {
            if (!closed) state.Feedback = "生成邀请失败：" + error.Message;
        }
        finally
        {
            state.Busy = false;
            if (!closed) state.SyncUi?.Invoke();
        }
    }

    private void SetLinuxHostInviteQr(LinuxHostPanelState state, string? link)
    {
        var previous = state.InviteQrBitmap;
        state.InviteLink = link;
        state.InviteEnabled = link is not null;
        if (string.IsNullOrWhiteSpace(link))
        {
            state.InviteQrBitmap = null;
        }
        else
        {
            var pngBytes = PngByteQRCodeHelper.GetQRCode(link, QRCodeGenerator.ECCLevel.M, 8);
            using var stream = new MemoryStream(pngBytes);
            state.InviteQrBitmap = new Bitmap(stream);
        }
        state.SyncUi?.Invoke();
        previous?.Dispose();
    }

    private async Task CopyLinuxHostInviteAsync()
    {
        var state = EnsureLinuxHostState();
        if (closed || string.IsNullOrWhiteSpace(state.InviteLink)) return;
        if (Clipboard is not { } clipboard)
        {
            state.Feedback = "当前环境无法访问剪贴板。";
            state.SyncUi?.Invoke();
            return;
        }
        try
        {
            await clipboard.SetTextAsync(state.InviteLink);
            if (!closed)
            {
                state.Feedback = "已复制邀请链接。";
                status.Text = "已复制本机邀请链接。";
                state.SyncUi?.Invoke();
            }
        }
        catch (Exception error)
        {
            if (!closed)
            {
                state.Feedback = "复制邀请链接失败：" + error.Message;
                state.SyncUi?.Invoke();
            }
        }
    }

    private async Task DisableLinuxHostInviteAsync()
    {
        var state = EnsureLinuxHostState();
        if (closed || state.Busy) return;
        if (ResolveLinuxHostTool() is null)
        {
            SetLinuxHostInviteQr(state, null);
            return;
        }

        state.Busy = true;
        state.Feedback = "正在关闭邀请…";
        state.SyncUi?.Invoke();
        try
        {
            var result = await RunLinuxHostCliAsync(["invite-off"], lifetime.Token);
            if (closed) return;
            if (result.ExitCode != 0)
            {
                state.Feedback = FirstMeaningfulLine(result.Stderr) ?? "关闭邀请失败。";
                return;
            }
            SetLinuxHostInviteQr(state, null);
            state.Feedback = "已关闭邀请（旧邀请约 90 秒内失效）。";
            status.Text = "已关闭本机连接邀请。";
        }
        catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
        catch (OperationCanceledException)
        {
            if (!closed) state.Feedback = "关闭邀请超时。";
        }
        catch (Exception error) when (error is IOException or Win32Exception)
        {
            if (!closed) state.Feedback = "关闭邀请失败：" + error.Message;
        }
        finally
        {
            state.Busy = false;
            if (!closed) state.SyncUi?.Invoke();
        }
    }

    private static bool IsValidLinuxCustomPort(int port)
    {
        if (port is < LanHostDiscoveryService.MinCustomPort or > LanHostDiscoveryService.MaxCustomPort) return false;
        int[] derived = [port, port - 5, port + 1, port + 9, port + 10, port + 11, port + 21];
        foreach (var candidate in derived)
        {
            if (candidate is 48011 or 48012) return false;
        }
        return true;
    }

    private async Task<bool> SaveLinuxHostPortAsync(int? port)
    {
        var state = EnsureLinuxHostState();
        if (closed || state.Busy) return false;
        if (ResolveLinuxHostTool() is null)
        {
            state.Available = false;
            state.Feedback = "未检测到 piulink-host。";
            state.SyncUi?.Invoke();
            return false;
        }

        state.Busy = true;
        state.Feedback = port.HasValue ? $"正在保存端口 {port.Value}…" : "正在恢复默认端口 48989…";
        state.SyncUi?.Invoke();
        try
        {
            var arg = port.HasValue ? port.Value.ToString(CultureInfo.InvariantCulture) : "default";
            var result = await RunLinuxHostCliAsync(["port", arg], lifetime.Token);
            if (closed) return false;
            if (result.ExitCode != 0)
            {
                state.Feedback = FirstMeaningfulLine(result.Stderr) ?? "保存被控端端口失败。";
                return false;
            }

            if (TryApplyPortJson(state, result.Stdout))
            {
                state.Feedback = state.CustomPort is { } savedPort
                    ? $"已保存被控端端口 {savedPort}。重启服务后生效。"
                    : $"已恢复默认被控端端口 {HostEndpoint.DefaultSunshineHttpPort}。重启服务后生效。";
            }
            else
            {
                state.CustomPort = port;
                state.HttpPort = port ?? HostEndpoint.DefaultSunshineHttpPort;
                state.Feedback = port.HasValue
                    ? $"已保存被控端端口 {port.Value}。重启服务后生效。"
                    : $"已恢复默认被控端端口 {HostEndpoint.DefaultSunshineHttpPort}。重启服务后生效。";
            }
            return true;
        }
        catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { return false; }
        catch (OperationCanceledException)
        {
            if (!closed) state.Feedback = "保存端口超时。";
            return false;
        }
        catch (Exception error) when (error is IOException or Win32Exception)
        {
            if (!closed) state.Feedback = "保存端口失败：" + error.Message;
            return false;
        }
        finally
        {
            state.Busy = false;
            if (!closed) state.SyncUi?.Invoke();
        }
    }

    private static bool TryApplyPortJson(LinuxHostPanelState state, string stdout)
    {
        if (string.IsNullOrWhiteSpace(stdout)) return false;
        try
        {
            using var doc = JsonDocument.Parse(stdout);
            var root = doc.RootElement;
            if (root.ValueKind != JsonValueKind.Object) return false;
            state.CustomPort = root.TryGetProperty("customPort", out var custom) && custom.ValueKind == JsonValueKind.Number
                ? custom.GetInt32()
                : null;
            state.HttpPort = root.TryGetProperty("httpPort", out var http) && http.ValueKind == JsonValueKind.Number
                ? http.GetInt32()
                : state.CustomPort ?? HostEndpoint.DefaultSunshineHttpPort;
            return true;
        }
        catch (JsonException)
        {
            return false;
        }
    }

    private async Task LoadLinuxHostAuxInfoAsync(LinuxHostPanelState state, bool quiet)
    {
        try
        {
            var svc = await RunLinuxHostCliAsync(["invite-service"], lifetime.Token);
            if (!closed && svc.ExitCode == 0)
            {
                var line = FirstMeaningfulLine(svc.Stdout);
                if (!string.IsNullOrWhiteSpace(line)) state.InviteService = line;
            }
        }
        catch (Exception error) when (error is IOException or Win32Exception or OperationCanceledException) { }
        if (!quiet)
        {
            await RefreshLinuxHostClientsCoreAsync(state);
            await CheckLinuxSshPendingCoreAsync(state);
        }
    }

    private async Task RefreshLinuxHostClientsAsync()
    {
        var state = EnsureLinuxHostState();
        if (closed || state.Busy || ResolveLinuxHostTool() is null) return;
        state.Busy = true;
        state.SyncUi?.Invoke();
        try { await RefreshLinuxHostClientsCoreAsync(state); }
        finally { state.Busy = false; if (!closed) state.SyncUi?.Invoke(); }
    }

    private async Task RefreshLinuxHostClientsCoreAsync(LinuxHostPanelState state)
    {
        try
        {
            var res = await RunLinuxHostCliAsync(["clients"], lifetime.Token);
            if (closed) return;
            if (res.ExitCode == 0 && !string.IsNullOrWhiteSpace(res.Stdout))
            {
                using var doc = JsonDocument.Parse(res.Stdout);
                var count = doc.RootElement.ValueKind == JsonValueKind.Array ? doc.RootElement.GetArrayLength()
                    : doc.RootElement.TryGetProperty("named_certs", out var arr) && arr.ValueKind == JsonValueKind.Array ? arr.GetArrayLength()
                    : 0;
                state.ClientsSummary = count == 0
                    ? "当前暂无已授权的串流客户端。"
                    : $"已授权 {count} 台串流客户端。";
            }
        }
        catch (Exception error) when (error is IOException or Win32Exception or JsonException or OperationCanceledException) { }
    }

    private async Task CheckLinuxHostUpdateAsync()
    {
        var state = EnsureLinuxHostState();
        if (closed || state.Busy || ResolveLinuxHostTool() is null) return;
        state.Busy = true;
        state.UpdateSummary = "正在检查 Host 版本更新…";
        state.SyncUi?.Invoke();
        try
        {
            var res = await RunLinuxHostCliAsync(["update", "check"], lifetime.Token);
            if (!closed)
                state.UpdateSummary = FirstMeaningfulLine(res.Stdout) ?? FirstMeaningfulLine(res.Stderr) ?? "已完成版本检查。";
        }
        catch (Exception error) when (error is IOException or Win32Exception or OperationCanceledException)
        {
            if (!closed) state.UpdateSummary = "检查 Host 更新失败：" + error.Message;
        }
        finally { state.Busy = false; if (!closed) state.SyncUi?.Invoke(); }
    }

    private async Task SaveLinuxInviteServiceAsync(string? service)
    {
        var state = EnsureLinuxHostState();
        if (closed || state.Busy || ResolveLinuxHostTool() is null || string.IsNullOrWhiteSpace(service)) return;
        state.Busy = true;
        state.Feedback = "正在更新邀请中继服务…";
        state.SyncUi?.Invoke();
        try
        {
            var res = await RunLinuxHostCliAsync(["invite-service", service], lifetime.Token);
            if (!closed)
            {
                if (res.ExitCode == 0)
                {
                    state.InviteService = FirstMeaningfulLine(res.Stdout) ?? service;
                    state.Feedback = $"邀请中继已设为：{state.InviteService}";
                }
                else
                {
                    state.Feedback = FirstMeaningfulLine(res.Stderr) ?? "保存邀请中继服务失败。";
                }
            }
        }
        catch (Exception error) when (error is IOException or Win32Exception or OperationCanceledException)
        {
            if (!closed) state.Feedback = "更新邀请中继失败：" + error.Message;
        }
        finally { state.Busy = false; if (!closed) state.SyncUi?.Invoke(); }
    }

    private async Task CheckLinuxSshPendingAsync()
    {
        var state = EnsureLinuxHostState();
        if (closed || state.Busy || ResolveLinuxHostTool() is null) return;
        state.Busy = true;
        state.SyncUi?.Invoke();
        try { await CheckLinuxSshPendingCoreAsync(state); }
        finally { state.Busy = false; if (!closed) state.SyncUi?.Invoke(); }
    }

    private async Task CheckLinuxSshPendingCoreAsync(LinuxHostPanelState state)
    {
        state.PendingSshId = null;
        state.PendingSshFingerprint = null;
        try
        {
            var res = await RunLinuxHostCliAsync(["ssh-pending"], lifetime.Token);
            if (closed || res.ExitCode != 0) return;
            var raw = res.Stdout?.Trim();
            if (string.IsNullOrEmpty(raw) || raw == "null")
            {
                state.PendingSshSummary = "当前没有待审批的 SSH 密钥请求。";
                return;
            }
            using var doc = JsonDocument.Parse(raw);
            var root = doc.RootElement;
            if (root.ValueKind == JsonValueKind.Object)
            {
                state.PendingSshId = root.TryGetProperty("id", out var idEl) && idEl.ValueKind == JsonValueKind.String ? idEl.GetString() : null;
                state.PendingSshFingerprint = root.TryGetProperty("fingerprint", out var fpEl) && fpEl.ValueKind == JsonValueKind.String ? fpEl.GetString() : null;
                var dev = root.TryGetProperty("device", out var dEl) && dEl.ValueKind == JsonValueKind.String ? dEl.GetString() : "远端设备";
                var addr = root.TryGetProperty("address", out var aEl) && aEl.ValueKind == JsonValueKind.String ? aEl.GetString() : "";
                state.PendingSshSummary = !string.IsNullOrWhiteSpace(state.PendingSshId)
                    ? $"待审批：{dev} ({addr}) · 指纹 {state.PendingSshFingerprint}"
                    : "当前没有待审批的 SSH 密钥请求。";
            }
        }
        catch (Exception error) when (error is IOException or Win32Exception or JsonException or OperationCanceledException) { }
    }

    private async Task ApproveLinuxSshPendingAsync()
    {
        var state = EnsureLinuxHostState();
        if (closed || state.Busy || ResolveLinuxHostTool() is null ||
            string.IsNullOrWhiteSpace(state.PendingSshId) ||
            string.IsNullOrWhiteSpace(state.PendingSshFingerprint)) return;
        state.Busy = true;
        state.SyncUi?.Invoke();
        try
        {
            var res = await RunLinuxHostCliAsync(["ssh-approve", state.PendingSshId, state.PendingSshFingerprint], lifetime.Token);
            if (!closed)
            {
                if (res.ExitCode == 0)
                {
                    state.PendingSshSummary = FirstMeaningfulLine(res.Stdout) ?? "已授权该 SSH 公钥。";
                    state.PendingSshId = null;
                    state.PendingSshFingerprint = null;
                }
                else
                {
                    state.PendingSshSummary = FirstMeaningfulLine(res.Stderr) ?? "SSH 审批失败。";
                }
            }
        }
        catch (Exception error) when (error is IOException or Win32Exception or OperationCanceledException)
        {
            if (!closed) state.PendingSshSummary = "SSH 审批失败：" + error.Message;
        }
        finally { state.Busy = false; if (!closed) state.SyncUi?.Invoke(); }
    }

    private static string FormatLinuxServiceState(string serviceState) => serviceState switch
    {
        "active" => "运行中",
        "activating" => "启动中",
        "deactivating" => "停止中",
        "inactive" => "已停止",
        "failed" => "异常退出",
        "unavailable" => "不可用",
        _ => "未知",
    };

    private static async Task<(int ExitCode, string Stdout, string Stderr)> RunLinuxSystemCommandAsync(
        string command, string[] args, CancellationToken token)
    {
        using var callTimeout = CancellationTokenSource.CreateLinkedTokenSource(token);
        callTimeout.CancelAfter(TimeSpan.FromSeconds(15));
        var ct = callTimeout.Token;
        var start = new ProcessStartInfo(command)
        {
            UseShellExecute = false,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
        };
        foreach (var arg in args) start.ArgumentList.Add(arg);

        using var process = Process.Start(start)
            ?? throw new IOException($"无法启动 {command}。");
        using var killRegistration = ct.Register(() =>
        {
            try { if (!process.HasExited) process.Kill(entireProcessTree: true); }
            catch (Exception error) when (error is InvalidOperationException or Win32Exception) { }
        });
        var stdoutTask = process.StandardOutput.ReadToEndAsync(ct);
        var stderrTask = process.StandardError.ReadToEndAsync(ct);
        await Task.WhenAll(stdoutTask, stderrTask, process.WaitForExitAsync(ct));
        return (process.ExitCode, await stdoutTask, await stderrTask);
    }

    private async Task RefreshLinuxServiceStateAsync(LinuxHostPanelState state)
    {
        if (!OperatingSystem.IsLinux())
        {
            state.ServiceState = "unavailable";
            return;
        }
        try
        {
            var res = await RunLinuxSystemCommandAsync("systemctl", ["--user", "is-active", "piulink-host.service"], lifetime.Token);
            var raw = FirstMeaningfulLine(res.Stdout) ?? FirstMeaningfulLine(res.Stderr) ?? "";
            state.ServiceState = raw switch
            {
                "active" or "activating" or "deactivating" or "inactive" or "failed" => raw,
                _ => res.ExitCode == 0 ? "active" : "inactive",
            };
        }
        catch (Exception error) when (error is IOException or Win32Exception or OperationCanceledException)
        {
            state.ServiceState = "unavailable";
        }
    }

    private async Task ControlLinuxHostServiceAsync(string action)
    {
        var state = EnsureLinuxHostState();
        if (closed || state.Busy || !OperatingSystem.IsLinux()) return;
        state.Busy = true;
        state.Feedback = action switch
        {
            "start" => "正在启动 piulink-host.service…",
            "stop" => "正在停止 piulink-host.service…",
            _ => "正在重启 piulink-host.service…",
        };
        state.SyncUi?.Invoke();
        try
        {
            var res = await RunLinuxSystemCommandAsync("systemctl", ["--user", action, "piulink-host.service"], lifetime.Token);
            if (closed) return;
            if (res.ExitCode != 0)
            {
                state.Feedback = FirstMeaningfulLine(res.Stderr) ?? FirstMeaningfulLine(res.Stdout) ?? $"systemctl --user {action} 失败。";
            }
            else
            {
                state.Feedback = action switch
                {
                    "start" => "已启动 piulink-host.service。",
                    "stop" => "已停止 piulink-host.service。",
                    _ => "已重启 piulink-host.service。",
                };
                status.Text = state.Feedback;
            }
        }
        catch (Exception error) when (error is IOException or Win32Exception or OperationCanceledException)
        {
            if (!closed) state.Feedback = $"服务操作失败：{error.Message}";
        }
        finally
        {
            state.Busy = false;
            if (!closed) state.SyncUi?.Invoke();
        }
        if (!closed) await RefreshLinuxHostStatusAsync(quiet: true);
    }

    private async Task SetLinuxAllowPublicDirectAsync(bool enabled)
    {
        var state = EnsureLinuxHostState();
        if (closed || state.Busy) return;
        if (ResolveLinuxHostTool() is null)
        {
            state.Feedback = "未检测到 piulink-host。";
            state.SyncUi?.Invoke();
            return;
        }
        state.Busy = true;
        state.Feedback = enabled ? "正在启用公网直连与邀请注册…" : "正在关闭公网直连与邀请注册…";
        state.SyncUi?.Invoke();
        try
        {
            var res = await RunLinuxHostCliAsync(["public-direct", enabled ? "on" : "off"], lifetime.Token);
            if (closed) return;
            if (res.ExitCode == 0)
            {
                state.AllowPublicDirect = enabled;
                if (!enabled) SetLinuxHostInviteQr(state, null);
                state.Feedback = enabled ? "已允许公网直连（可生成邀请链接）。" : "已关闭公网直连（已停止对外邀请，仅保留局域网连接）。";
                status.Text = state.Feedback;
            }
            else
            {
                state.Feedback = FirstMeaningfulLine(res.Stderr) ?? "更新公网直连设置失败。";
            }
        }
        catch (Exception error) when (error is IOException or Win32Exception or OperationCanceledException)
        {
            if (!closed) state.Feedback = "更新公网直连设置失败：" + error.Message;
        }
        finally
        {
            state.Busy = false;
            if (!closed) state.SyncUi?.Invoke();
        }
    }

    private async Task DisconnectLinuxHostStreamAsync()
    {
        var state = EnsureLinuxHostState();
        if (closed || state.Busy || ResolveLinuxHostTool() is null) return;
        state.Busy = true;
        state.Feedback = "正在断开当前串流会话…";
        state.SyncUi?.Invoke();
        try
        {
            var res = await RunLinuxHostCliAsync(["disconnect"], lifetime.Token);
            if (closed) return;
            if (res.ExitCode == 0)
            {
                state.Feedback = "已断开当前活跃串流会话。";
                status.Text = state.Feedback;
            }
            else
            {
                state.Feedback = FirstMeaningfulLine(res.Stderr) ?? "断开串流失败（当前可能没有活跃会话）。";
            }
        }
        catch (Exception error) when (error is IOException or Win32Exception or OperationCanceledException)
        {
            if (!closed) state.Feedback = "断开串流失败：" + error.Message;
        }
        finally
        {
            state.Busy = false;
            if (!closed) state.SyncUi?.Invoke();
        }
    }

    private async Task<string> ReadLinuxHostLogsTextAsync()
    {
        var sections = new List<string>();
        var state = EnsureLinuxHostState();
        if (!string.IsNullOrWhiteSpace(state.DoctorRawOutput))
            sections.Add("=== piulink-host doctor ===\n" + state.DoctorRawOutput.Trim());

        if (OperatingSystem.IsLinux())
        {
            try
            {
                var journal = await RunLinuxSystemCommandAsync(
                    "journalctl", ["--user", "-u", "piulink-host.service", "-n", "80", "--no-pager"], lifetime.Token);
                if (!string.IsNullOrWhiteSpace(journal.Stdout))
                    sections.Add("=== journalctl (piulink-host.service) ===\n" + journal.Stdout.Trim());
            }
            catch (Exception error) when (error is IOException or Win32Exception or OperationCanceledException) { }
        }

        try
        {
            var dataDir = Environment.GetEnvironmentVariable("PIULINK_DATA")
                ?? Path.Combine(
                    Environment.GetEnvironmentVariable("XDG_DATA_HOME")
                    ?? Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".local", "share"),
                    "piulink-linux");
            var logsDir = Path.Combine(dataDir, "logs");
            if (Directory.Exists(logsDir))
            {
                var latest = new DirectoryInfo(logsDir).GetFiles("*.log")
                    .OrderByDescending(f => f.LastWriteTimeUtc)
                    .FirstOrDefault();
                if (latest is not null)
                {
                    var lines = File.ReadAllLines(latest.FullName);
                    var tail = string.Join(Environment.NewLine, lines.TakeLast(120));
                    if (!string.IsNullOrWhiteSpace(tail))
                        sections.Add($"=== {latest.Name} ===\n{tail}");
                }
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException) { }

        return sections.Count > 0 ? string.Join("\n\n", sections) : "暂无可用的 Doctor 输出或 Host 日志。";
    }

    private async Task ShowLinuxHostDiagnosticsWindowAsync()
    {
        var contentBox = new TextBox
        {
            IsReadOnly = true,
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap,
            FontFamily = new FontFamily("monospace"),
            FontSize = 12,
            MinHeight = 360,
            Text = await ReadLinuxHostLogsTextAsync(),
        };
        var refreshBtn = new Button { Content = "刷新", MinHeight = 34 };
        var copyBtn = new Button { Content = "复制全部", Classes = { "connect" }, MinHeight = 34 };
        refreshBtn.Click += async (_, _) =>
        {
            refreshBtn.IsEnabled = false;
            try
            {
                await RefreshLinuxHostStatusAsync(quiet: true);
                contentBox.Text = await ReadLinuxHostLogsTextAsync();
            }
            finally { refreshBtn.IsEnabled = true; }
        };
        copyBtn.Click += async (_, _) =>
        {
            if (Clipboard is { } clipboard && !string.IsNullOrEmpty(contentBox.Text))
            {
                await clipboard.SetTextAsync(contentBox.Text);
                status.Text = "已复制 Host 日志与 Doctor 输出。";
            }
        };
        var buttons = Flow(refreshBtn, copyBtn);
        Grid.SetRow(buttons, 1);
        var layoutGrid = new Grid
        {
            RowDefinitions = new RowDefinitions("*,Auto"),
            RowSpacing = 12,
            Children =
            {
                new ScrollViewer { Content = contentBox },
                buttons,
            },
        };
        var dialog = new Window
        {
            Title = "Linux 被控端日志与 Doctor 诊断",
            Width = 720,
            Height = 520,
            WindowStartupLocation = WindowStartupLocation.CenterOwner,
            Content = new Border
            {
                Padding = new Thickness(18),
                Child = layoutGrid,
            },
        };
        await dialog.ShowDialog(this);
    }

    private static string? FirstMeaningfulLine(string? text)
    {
        if (string.IsNullOrWhiteSpace(text)) return null;
        return text.Split(['\r', '\n'], StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
            .LastOrDefault();
    }
}
