using System.Diagnostics;
using System.Text.Json;
using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Controls.Templates;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Platform.Storage;
using Avalonia.Threading;
using PiuLink.Client.Core.Models;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private readonly Dictionary<string, RadioButton> macClientRoutes = new();
    private Action? refreshMatteHome;
    private Action? returnToClientConnection;
    private readonly TextBlock localHostStatus = new() { Classes = { "connection-card-status" } };
    private readonly Border localHostIndicator = new() { Width = 7, Height = 7, CornerRadius = new CornerRadius(4),
        VerticalAlignment = VerticalAlignment.Center };

    private string MacClientIdleStatus() => hosts.SelectedIndex < 0 ? "尚未保存电脑。"
        : SelectedHost().AppAuthorizationRequired ? "请重新授权，然后刷新应用列表。"
        : apps.SelectedIndex >= 0 ? "已选择应用，可以启动串流。"
        : "首次连接请向主机申请授权。已授权的主机可直接刷新应用列表。";

    private Control MacClientWorkspace((string Label, Control Page)[] pages)
    {
        var panel = new Grid { ColumnDefinitions = new ColumnDefinitions("196,*"), RowDefinitions = new RowDefinitions("*,Auto") };
        macWallpaper = new MacMatteWallpaper { IsVisible = !Classes.Contains("matte-solid") };
        panel.Children.Add(macWallpaper);
        Grid.SetRowSpan(panel.Children[0], 2);
        Grid.SetColumnSpan(panel.Children[0], 2);
        if (useMatteWeb && MacMatteWebHost.IsAvailable) webMatte = CreateWebMatte();

        var viewport = new ScrollViewer
        {
            Name = "MacClientNativeViewport",
            Content = pages[0].Page,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled
        };
        var retryGlass = new Button { Content = "重试玻璃界面", IsVisible = false, Classes = { "community-pill" } };
        retryGlass.Click += (_, _) => webMatte?.Retry();
        var footer = new Border
        {
            Classes = { "status", "client-footer" },
            Child = new StackPanel { Spacing = 6, Children = { retryGlass, CreateMacConnectionFooter() } }
        };
        var nav = new StackPanel { Spacing = 4, Children = { WorkspaceBrand("远程访问") } };
        var tools = new StackPanel { Spacing = 3 };
        hosts.PlaceholderText = "选择电脑";
        hosts.Classes.Add("client-device-picker");
        hosts.ItemTemplate = new FuncDataTemplate<string>((name, _) =>
        {
            var label = new TextBlock { Text = name, TextTrimming = TextTrimming.CharacterEllipsis };
            ToolTip.SetTip(label, name);
            return label;
        });
        var devices = new StackPanel { Spacing = 8, IsVisible = false, Children =
        {
            new TextBlock { Text = "已保存的设备", Classes = { "client-label" }, Margin = new Thickness(8, 0) }, hosts
        } };
        hosts.SelectionChanged += (_, _) => devices.IsVisible = hosts.SelectedIndex >= 0;
        var rail = new Grid { RowDefinitions = new RowDefinitions("Auto,*,Auto"), RowSpacing = 20 };
        rail.Children.Add(nav);
        Grid.SetRow(devices, 1);
        rail.Children.Add(devices);
        Grid.SetRow(tools, 2);
        rail.Children.Add(tools);
        var sidebar = new Border { Classes = { "sidebar", "mac-sidebar" }, Child = rail };
        Grid.SetRowSpan(sidebar, 2);
        panel.Children.Add(sidebar);

        returnToClientConnection = () =>
        {
            nav.Children.OfType<RadioButton>().First().IsChecked = true;
        };
        var hostContent = new ContentControl
        {
            IsVisible = false,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            VerticalContentAlignment = VerticalAlignment.Stretch
        };
        Grid.SetColumn(hostContent, 1);
        Grid.SetRowSpan(hostContent, 2);
        panel.Children.Add(hostContent);

        void SizeRail(double width) => panel.ColumnDefinitions[0].Width =
            new GridLength(sidebar.IsVisible ? width < 780 ? 166 : 184 : 0);
        panel.SizeChanged += (_, change) => SizeRail(change.NewSize.Width);

        void UpdateWorkspaceVisibility()
        {
            bool hostMode = hostContent.IsVisible;
            bool isHome = !hostMode && ReferenceEquals(viewport.Content, pages[0].Page);
            if (webMatte != null) webMatte.IsVisible = isHome && !webMatte.NeedsRetry;
            sidebar.IsVisible = !hostMode && !isHome;
            retryGlass.IsVisible = isHome && webMatte?.CanRetry == true;
            viewport.IsVisible = footer.IsVisible = !hostMode && (!isHome || webMatte?.IsOperational != true);
            SizeRail(panel.Bounds.Width);
        }

        if (webMatte != null) webMatte.StateChanged += UpdateWorkspaceVisibility;

        foreach (var (label, page) in pages)
        {
            if (label != HostRoute) page.Classes.Add("mac-workspace-page");
            var route = new RadioButton
            {
                Classes = { "route", "mac-route", "client-route" },
                Content = label,
                GroupName = "MacWorkspace",
                Tag = Geometry.Parse(label switch
                {
                    "连接" => "M1,2 H15 V11 H1 Z M5,14 H11 M8,11 V14",
                    "画面与输入" => "M2,4 H14 M2,8 H14 M2,12 H14 M6,2 V6 M10,6 V10 M5,10 V14",
                    "我的设备" => "M1,2 H11 V10 H1 Z M4,13 H8 M12,6 H15 V14 H12 Z",
                    HostRoute => "M2,2 H14 V11 H2 Z M5,14 H11 M8,11 V14 M6,6 H10 M8,4 V8",
                    _ => "M8,2 L14,5 V11 L8,14 L2,11 V5 Z M8,6 A2,2 0 1 0 8,10 A2,2 0 1 0 8,6"
                })
            };
            macClientRoutes.Add(label, route);
            if (label == HostRoute)
            {
                macHostRoute = route;
            }
            route.IsCheckedChanged += (_, _) =>
            {
                if (route.IsChecked != true) return;
                bool hostMode = label == HostRoute;
                hostContent.Content = hostMode ? page : null;
                hostContent.IsVisible = hostMode;
                if (!hostMode)
                {
                    viewport.Content = page;
                    viewport.Offset = default;
                    if (ReferenceEquals(page, pages[0].Page) && loaded && !busy)
                        status.Text = MacClientIdleStatus();
                }
                UpdateWorkspaceVisibility();
                if (page.IsLoaded) _ = MacPageMotion.EnterAsync(page, lifetime.Token);
            };
            if (label == HostRoute) nav.Children.Add(new Border
            {
                Height = 1, Background = HostDivider, Margin = new Thickness(8, 6)
            });
            (label == "应用设置" ? tools : nav).Children.Add(route);
            if (ReferenceEquals(page, pages[0].Page)) route.IsChecked = true;
        }

        Grid.SetColumn(viewport, 1);
        panel.Children.Add(viewport);
        Grid.SetColumn(footer, 1);
        Grid.SetRow(footer, 1);
        panel.Children.Add(footer);
        if (webMatte != null)
        {
            Grid.SetColumnSpan(webMatte, 2);
            Grid.SetRowSpan(webMatte, 2);
            panel.Children.Add(webMatte);
            RefreshWebMatte();
        }
        return panel;
    }

    private Control CreateMacClientControls(Button sendFile, Button sendFolder)
    {
        var targetName = new TextBlock { Classes = { "client-target-name" } };
        var targetAddress = new SelectableTextBlock { Classes = { "client-target-address" } };
        var targetStatus = new TextBlock { Classes = { "matte-device-status" }, TextWrapping = TextWrapping.Wrap };
        var targetIdentity = new StackPanel { Spacing = 8, Children = { targetAddress, targetName, targetStatus } };
        var otherDevices = new StackPanel { Spacing = 3 };
        var emptyHint = new TextBlock
        {
            Text = "查找同一网络中的电脑，或手动输入对方的地址或邀请链接。",
            Classes = { "hint" }
        };
        var add = ClientButton("添加电脑", OpenMacAddDevice, primary: true);
        var discover = Action("查找局域网设备", DiscoverHosts);
        discover.Classes.Add("client-secondary");
        var emptyActions = Flow(add, discover);
        var desktop = Action("连接桌面", () => StartMacConnectionAsync("Desktop"), "stream", primary: true);
        desktop.Classes.Add("client-primary");
        connect.Classes.Add("client-primary");
        pair.Content = "授权并连接";
        pair.Classes.Add("client-secondary");
        var showLibrary = ClientButton("打开应用列表", () => { });
        showLibrary.Classes.Add("client-secondary");
        var actionsButton = new Button { Content = "⋯", Classes = { "client-secondary" } };
        AutomationProperties.SetName(actionsButton, "设备操作");
        var primaryActions = Flow(desktop, showLibrary, actionsButton);
        sendFile.Content = "发送文件";
        sendFile.Classes.Add("client-secondary");
        sendFolder.Classes.Add("client-secondary");
        var transfers = Flow(sendFile, sendFolder);
        var transferTray = new Border { Classes = { "client-file-actions" }, Child = transfers };
        liveStreamModeButton.Click += async (_, _) => await OpenActiveStreamModeAsync();

        var target = new Border
        {
            Classes = { "client-target", "matte-device-hero" },
            Child = new DockPanel
            {
                Children =
                {
                    CreateConnectionArtwork(),
                    new StackPanel
                    {
                        VerticalAlignment = VerticalAlignment.Center, Spacing = 16,
                        Children = { targetIdentity, emptyHint, primaryActions, emptyActions, accessNotice }
                    }
                }
            }
        };
        var manageHost = ClientButton("管理本机被控", () =>
        {
            if (macHostRoute is { } route) route.IsChecked = true;
        });
        manageHost.Classes.Add("client-secondary");
        var local = new Border
        {
            Classes = { "client-local-host", "matte-host-entry" },
            Child = new WrapPanel
            {
                ItemSpacing = 10, LineSpacing = 8,
                Children = { manageHost, localHostIndicator, localHostStatus, CreateCommunityStrip() }
            }
        };
        if (IsAppStoreBuild)
        {
            manageHost.IsVisible = false;
            localHostIndicator.IsVisible = false;
            localHostStatus.IsVisible = false;
        }
        localHostStatus.VerticalAlignment = VerticalAlignment.Center;
        var otherHeading = new TextBlock { Classes = { "client-label" }, Text = "其他设备" };
        var deviceList = new Border
        {
            Classes = { "matte-device-group" },
            Child = new StackPanel { Spacing = 7, Children = { otherHeading, otherDevices } }
        };

        var search = new TextBox { Watermark = "搜索应用", MaxLength = 128, MinWidth = 96,
            Classes = { "client-app-search" } };
        AutomationProperties.SetName(search, "搜索应用");
        var all = new RadioButton { Content = "全部", GroupName = "MacClientApps", IsChecked = true,
            Classes = { "route", "client-filter" } };
        var recent = new RadioButton { Content = "最近", GroupName = "MacClientApps",
            Classes = { "route", "client-filter" } };
        var favorites = new RadioButton { Content = "收藏", GroupName = "MacClientApps",
            Classes = { "route", "client-filter" } };
        var toggleFavorite = new Button { Content = "收藏应用", Classes = { "client-secondary" }, IsEnabled = false };
        AutomationProperties.SetAutomationId(toggleFavorite, "ToggleFavoriteApp");
        var appList = new ListBox
        {
            Classes = { "client-app-list" }, MaxHeight = 254,
            ItemTemplate = new FuncDataTemplate<string>((name, _) =>
            {
                var label = new TextBlock { Text = name, VerticalAlignment = VerticalAlignment.Center,
                    TextTrimming = TextTrimming.CharacterEllipsis };
                label.FontWeight = FontWeight.Medium;
                ToolTip.SetTip(label, name);
                var row = new DockPanel { LastChildFill = true };
                var icon = ClientTileIcon(string.Equals(name, "Desktop", StringComparison.OrdinalIgnoreCase)
                    ? "M2,3 H16 V13 H2 Z M5,16 H13 M9,13 V16"
                    : "M2,3 H16 V15 H2 Z M2,6 H16", 30);
                icon.Margin = new Thickness(0, 0, 10, 0);
                row.Children.Add(icon);
                row.Children.Add(label);
                return row;
            })
        };
        AutomationProperties.SetName(appList, "远程应用");
        var appHint = new TextBlock { Classes = { "hint", "client-library-empty" } };
        refreshApps.Classes.Add("client-secondary");
        var filters = new Border
        {
            Classes = { "client-filter-group" },
            Child = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 2, Children = { all, recent, favorites } }
        };
        var libraryToolbar = new Grid { ColumnDefinitions = new ColumnDefinitions("*,Auto"), ColumnSpacing = 10 };
        libraryToolbar.Children.Add(search);
        Grid.SetColumn(filters, 1);
        libraryToolbar.Children.Add(filters);
        var libraryHeading = new DockPanel { LastChildFill = true };
        DockPanel.SetDock(refreshApps, Dock.Right);
        libraryHeading.Children.Add(refreshApps);
        libraryHeading.Children.Add(new TextBlock { Text = "应用库", Classes = { "client-section-title" },
            VerticalAlignment = VerticalAlignment.Center });
        var appStage = new Border
        {
            Classes = { "card", "client-library" },
            Child = new StackPanel { Spacing = 12, Children = { libraryHeading, libraryToolbar, appList, appHint, Flow(connect, pair, toggleFavorite), transferTray } }
        };

        bool updatingList = false;
        bool libraryOpen = false;
        Guid? shownHost = null;
        showLibrary.Click += (_, _) => OpenLibrary(!libraryOpen);

        void OpenLibrary(bool open)
        {
            libraryOpen = open;
            RefreshTarget();
            if (libraryOpen)
            {
                appStage.BringIntoView();
                search.Focus();
                if (apps.Items.Count == 0 && refreshApps.IsEnabled)
                    refreshApps.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
            }
        }

        void RefreshAppList(bool chooseMatch = false)
        {
            if (updatingList) return;
            var selectedHost = hosts.SelectedIndex >= 0 && hosts.SelectedIndex < saved.Count ? saved[hosts.SelectedIndex] : null;
            var matches = apps.Items.OfType<string>()
                .Where(app => app.Contains(search.Text?.Trim() ?? "", StringComparison.OrdinalIgnoreCase) &&
                    (recent.IsChecked != true || selectedHost?.RecentApplications?.Contains(app, StringComparer.Ordinal) == true) &&
                    (favorites.IsChecked != true || selectedHost?.FavoriteApplications?.Contains(app, StringComparer.Ordinal) == true))
                .ToArray();
            updatingList = true;
            try
            {
                if (!appList.Items.OfType<string>().SequenceEqual(matches, StringComparer.Ordinal))
                    appList.ItemsSource = matches;
                if (chooseMatch && (apps.SelectedItem is not string current || !matches.Contains(current, StringComparer.Ordinal)))
                    apps.SelectedItem = matches.FirstOrDefault();
                appList.SelectedItem = apps.SelectedItem;
            }
            finally { updatingList = false; }
            appList.IsVisible = matches.Length != 0;
            appHint.IsVisible = matches.Length == 0;
            var selectedApp = appList.SelectedItem as string;
            toggleFavorite.IsEnabled = selectedHost != null && selectedApp != null;
            toggleFavorite.Content = selectedApp != null &&
                selectedHost?.FavoriteApplications?.Contains(selectedApp, StringComparer.Ordinal) == true
                    ? "取消收藏" : "收藏应用";
            appHint.Text = selectedHost is null ? "添加电脑后可读取该电脑的应用。"
                : selectedHost.AppAuthorizationRequired || apps.Items.Count == 0 ? "授权后，可刷新应用列表。"
                : favorites.IsChecked == true && string.IsNullOrWhiteSpace(search.Text) ? "这台电脑还没有收藏的应用。"
                : "没有符合此筛选的应用。";
        }

        void RefreshTarget()
        {
            var selectedHost = hosts.SelectedIndex >= 0 && hosts.SelectedIndex < saved.Count ? saved[hosts.SelectedIndex] : null;
            bool hasHost = selectedHost is not null;
            bool hasApp = apps.SelectedIndex >= 0;
            if (shownHost != selectedHost?.Id)
            {
                shownHost = selectedHost?.Id;
                libraryOpen = false;
            }
            targetName.Text = selectedHost?.DisplayName ?? "连接第一台电脑";
            targetStatus.Text = selectedHost?.AppAuthorizationRequired == true ? "等待授权"
                : hasApp ? "已保存 · 可直接连接" : "已保存 · 可打开应用或授权";
            targetStatus.IsVisible = hasHost;
            targetAddress.Text = selectedHost?.Address;
            targetAddress.IsVisible = primaryActions.IsVisible = hasHost;
            appStage.IsVisible = hasHost && libraryOpen;
            transferTray.IsVisible = hasHost;
            showLibrary.Content = libraryOpen ? "收起应用列表" : "打开应用列表";
            otherDevices.Children.Clear();
            foreach (var host in saved.Where(host => host.Id != shownHost))
            {
                var button = ClientButton(host.DisplayName, () => hosts.SelectedIndex = saved.FindIndex(item => item.Id == host.Id));
                button.Content = new StackPanel
                {
                    Spacing = 3,
                    Children =
                    {
                        new TextBlock { Text = host.DisplayName, TextWrapping = TextWrapping.Wrap },
                        new TextBlock { Text = host.Address, Classes = { "client-label" }, TextWrapping = TextWrapping.Wrap }
                    }
                };
                AutomationProperties.SetName(button, host.DisplayName);
                button.Classes.AddRange(["client-secondary", "matte-device-row"]);
                ToolTip.SetTip(button, host.Address);
                var menuButton = new Button { Content = "⋯", Classes = { "client-secondary" } };
                AutomationProperties.SetName(menuButton, host.DisplayName + "的设备操作");
                menuButton.Click += (_, _) => CreateMacDeviceMenu(host.Id, OpenLibrary).ShowAt(menuButton);
                var row = new DockPanel { LastChildFill = true, Children = { menuButton, button } };
                DockPanel.SetDock(menuButton, Dock.Right);
                otherDevices.Children.Add(row);
            }
            deviceList.IsVisible = otherDevices.Children.Count > 0;
            connect.IsVisible = hasApp;
            pair.Classes.Set("connect", !hasApp);
            pair.Classes.Set("client-primary", !hasApp);
            pair.Classes.Set("client-secondary", hasApp);
            emptyHint.IsVisible = emptyActions.IsVisible = !hasHost;
            RefreshAppList();
        }

        hosts.SelectionChanged += (_, _) => RefreshTarget();
        hosts.PropertyChanged += (_, change) =>
        {
            if (change.Property == ItemsControl.ItemsSourceProperty) RefreshTarget();
        };
        apps.SelectionChanged += (_, _) => RefreshTarget();
        apps.PropertyChanged += (_, change) =>
        {
            if (change.Property == ItemsControl.ItemsSourceProperty) RefreshAppList();
        };
        search.TextChanged += (_, _) => RefreshAppList(chooseMatch: true);
        all.IsCheckedChanged += (_, _) => { if (all.IsChecked == true) RefreshAppList(chooseMatch: true); };
        recent.IsCheckedChanged += (_, _) => { if (recent.IsChecked == true) RefreshAppList(chooseMatch: true); };
        favorites.IsCheckedChanged += (_, _) => { if (favorites.IsChecked == true) RefreshAppList(chooseMatch: true); };
        toggleFavorite.Click += async (_, _) =>
        {
            if (hosts.SelectedIndex < 0 || appList.SelectedItem is not string application) return;
            Guid hostId = SelectedHost().Id;
            await Run(async () =>
            {
                await ToggleMacAppFavoriteAsync(hostId, application);
                RefreshAppList(chooseMatch: true);
            });
        };
        appList.SelectionChanged += (_, _) =>
        {
            if (!updatingList && appList.SelectedItem is string application) apps.SelectedItem = application;
        };
        actionsButton.Click += (_, _) =>
        {
            if (hosts.SelectedIndex >= 0) CreateMacDeviceMenu(SelectedHost().Id, OpenLibrary).ShowAt(actionsButton);
        };
        refreshMatteHome = RefreshTarget;
        RefreshTarget();

        return new StackPanel { Spacing = 16, Children = { target, deviceList, local, appStage } };
    }

    private async Task ToggleMacAppFavoriteAsync(Guid hostId, string application)
    {
        string[]? updated = null;
        await repository.MutateAsync(hosts => hosts.Select(host =>
        {
            if (host.Id != hostId) return host;
            var previous = host.FavoriteApplications ?? [];
            updated = previous.Contains(application, StringComparer.Ordinal)
                ? previous.Where(name => !string.Equals(name, application, StringComparison.Ordinal)).ToArray()
                : previous.Append(application).Distinct(StringComparer.Ordinal).ToArray();
            return host with { FavoriteApplications = updated };
        }).ToArray(), lifetime.Token);
        int index = saved.FindIndex(host => host.Id == hostId);
        if (index >= 0 && updated != null) saved[index] = saved[index] with { FavoriteApplications = updated };
    }

    private static Control CreateConnectionArtwork()
    {
        var screen = new Border
        {
            Classes = { "matte-monitor" },
            Width = 218, Height = 138,
            Child = WorkspaceMarkIcon(62),
        };
        var stand = new Border { Background = HostControl, Width = 32, Height = 18 };
        var basePlate = new Border { Background = HostRail, BorderBrush = HostDivider,
            BorderThickness = new Thickness(1), CornerRadius = new CornerRadius(5), Width = 94, Height = 9 };
        var artwork = new Viewbox
        {
            Width = 242, Margin = new Thickness(28, 0, 14, 0),
            VerticalAlignment = VerticalAlignment.Center, IsHitTestVisible = false,
            Child = new StackPanel { Children = { screen, stand, basePlate } },
        };
        DockPanel.SetDock(artwork, Dock.Right);
        return artwork;
    }

    private static Border ClientTileIcon(string geometry, double size) => new()
    {
        Classes = { "client-tile-icon" },
        Width = size,
        Height = size,
        HorizontalAlignment = HorizontalAlignment.Left,
        Child = new Avalonia.Controls.Shapes.Path
        {
            Data = Geometry.Parse(geometry),
            Width = size * .5,
            Height = size * .5,
            Stretch = Stretch.Uniform,
            Stroke = HostText,
            StrokeThickness = 1.25,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center
        }
    };

    private Control CreateMacClientSettings(Button keyMappings, Control displays)
    {
        var format = ClientCard("分辨率与高刷档位", Label("分辨率", resolution),
            ClientPresets(resolution, ("720p", "1280x720"), ("1080p", "1920x1080"), ("1440p", "2560x1440"), ("4K", "3840x2160")),
            Label("帧率", fps), ClientPresets(fps, ("30", "30"), ("60", "60"), ("90", "90"), ("120", "120")));
        var encoding = ClientCard("编码与码率", Label("视频编码", codec), Label("码率模式", bitrateMode), Label("码率 Kbps", bitrate));
        var output = ClientCard("窗口与声音", Label("窗口模式", displayMode), Label("声道", audioMode),
            Label("首选主机手柄", hostGamepad), Label("主机麦克风后端", hostMicrophone), keyMappings,
            new TextBlock { Classes = { "hint" }, Text = "串流快捷键：Ctrl+Alt+Shift+Q 退出串流 · Ctrl+Alt+Shift+Z 释放鼠标" });
        var toggles = new WrapPanel { Orientation = Orientation.Horizontal };
        foreach (var toggle in new[] { hdr, yuv444, vsync, framePacing, audioOnHost, muteOnBlur, desktopMouse, multipleGamepads, macClipboard })
        {
            toggle.Classes.Add("client-toggle");
            toggles.Children.Add(toggle);
        }
        var features = ClientCard("串流功能", toggles);
        var advanced = new Expander
        {
            Header = "高级接收器设置",
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Content = new StackPanel
            {
                Spacing = 10,
                Children =
                {
                    sharedRustReceiver,
                    new TextBlock { Classes = { "hint" }, Text = "已验证的 PiuLink 局域网连接优先使用共享 Rust，支持 H.264 或 HEVC SDR 和立体声。" },
                    Label($"{EngineName}路径", engine)
                }
            }
        };
        displays.Classes.Add("client-card");
        return new MacBentoPanel([features, advanced], twoColumnWidth: 560)
        {
            Children = { format, encoding, displays, output, features, advanced }
        };
    }

    private static WrapPanel ClientPresets(ComboBox target, params (string Label, string Value)[] presets)
    {
        var row = new WrapPanel();
        foreach (var (label, value) in presets)
        {
            var chip = ClientButton(label, () => SelectOption(target, value));
            chip.Classes.Add("client-chip");
            void Update() => chip.Classes.Set("selected", OptionValue(target.SelectedItem) == value);
            target.SelectionChanged += (_, _) => Update();
            Update();
            row.Children.Add(chip);
        }
        return row;
    }

    private MenuFlyout CreateMacDeviceMenu(Guid hostId, Action<bool> openLibrary)
    {
        var menu = new MenuFlyout();
        void Item(string label, Action action)
        {
            var item = new MenuItem { Header = label };
            item.Click += (_, _) =>
            {
                var index = saved.FindIndex(host => host.Id == hostId);
                if (index < 0 || busy) return;
                hosts.SelectedIndex = index;
                action();
            };
            menu.Items.Add(item);
        }

        Item("连接桌面", () => _ = Run(() => StartMacConnectionAsync("Desktop"), "stream"));
        Item("打开应用列表", () => openLibrary(true));
        Item("授权并连接", () => _ = Run(AuthorizeHostAsync, "pair"));
        Item("编辑备注", () => _ = Run(EditMacDeviceRemarkAsync));
        Item(PiuLink.Client.Core.Storage.UnlockCredentialStore.HasBoundMac(hostId) ? "锁屏自动解锁密码（已保存）" : "锁屏自动解锁密码",
            () => _ = Run(EditMacUnlockCredentialAsync));
        Item("主机屏幕", () =>
        {
            macClientRoutes["画面与输入"].IsChecked = true;
            _ = Run(RefreshDisplays, "host");
        });
        Item("连接线路管理", () => _ = Run(ShowMacRoutesAsync));
        Item("SSH 终端", () => _ = Run(OpenMacSshAsync));
        Item("发送文件", () => _ = Run(() => OpenClientFileSender()));
        Item("发送唤醒包", () => _ = Run(WakeSelectedHostAsync));
        Item("连接历史", () => ShowMacClientHistoryForDevice(hostId));
        Item("移除电脑", () => _ = Run(RemoveHost));
        return menu;
    }

    private void OpenMacAddDevice()
    {
        var entry = new TextBox { Watermark = address.Watermark, MaxLength = 2048 };
        var alias = new TextBox { Watermark = name.Watermark, MaxLength = 128 };
        var feedback = new TextBlock { Classes = { "hint" }, TextWrapping = TextWrapping.Wrap };
        var dialog = new Window
        {
            Title = "新建连接", Width = 460, SizeToContent = SizeToContent.Height,
            CanResize = false, WindowStartupLocation = WindowStartupLocation.CenterOwner,
        };
        var work = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token);
        var submit = new Button { Content = "继续", IsDefault = true, IsEnabled = false, Classes = { "connect" } };
        var cancel = ClientButton("取消", dialog.Close);
        cancel.IsCancel = true;
        var qr = new Button { Content = "导入邀请二维码", IsEnabled = File.Exists(MacQrReader) };
        var discover = ClientButton("发现附近的电脑", () =>
        {
            dialog.Close();
            _ = Run(DiscoverHosts);
        });
        var history = ClientButton("连接历史", () =>
        {
            dialog.Close();
            ShowMacClientHistory();
        });

        bool dismissed = false;
        bool working = false;
        async Task DoWork(Func<Task> task)
        {
            if (working) return;
            working = true;
            entry.IsEnabled = alias.IsEnabled = submit.IsEnabled = qr.IsEnabled = discover.IsEnabled = history.IsEnabled = false;
            feedback.Text = "";
            try { await task(); }
            catch (OperationCanceledException) when (work.IsCancellationRequested) { }
            catch (Exception error) when (error is not OutOfMemoryException)
            {
                if (!dismissed) feedback.Text = error.Message;
                await LocalLog.WriteAsync("New connection failed: " + error.GetType().Name);
            }
            finally
            {
                working = false;
                if (dismissed) work.Dispose();
                else
                {
                    entry.IsEnabled = alias.IsEnabled = discover.IsEnabled = history.IsEnabled = true;
                    submit.IsEnabled = !string.IsNullOrWhiteSpace(entry.Text);
                    qr.IsEnabled = File.Exists(MacQrReader);
                }
            }
        }

        entry.TextChanged += (_, _) => submit.IsEnabled = !working && !string.IsNullOrWhiteSpace(entry.Text);
        submit.Click += async (_, _) => await DoWork(async () =>
        {
            feedback.Text = "正在连接…";
            await AddHost(entry.Text, alias.Text, false, work.Token);
            dialog.Close();
        });
        qr.Click += async (_, _) => await DoWork(async () =>
        {
            var selected = await dialog.StorageProvider.OpenFilePickerAsync(new FilePickerOpenOptions
            {
                Title = "选择邀请二维码图片", AllowMultiple = false,
                FileTypeFilter = [FilePickerFileTypes.ImageAll],
            });
            if (selected.FirstOrDefault()?.TryGetLocalPath() is { } file)
            {
                entry.Text = await ReadMacInviteQrAsync(file, work.Token);
                entry.Focus();
            }
        });
        dialog.Closed += (_, _) =>
        {
            dismissed = true;
            work.Cancel();
            if (!working) work.Dispose();
        };
        dialog.Opened += (_, _) => entry.Focus();
        dialog.Content = new Border
        {
            Classes = { "card", "dialog" },
            Child = new StackPanel
            {
                Spacing = 12, Children = { new TextBlock { Text = "新建连接", Classes = { "dialog-title" } },
                    Label("邀请链接、IP 或主机名", entry), alias, feedback, Flow(submit, cancel), qr, discover, history }
            }
        };
        _ = ShowMatteDialogAsync(dialog);
    }

    private static string MacQrReader => System.IO.Path.Combine(DesktopPlatform.MacHelpers, "PiuLinkDeviceSigner");

    private static async Task<string> ReadMacInviteQrAsync(string file, CancellationToken token)
    {
        var start = new ProcessStartInfo(MacQrReader) { RedirectStandardOutput = true, UseShellExecute = false };
        start.ArgumentList.Add("--read-invite-qr");
        start.ArgumentList.Add(file);
        using var helper = Process.Start(start) ?? throw new IOException("无法读取二维码。");
        try
        {
            var output = await helper.StandardOutput.ReadToEndAsync(token);
            await helper.WaitForExitAsync(token);
            if (helper.ExitCode == 0 && JsonSerializer.Deserialize<string>(output) is { } result &&
                (PiuLink.Rendezvous.HostInvite.Parse(result) != null || PiuLink.Client.Core.Networking.PresentationInvite.Parse(result) != null))
                return result;
            throw new IOException("图片中没有可用的 PiuLink 邀请二维码。");
        }
        finally
        {
            if (!helper.HasExited) helper.Kill();
        }
    }

    private async Task EditMacDeviceRemarkAsync()
    {
        var host = SelectedHost();
        var dialog = new Window
        {
            Title = "编辑设备备注", Width = 430, SizeToContent = SizeToContent.Height,
            CanResize = false, WindowStartupLocation = WindowStartupLocation.CenterOwner,
        };
        var text = new TextBox { Text = host.Remark, MaxLength = 64, Watermark = host.Name };
        AutomationProperties.SetName(text, "设备备注");
        var save = ClientButton("保存备注", () => dialog.Close(true), primary: true);
        save.IsDefault = true;
        var cancel = ClientButton("取消", () => dialog.Close(false));
        cancel.IsCancel = true;
        dialog.Content = new Border
        {
            Classes = { "dialog" },
            Child = new StackPanel { Spacing = 14, Children =
            {
                new TextBlock { Text = host.Address, Classes = { "dialog-title" } },
                Label("备注（留空恢复原名称）", text), Flow(cancel, save),
            } },
        };
        dialog.Opened += (_, _) => text.Focus();
        if (!await dialog.ShowDialog<bool>(this) || closed) return;
        await SaveMacRemarkAsync(host, text.Text);
    }

    private async Task SaveMacRemarkAsync(HostProfile host, string? entered)
    {
        string? remark = entered?.Trim();
        if (remark is { Length: > 64 }) throw new ArgumentException("设备备注不得超过 64 字。");
        if (string.IsNullOrEmpty(remark)) remark = null;
        if (remark == host.Remark) return;
        var next = saved.Select(item => item.Id == host.Id ? item with { Remark = remark } : item).ToList();
        await repository.SaveAsync(next, lifetime.Token);
        saved = next;
        var currentApps = apps.Items.OfType<string>().ToArray();
        var selectedApp = apps.SelectedItem;
        RenderHosts(host.Id);
        apps.ItemsSource = currentApps;
        apps.SelectedItem = selectedApp;
        status.Text = remark is null ? "已恢复设备原名称。" : "已保存设备备注。";
    }

    private async Task EditMacUnlockCredentialAsync()
    {
        var host = SelectedHost();
        bool hasSaved = PiuLink.Client.Core.Storage.UnlockCredentialStore.HasBoundMac(host.Id);
        var dialog = new Window
        {
            Title = "锁屏自动解锁密码", Width = 440, SizeToContent = SizeToContent.Height,
            CanResize = false, WindowStartupLocation = WindowStartupLocation.CenterOwner,
        };
        var input = new TextBox
        {
            PasswordChar = '•',
            MaxLength = 128,
            Watermark = hasSaved ? "输入新密码以更新（当前已保存）" : "输入 Windows 锁屏 PIN 或密码",
        };
        AutomationProperties.SetName(input, "锁屏自动解锁密码");
        bool clearRequested = false;
        var save = ClientButton("保存密码", () => dialog.Close(true), primary: true);
        save.IsDefault = true;
        var clear = ClientButton("清除密码", () => { clearRequested = true; dialog.Close(true); });
        clear.IsVisible = hasSaved || PiuLink.Client.Core.Storage.UnlockCredentialStore.Has(host.Id);
        var cancel = ClientButton("取消", () => dialog.Close(false));
        cancel.IsCancel = true;
        dialog.Content = new Border
        {
            Classes = { "dialog" },
            Child = new StackPanel { Spacing = 14, Children =
            {
                new TextBlock { Text = host.DisplayName, Classes = { "dialog-title" } },
                new TextBlock
                {
                    Text = hasSaved
                        ? "密码已保存在本机钥匙串。开始串流时，客户端会通过配对的加密连接将密码发送给这台主机，由主机判断是否需要解锁。"
                        : "保存后，每次连接此电脑时都会通过配对的加密连接将 Windows PIN 或登录密码发送给主机，主机在锁屏时使用它解锁。",
                    Classes = { "hint" },
                    TextWrapping = TextWrapping.Wrap,
                },
                Label("Windows 锁屏 PIN 或密码", input),
                Flow(cancel, clear, save),
            } },
        };
        dialog.Opened += (_, _) => input.Focus();
        if (!await dialog.ShowDialog<bool>(this) || closed) return;
        if (clearRequested)
        {
            PiuLink.Client.Core.Storage.UnlockCredentialStore.Remove(host.Id);
            status.Text = "已清除该电脑的锁屏自动解锁密码。";
            return;
        }
        var entered = input.Text ?? string.Empty;
        if (entered.Length == 0) return;
        var endpoint = await ResolveHostAsync(host, lifetime.Token);
        var expected = host.PairedHostId ?? (ActiveInviteLink(host) is { } invite ? PiuLink.Rendezvous.HostInvite.Parse(invite)?.HostId : null)
            ?? await PiuLink.Client.Core.Streaming.GameStreamSessionControl.FindMacPairedHostAsync(endpoint, lifetime.Token);
        if (expected is null) throw new InvalidOperationException("请先配对并确认这台主机，再保存自动解锁密码。");
        using var control = await PiuLink.Client.Core.Streaming.GameStreamSessionControl.ConnectAsync(endpoint, lifetime.Token);
        await control.SaveMacUnlockCredentialAsync(host.Id, expected.Value, entered, lifetime.Token);
        status.Text = "已加密保存锁屏自动解锁密码。";
    }

    private static void SetClientPageHeader(StackPanel page, params Control[] actions)
    {
        var heading = (TextBlock)page.Children[0];
        page.Children.RemoveAt(0);
        heading.Margin = new Thickness(0, 0, 12, 0);
        heading.VerticalAlignment = VerticalAlignment.Center;
        var header = new Grid { ColumnDefinitions = new ColumnDefinitions("*,Auto") };
        var controls = new WrapPanel { VerticalAlignment = VerticalAlignment.Center, HorizontalAlignment = HorizontalAlignment.Right };
        header.Children.Add(heading);
        header.Children.Add(controls);
        Grid.SetColumn(controls, 1);
        foreach (var action in actions)
        {
            action.Margin = new Thickness(6, 0, 0, 0);
            action.Classes.Add("window-header-action");
            controls.Children.Add(action);
        }
        page.Children.Insert(0, header);
    }

    private Button CreateBackToMatteHomeButton() =>
        ClientButton("← 返回简洁主页", () => returnToClientConnection?.Invoke());

    private static Button ClientButton(string title, Action run, bool primary = false)
    {
        var button = new Button { Content = title };
        if (primary) button.Classes.AddRange(["connect", "client-primary"]);
        button.Click += (_, _) => run();
        return button;
    }

    private static Border ClientCard(string title, params Control[] children)
    {
        var card = Card(title, children);
        card.Classes.Add("client-card");
        return card;
    }
}
