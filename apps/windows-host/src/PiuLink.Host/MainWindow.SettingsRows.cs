using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Data;
using Button = System.Windows.Controls.Button;
using CheckBox = System.Windows.Controls.CheckBox;
using Control = System.Windows.Controls.Control;
using Orientation = System.Windows.Controls.Orientation;
using Panel = System.Windows.Controls.Panel;
using TextBox = System.Windows.Controls.TextBox;

using PiuLink.Host.Services;

namespace PiuLink.Host;

public partial class MainWindow
{
    // Reuse each live control so its handlers, enabled state and saved values follow the service.
    private static T Inline<T>(T control) where T : FrameworkElement
    {
        switch (control.Parent) {
            case Panel panel: panel.Children.Remove(control); break;
            case Decorator border: border.Child = null; break;
            case ContentControl owner: owner.Content = null; break;
        }
        control.Margin = new Thickness(0);
        if (control is Button button) {
            button.MinHeight = 28;
            button.Padding = new Thickness(10, 3, 10, 3);
        }
        if (control is TextBlock text) {
            text.TextWrapping = TextWrapping.Wrap;
            text.SetResourceReference(TextBlock.ForegroundProperty, "MutedBrush");
            text.FontSize = 12;
        }
        return control;
    }

    private static Button ActionButton(string title, RoutedEventHandler handler)
    {
        var button = new Button { Content = title };
        button.Click += handler;
        return button;
    }

    private static FrameworkElement Row(string title, FrameworkElement value, params FrameworkElement[] details)
    {
        var grid = new Grid { MinHeight = 40, Margin = new Thickness(0, 7, 0, 7) };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1.05, GridUnitType.Star) });
        var labels = new StackPanel { VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 2, 14, 2) };
        labels.Children.Add(new SettingLabel { Title = title, Explanation = HelpFor(value is CheckBox { Name.Length: > 0 } box ? box.Name : title) });
        foreach (var detail in details) {
            Inline(detail);
            detail.Margin = new Thickness(0, 3, 0, 0);
            labels.Children.Add(detail);
        }
        grid.Children.Add(labels);
        Inline(value);
        value.HorizontalAlignment = System.Windows.HorizontalAlignment.Left;
        value.VerticalAlignment = VerticalAlignment.Center;
        if (value is TextBox or System.Windows.Controls.Primitives.Selector) {
            value.HorizontalAlignment = System.Windows.HorizontalAlignment.Stretch;
            value.Width = double.NaN;
            value.MinHeight = 28;
        }
        if (value is TextBox or System.Windows.Controls.Primitives.Selector) AutomationProperties.SetName(value, title);
        Grid.SetColumn(value, 1);
        grid.Children.Add(value);
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        grid.SizeChanged += (_, args) =>
        {
            if (!args.WidthChanged) return;
            bool narrow = args.NewSize.Width < 460;
            Grid.SetColumnSpan(labels, narrow ? 2 : 1);
            Grid.SetColumn(value, narrow ? 0 : 1);
            Grid.SetColumnSpan(value, narrow ? 2 : 1);
            Grid.SetRow(value, narrow ? 1 : 0);
            value.Margin = narrow ? new Thickness(0, 6, 0, 0) : new Thickness(0);
        };
        return grid;
    }

    private static FrameworkElement ToggleRow(CheckBox check)
    {
        string label = check.Content?.ToString() ?? "";
        check.ClearValue(StyleProperty);
        check.ContentTemplate = new DataTemplate();
        var row = (Grid)Row(label, check);
        var left = (StackPanel)row.Children[0];
        ((SettingLabel)left.Children[0]).SetBinding(SettingLabel.TitleProperty, new System.Windows.Data.Binding("Content") { Source = check });
        return row;
    }

    private static string HelpFor(string key) => key switch {
        "连接邀请" => "在需要连接的设备上打开邀请链接，按提示完成身份验证。",
        "连接密码" => "对方可输入密码，或由你仅允许本次连接。请勿向陌生人提供密码。",
        "公网直连" => "允许设备通过公网直接连接这台电脑。更改此设置需要在本机验证身份。",
        "设备信任" => "设为信任后，该设备可免密连接。取消信任后，下次连接需要输入密码或由主机确认。",
        "邀请设置与历史" => "可以查看以前的邀请，也可以选择用哪台服务器发送邀请。",
        "网页访问" => "邀请对方用浏览器观看演示或临时操作桌面。生成链接后，由你核对请求并同意。",
        "设备" => "选择已经配对过的设备，查看或管理它的连接资格。",
        "管理配对" => "刷新会重新读取列表。移除选中的设备后，它下次连接需要重新配对。",
        "本机显示器" => "刷新这台电脑检测到的屏幕。新接显示器还没出现在列表里时可以点刷新。",
        "已连接的屏幕" => "列出可用屏幕及分辨率，帮助你判断远端该选哪一块。",
        "远端正在使用的屏幕" => "显示连接设备选中的桌面。想换屏，在发起远控的那台设备上选择。",
        "恢复桌面布局" => "断开远控后，如果屏幕的位置或启用状态不对，可以尝试恢复连接前的桌面。",
        "找回屏幕外的窗口" => "把留在已拔掉或已关闭屏幕上的窗口移回可见区域。",
        "驱动状态" => "重新检查这台电脑能否使用虚拟屏。才装好显示驱动时可以点这里。",
        "虚拟屏幕" => "创建一个供远程连接使用的独立桌面。关闭前先保存放在这块屏幕上的工作。",
        "获取显示驱动" => "打开虚拟屏驱动的下载页。只使用已有实体屏幕时通常用不到。",
        "远程唤醒" => "检查网卡能否接收唤醒信号。想从别的设备叫醒睡眠中的电脑时，先看这里。",
        "网卡唤醒权限" => "打开 Windows 设备管理器，检查网卡是否被允许唤醒这台电脑。",
        "系统电源设置" => "打开 Windows 的电源选项。电脑进入睡眠后叫不醒时，可在这里检查电源设置。",
        "网络状态" => "显示专用网络是否就绪。离开家后通过这条网络连接时，两端都需要在线。",
        "本机网络地址" => "显示这台电脑在专用网络里的地址，其他已加入同一网络的设备可以用它连接。",
        "连接账号" => "登录专用网络后，可以从同一网络里的设备访问这台电脑。",
        "安装网络组件" => "准备使用专用网络时先安装，装好后点检查。在同一个 Wi-Fi 内直接连接通常用不到。",
        "TailscaleAcceptDnsCheckBox" => "允许专用网络帮你把电脑名称转换成地址，连接时可以少记一串数字。",
        "TailscaleAcceptRoutesCheckBox" => "允许通过专用网络访问另一处局域网里的设备。只有网络管理员配置了相应路线才有效。",
        "TailscaleAutoUpdateCheckBox" => "让专用网络组件自行更新，便于获得连接修复。组件更新时连接可能短暂中断。",
        "TailscaleSshCheckBox" => "按专用网络的权限规则开放命令行登录，只有需要远程终端时才用得到。",
        "TailscaleWebClientCheckBox" => "允许符合权限的设备打开网络组件的网页管理界面。",
        "TailscaleShieldsUpCheckBox" => "阻止从专用网络主动连入这台电脑。打开后，使用这条路线的远控也可能连不上。",
        "网络选项" => "读取会显示网络组件当前使用的值；修改后点保存才会应用。",
        "断开或退出账号" => "断开后无法经这条专用网络远控。退出账号后，下次还需要重新登录。",
        "诊断结果" => "查看最近一次本机检查的总体结果，连接失败时可以先从这里判断问题在哪一端。",
        "专用网络" => "检查用于跨网络访问的软件能否工作。只用同一 Wi-Fi 时，它离线也可能照常连接。",
        "远程服务" => "检查负责发送桌面画面的服务。服务不可用时，对方无法开始远控。",
        "本地连接" => "检查 PiuLink 能否与这台电脑上的远程服务通信，方便定位连接启动失败的原因。",
        "防火墙" => "检查 Windows 是否允许接收远程连接。设备能发现电脑却连不上时，这项值得看。",
        "图形设备" => "检查本机识别到的显卡，有助于排查黑屏或画面处理异常。",
        "运行日志" => "在本窗口展开最近的运行记录，用来查看哪一步连接失败。",
        "诊断报告" => "把当前检查结果保存到本地文件，需要别人帮忙排查时可以自行分享。",
        "连接地址" => "复制可用于连接这台电脑的信息，适合在另一台设备上手动添加。",
        "电脑" => "显示当前被控制的电脑，方便多台设备之间区分。",
        "系统" => "显示本机 Windows 和处理器信息，排查兼容问题时会用到。",
        "显卡" => "显示本机用于处理画面的图形硬件，排查画面卡顿或黑屏时可查看。",
        "管理连接" => "建立或刷新本机管理连接，以便读取屏幕、配对和会话状态。",
        "可用应用" => "显示对方连接后可以启动的桌面或应用数量。",
        "已配对设备数" => "显示已获准连接的设备数量，具体设备可在「允许连接与配对」里查看。",
        "当前会话" => "显示这台电脑是否正在被远程使用，避免在别人操作时重启服务。",
        "SessionGuardianCheckBox" => "连接异常结束后，自动检查并尝试清理残留会话，便于下一次重新连上。",
        "麦克风驱动" => "安装后，支持的远程设备可以把自己的麦克风声音送到这台电脑。",
        "系统声音" => "打开 Windows 声音设置，选择程序实际使用的麦克风和扬声器。",
        "Windows 用户名" => "远程终端用这个 Windows 账号登录，与屏幕远控的配对分开管理。",
        "终端端口" => "远程终端连接时使用的端口。修改后，连接方也要填写相同的端口。",
        "终端账号" => "把当前填写的用户名和端口保存给后续终端连接使用。",
        "终端服务" => "启用后，可在获得授权的设备上操作这台电脑的命令行。停止后，终端会无法连接。",
        "服务配置文件" => "读取当前远程服务的完整配置。一般的画面和输入调整可以直接在上面的设置里完成。",
        "应用配置" => "保存编辑后的配置并重启服务，正在使用这台电脑的远程连接可能中断。",
        _ => throw new ArgumentOutOfRangeException(nameof(key), key, "Missing setting explanation")
    };

    private static FrameworkElement Heading(string text)
    {
        var heading = new TextBlock { Text = text, FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 28, 0, 8) };
        heading.SetResourceReference(TextBlock.ForegroundProperty, "TextBrush");
        return heading;
    }

    private static FrameworkElement Buttons(params Button[] items)
    {
        var panel = new WrapPanel { HorizontalAlignment = System.Windows.HorizontalAlignment.Left };
        foreach (var button in items) {
            panel.Children.Add(Inline(button));
            button.Margin = new Thickness(0, 2, 6, 2);
        }
        return panel;
    }

    private static Expander Disclosure(HostSymbol icon, StackPanel body)
    {
        var expander = new Expander { Content = body, Tag = icon, Margin = new Thickness(0, 8, 0, 0),
            Background = System.Windows.Media.Brushes.Transparent, BorderBrush = System.Windows.Media.Brushes.Transparent };
        expander.SetResourceReference(StyleProperty, "HostSection");
        return expander;
    }

    private static Border Group(string title, params FrameworkElement[] rows)
    {
        var heading = new TextBlock { Text = title, FontSize = 15, FontWeight = FontWeights.SemiBold,
            Margin = new Thickness(0, 8, 10, 4), VerticalAlignment = VerticalAlignment.Top, TextWrapping = TextWrapping.Wrap };
        heading.SetResourceReference(TextBlock.ForegroundProperty, "TextBrush");
        heading.SetResourceReference(DockPanel.DockProperty, "LocalGroupDock");
        heading.SetResourceReference(WidthProperty, "LocalGroupWidth");
        var panel = new DockPanel();
        panel.Children.Add(heading);
        panel.Children.Add(Stack(rows));
        var group = new Border { Child = panel, BorderThickness = new Thickness(0, 1, 0, 0),
            Margin = new Thickness(0, 12, 0, 0), Padding = new Thickness(0, 8, 0, 2) };
        group.SetResourceReference(Border.BorderBrushProperty, "DividerBrush");
        return group;
    }

    private FrameworkElement BuildSharingOverview()
    {
        var invite = Inline(InviteButton);
        // The connection form above owns the page's primary action.
        invite.ClearValue(StyleProperty);
        var qr = ActionButton("显示邀请二维码", ShowInviteQr);
        AutomationProperties.SetHelpText(qr, "在手机或平板的 PiuLink 中扫码连接。");
        var identity = ActionButton("本机 IP 与标识", (_, _) =>
        {
            if (_desktop is not PiuLink.Desktop.ISuiteNavigation navigation || _identityFields is not { } fields) return;
            navigation.OpenSection("Access");
            fields.Dispatcher.BeginInvoke(System.Windows.Threading.DispatcherPriority.Loaded, new Action(() =>
            {
                if (!fields.IsVisible) return;
                fields.Focus();
                fields.BringIntoView();
            }));
        });
        var actions = Buttons(invite, qr, identity);
        foreach (var button in new[] { invite, qr, identity })
        {
            button.MinHeight = 36;
            button.Padding = new Thickness(14, 5, 14, 5);
            button.Margin = new Thickness(0, 2, 8, 2);
        }
        var status = Inline(InviteStatus);
        status.Margin = new Thickness(0, 6, 0, 0);
        AutomationProperties.SetLiveSetting(status, AutomationLiveSetting.Polite);
        _guideInviteTarget.Child = Stack(actions, status, Inline(InviteLinkFallback));
        return _guideInviteTarget;
    }

    private void BuildSections()
    {
        _sections["Startup"] = Inline(StartupOptions);
        var languageList = Inline(LanguageSelector);
        BindingOperations.ClearBinding(languageList, VisibilityProperty);
        languageList.Visibility = Visibility.Visible;
        _sections["Language"] = languageList;
        var deviceAccess = DeviceAccessRequested();
        var connectionActions = Row("邀请设置与历史", Buttons(InviteSettingsButton, StopInviteButton));
        var connectionOptions = Disclosure(HostSymbol.Configuration, deviceAccess
            ? Stack(connectionActions, _inviteOptions)
            : Stack(connectionActions, _inviteOptions, Row("网页访问", BrowserAccessButton), _browserOptions));
        connectionOptions.Header = "更多连接选项";
        if (StoreDistribution.IsStore) connectionOptions.Visibility = Visibility.Collapsed;

        if (!deviceAccess) _guideInviteTarget.Child = Row("连接邀请", InviteButton, InviteStatus);
        _sections["Access"] = deviceAccess
            ? BuildSharingOverview()
            : Stack(BuildTabletGuide(), _guideInviteTarget, Inline(PunchApproval), Inline(InviteLinkFallback),
                PairedDevicesSection(), connectionOptions);

        if (deviceAccess)
        {
            var deviceSettings = BuildDeviceAccessSettings();
            _sections["AccessOptions"] = Stack(deviceSettings, connectionOptions);
        }

        var recovery = Disclosure(HostSymbol.Recovery, Stack(
            Row("恢复桌面布局", ActionButton("修复", RepairDesktop_Click)),
            Row("找回屏幕外的窗口", ActionButton("找回", RecoverWindows_Click)),
            Inline(GatherWindowsStatus), Inline(RetryGatherWindowsButton)));
        recovery.Header = "桌面与窗口";
        var virtualScreen = Disclosure(HostSymbol.VirtualDisplay, Stack(
            Row("驱动状态", ActionButton("重新检测", CheckVirtualDisplay_Click), VirtualDisplayManagerStatusText),
            Row("虚拟屏幕", Buttons(CreateVirtualDisplayButton, DisableVirtualDisplayButton), VirtualDisplayActionStatusText),
            Row("获取显示驱动", ActionButton("打开下载页", OpenVddReleases_Click)), Inline(VddStatusText)));
        virtualScreen.Header = "虚拟显示器";
        _sections["Screen"] = Stack(
            Row("本机显示器", RefreshDisplaysButton, DisplayInventoryStatusDetail),
            Group("屏幕", Inline(InventoryDisplayList)),
            Group("远程连接", Row("远端正在使用的屏幕", SelectedDisplayDetailText), Inline(DisplayApplyStatusText)),
            recovery, virtualScreen);
        var networkOptions = Disclosure(HostSymbol.Configuration, Stack(
            Row("安装网络组件", Buttons(TailscaleDownloadButton, TailscaleCheckInstallButton), TailscaleInstallStepStatus),
            ToggleRow(TailscaleAcceptDnsCheckBox), ToggleRow(TailscaleAcceptRoutesCheckBox), ToggleRow(TailscaleAutoUpdateCheckBox),
            ToggleRow(TailscaleSshCheckBox), ToggleRow(TailscaleWebClientCheckBox), ToggleRow(TailscaleShieldsUpCheckBox),
            Row("网络选项", Buttons(LoadTailscaleSettingsButton, SaveTailscaleSettingsButton), TailscaleSettingsStatusText),
            Row("断开或退出账号", Buttons(DisconnectTailscaleButton, LogoutTailscaleButton))));
        BindMessage(networkOptions, HeaderedContentControl.HeaderProperty, "Wake.MoreNetworkSettings");
        _sections["Network"] = Stack(
            Row("远程唤醒", ActionButton("刷新", RefreshWakeOnLan_Click), WakeOnLanStatusTitle, WakeOnLanStatusDetail),
            Inline(WakeOnLanAdapterList),
            Group("唤醒设置", Row("网卡唤醒权限", ActionButton("设备管理器", OpenWakeDeviceManager_Click)),
                Row("系统电源设置", ActionButton("电源选项", OpenWakePowerOptions_Click))),
            Group("专用网络", Row("网络状态", TailscaleGuideStatusText, TailscaleGuideStatusDetail),
                Row("本机网络地址", TailscaleGuideAddressText), Row("连接账号", TailscaleSignInButton, TailscaleSignInStatusText)),
            networkOptions);
        var editor = Inline(SunshineConfigurationEditor);
        editor.MaxHeight = 180;
        var guardian = ToggleRow(SessionGuardianCheckBox);
        var reportDetails = Disclosure(HostSymbol.Diagnostics, Stack(
            Row("诊断结果", DiagnosticsOverallStatus, DiagnosticsCheckedAt),
            Row("专用网络", DiagnosticsTailscaleStatus, DiagnosticsTailscaleDetail),
            Row("远程服务", DiagnosticsSunshineStatus, DiagnosticsSunshineDetail),
            Row("本地连接", DiagnosticsEndpointStatus, DiagnosticsEndpointDetail),
            Row("防火墙", DiagnosticsFirewallStatus, DiagnosticsFirewallDetail),
            Row("图形设备", DiagnosticsGpuStatus, DiagnosticsGpuDetail)));
        reportDetails.Header = "网络与硬件详情";
        var management = Disclosure(HostSymbol.Configuration, Stack(
            Row("连接地址", CopyButton, ConnectionText), Row("电脑", DeviceText), Row("系统", SystemText),
            Row("管理连接", Buttons(SunshineConnectButton, SunshineRefreshButton), SunshineControlStatusText),
            Row("可用应用", SunshineAppsCountText), Row("已配对设备数", SunshineClientsCountText),
            Row("当前会话", SunshineSessionStateText, SunshineSessionStatusText), guardian,
            Inline(SessionGuardianStatusText), Inline(EndSunshineSessionButton), Inline(SunshineInstallCard)));
        management.Header = "本机管理";
        var microphone = Disclosure(HostSymbol.Microphone, Stack(
            Row("麦克风驱动", InstallMicrophoneDeviceButton, MicrophoneDeviceStatus),
            Row("USB/IP 麦克风与 DualSense", ActionButton("重新检测", async (_, _) => await RefreshUsbInputDevicesAsync()), UsbInputDeviceStatus),
            Row("系统声音", ActionButton("声音设置", OpenMicrophoneSettings_Click))));
        microphone.Header = "远程麦克风与手柄";
        var terminal = Disclosure(HostSymbol.Terminal, Stack(
            Row("Windows 用户名", SshUsernameBox), Row("终端端口", SshPortBox),
            Row("终端账号", ActionButton("保存", SaveSshDefaults_Click)),
            Row("终端服务", Buttons(ActionButton("启用", EnableOpenSsh_Click), ActionButton("停止", DisableOpenSsh_Click)), SshTerminalStatusText)));
        terminal.Header = "远程终端";
        var configuration = Disclosure(HostSymbol.Configuration, Stack(
            Row("服务配置文件", LoadSunshineConfigurationButton), editor,
            Row("应用配置", SaveSunshineConfigurationButton, SunshineConfigurationStatusText)));
        configuration.Header = "高级配置";
        _sections["Service"] = Stack(Inline(LocalHostDiagnosticsPanel), _serviceLogs, reportDetails,
            management, microphone, terminal, configuration);
    }
}
