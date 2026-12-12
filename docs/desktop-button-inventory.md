# 桌面端按钮与控件索引

按源文件列出声明的操作控件和可识别的程序注册入口。索引是静态盘点，逐项测试状态以 [界面审阅与验收记录](desktop-ui-review.md) 为准。

运行时根据设备和服务动态生成的条目、系统原生选择器和框架模板内部按钮还需在对应环境观察。

## Windows Client

### LogViewerWindow.xaml

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| Button | 刷新 | Click=Refresh_Click |
| Button | 复制 | Click=Copy_Click |
| Button | 打开目录 | Click=OpenFolder_Click |
| Button | 上传连接与崩溃日志 | Click=Upload_Click |
| Button | ClearLogsButton · 清空… | Click=Clear_Click |

[查看源码](../apps/windows-client/rust-client/src/settings/logs.rs)

### MainWindow.DesktopAccess.cs

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| L68 | var once = new Button { Content = "请求主机授权" }; | 程序创建或注册 |
| L69 | var submit = new Button { Content = "使用密码连接", IsDefault = true, IsEnabled = false }; | 程序创建或注册 |
| L71 | var cancel = new Button { Content = "取消", IsCancel = true }; | 程序创建或注册 |
| L86 | once.Click += (_, _) => { requested = true; dialog.DialogResult = true; }; | 程序创建或注册 |
| L87 | submit.Click += (_, _) => dialog.DialogResult = true; | 程序创建或注册 |

[查看源码](../apps/windows-client/rust-client/src/auth_dialog.rs)

### MainWindow.xaml

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| ToggleButton | GroupHeader · {TemplateBinding Header} · {Binding Header, RelativeSource={RelativeSource TemplatedParent}} | 框架行为或程序注册 |
| RadioButton | HomeNav · 远程控制 | Checked=HomeNav_Checked |
| Expander | ControlCategory · 控制设置 | 框架行为或程序注册 |
| RadioButton | DevicesTab · 我的设备 | Checked=SettingsTab_Checked |
| RadioButton | PictureTab · 画面和声音 | Checked=SettingsTab_Checked |
| RadioButton | InputTab · 键盘鼠标与手柄 | Checked=SettingsTab_Checked |
| Expander | ReceiverCategory · 被控设置 | 框架行为或程序注册 |
| RadioButton | AccessTab · 允许连接与配对 | Checked=SettingsTab_Checked |
| RadioButton | ScreenTab · 屏幕与虚拟屏 | Checked=SettingsTab_Checked |
| RadioButton | NetworkTab · 网络与远程唤醒 | Checked=SettingsTab_Checked |
| RadioButton | ServiceTab · 本机服务与诊断 | Checked=SettingsTab_Checked |
| Expander | GeneralCategory · 通用 | 框架行为或程序注册 |
| RadioButton | AppearanceTab · 外观与语言 | Checked=SettingsTab_Checked |
| RadioButton | SupportTab · 帮助与更新 | Checked=SettingsTab_Checked |
| Button | RemoteButton · 连接 | Click=ConnectHome_Click |
| CheckBox | HomePrivacy · 本次使用隐私屏 · 仅在对方的虚拟屏上显示桌面。连接期间物理屏幕停用，断开后恢复。 | 框架行为或程序注册 |
| Button | {Binding} | Click=StartApp_Click |
| Button | ManageAccessButton · 管理连接权限 | Click=OpenLocalAccess_Click |
| Expander | FirstConnectionGuide | Collapsed=Guide_Collapsed |
| Button | GuideEnterAddress | Click=GuideEnterAddress_Click |
| Button | GuideOpenAccess | Click=GuideTablet_Click |
| Button | GuideFromHome | Click=OpenBeginnerGuide_Click |
| Button | {Binding Name, StringFormat=连接 {0}} | Click=ConnectRecent_Click |
| Button | InviteLocal · 发出邀请 | Click=OpenLocalAccess_Click |
| ComboBox | SettingsDevice · 当前设备 | 框架行为或程序注册 |
| ComboBox | ResolutionCombo · 清晰度 | 框架行为或程序注册 |
| ListBox | ResolutionSegments · 清晰度档位 | SelectionChanged=ModeSegment_Changed |
| ComboBox | FpsCombo · 流畅度 | 框架行为或程序注册 |
| ListBox | FpsSegments · 流畅度档位 | SelectionChanged=ModeSegment_Changed |
| ComboBox | AudioConfigCombo · 声音效果 | 框架行为或程序注册 |
| CheckBox | PlayAudioOnHostCheckBox · 两端同时播放声音 | 框架行为或程序注册 |
| CheckBox | MuteOnFocusLossCheckBox · 切到其他窗口时静音 | 框架行为或程序注册 |
| Button | ApplySettingsButton · 应用并重连 | Click=ApplyAndReconnect_Click |
| Expander | DisplayOptions · 显示器与桌面 | 框架行为或程序注册 |
| ComboBox | HostDisplayCombo · 使用哪块屏幕 | 框架行为或程序注册 |
| ComboBox | DisplayScaleCombo · 文字与图标大小 | 框架行为或程序注册 |
| CheckBox | GatherWindowsCheckBox · 将窗口集中到这块屏幕 | 框架行为或程序注册 |
| Button | ResizeDesktopButton · 调整正在使用的远程屏幕 | Click=ResizeDesktop_Click |
| Expander | MorePictureOptions · 网络与更多画面选项 | 框架行为或程序注册 |
| ComboBox | DisplayModeCombo · 窗口模式 | 框架行为或程序注册 |
| ComboBox | CodecCombo · 画面传输方式 | 框架行为或程序注册 |
| CheckBox | AutoBitrateCheckBox · 自动选择网络用量 | 框架行为或程序注册 |
| ComboBox | BitrateCombo · 网络用量 | 框架行为或程序注册 |
| CheckBox | ContentAdaptiveCheckBox · 内容自适应压缩 | 框架行为或程序注册 |
| CheckBox | HdrCheckBox · 高动态范围画面（HDR） | 框架行为或程序注册 |
| CheckBox | Yuv444CheckBox · 让彩色文字更清晰 | 框架行为或程序注册 |
| ComboBox | ColorRangeCombo · 色彩范围 | 框架行为或程序注册 |
| CheckBox | VsyncCheckBox · 减少画面撕裂 | 框架行为或程序注册 |
| CheckBox | FramePacingCheckBox · 减少画面抖动 | 框架行为或程序注册 |
| Button | 管理映射 | Click=KeyboardMappings_Click |
| ComboBox | CaptureSystemKeysCombo · 系统快捷键 | 框架行为或程序注册 |
| CheckBox | DesktopMouseCheckBox · 为桌面操作优化鼠标 | 框架行为或程序注册 |
| CheckBox | MultiControllerCheckBox · 允许多个手柄 | 框架行为或程序注册 |
| CheckBox | BackgroundGamepadCheckBox · 切到其他窗口时仍能使用手柄 | 框架行为或程序注册 |
| CheckBox | SwapGamepadFaceButtonsCheckBox · 交换 A/B 与 X/Y 键 | 框架行为或程序注册 |
| CheckBox | VirtualGamepadEnabledCheckBox · 在画面上显示手柄 | 框架行为或程序注册 |
| ComboBox | GamepadDeadzoneCombo · 忽略摇杆的轻微偏移 | 框架行为或程序注册 |
| ComboBox | ThemeChoice · 颜色模式 | SelectionChanged=AppearanceChoice_Changed |
| ComboBox | LayoutChoice · 设置页布局 | SelectionChanged=AppearanceChoice_Changed |
| Expander | BeginnerGuide | 框架行为或程序注册 |
| Button | UpdateButton · 检查更新 | Click=CheckForUpdate_Click |
| Button | ShowFirstConnectionGuide | Click=ShowGuide_Click |
| Button | 查看运行记录 | Click=ViewLogs_Click |
| Button | 卸载与清理 | Click=Cleanup_Click |
| Expander | 连接遇到问题？ | 框架行为或程序注册 |
| CheckBox | PerformanceOverlayCheckBox · 显示实时性能 | 框架行为或程序注册 |
| Button | DiscoverHostsButton · 发现设备 | Click=DiscoverHosts_Click |
| Button | AddDeviceButton · 添加设备 | Click=ShowAddHost_Click |
| ListBox | HostsList · 选择要管理的电脑 | SelectionChanged=HostsList_SelectionChanged |
| Button | CancelAddHostButton · 取消 | Click=CancelAddHost_Click |
| Button | SaveHostButton · 保存 | Click=SaveHost_Click |
| Button | 添加电脑 | Click=ShowAddHost_Click |
| Button | RefreshHostButton · 刷新 | Click=RefreshHost_Click |
| Button | WakeHostButton · 唤醒 | Click=WakeHost_Click |
| ToggleButton | MoreHostActions · 更多操作 | 框架行为或程序注册 |
| Button | SshHostButton · SSH 终端 | Click=SshHost_Click |
| Button | ToggleVirtualGamepadButton · 虚拟手柄 | Click=ToggleVirtualGamepad_Click |
| Button | 删除 | Click=DeleteHost_Click |
| Button | 模板或运行时标签 | Click=StartApp_Click |
| Button | CancelPreparationButton · 取消连接 | Click=CancelPreparation_Click |
| Button | 断开 | Click=DisconnectStream_Click |
| Button | 隐藏 | Click=HideVirtualGamepad_Click |
| Button | LB | 框架行为或程序注册 |
| Button | LT | Click=ResetLeftTrigger_Click |
| Button | ▲ | 框架行为或程序注册 |
| Button | ◀ | 框架行为或程序注册 |
| Button | ▶ | 框架行为或程序注册 |
| Button | ▼ | 框架行为或程序注册 |
| Button | L3 | 框架行为或程序注册 |
| Button | Back | 框架行为或程序注册 |
| Button | Start | 框架行为或程序注册 |
| Button | 松开扳机 | Click=ResetTriggers_Click |
| Button | RB | 框架行为或程序注册 |
| Button | RT | Click=ResetRightTrigger_Click |
| Button | Y | 框架行为或程序注册 |
| Button | X | 框架行为或程序注册 |
| Button | B | 框架行为或程序注册 |
| Button | A | 框架行为或程序注册 |
| Button | R3 | 框架行为或程序注册 |

[查看源码](../apps/windows-client/rust-client/src/window.rs)

### MainWindow.xaml.cs

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| L1120 | var item = new MenuItem { Header = $"{mode.Width} × {mode.Height}", IsChecked = mode == desktop.Current }; | 程序创建或注册 |
| L1121 | item.Click += async (_, _) => { | 程序创建或注册 |

[查看源码](../apps/windows-client/rust-client/src/window.rs)

## Windows Host

### AccessWindow.xaml

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| Button | Share | Click=Share_Click |
| Button | Stop · 关闭邀请 | Click=Stop_Click |
| Button | Allow · 允许这台设备 | Click=Allow_Click |
| Button | NetworkRequest | Click=NetworkRequest_Click |

[查看源码](../apps/windows-host/src/PiuLink.Host/AccessWindow.xaml)

### InviteDialog.xaml

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| RadioButton | Official · 官方服务 | Checked=ProviderChanged |
| RadioButton | Custom · 自建服务 | Checked=ProviderChanged |
| Hyperlink | DeploymentGuide · 自建服务指南 · 在浏览器中打开 GitHub 部署说明 | RequestNavigate=OpenGuide |
| ListBox | History · 邀请历史 | SelectionChanged=HistorySelected |
| Button | Copy · 复制所选链接 | Click=CopyHistory |
| Button | Clear · 清空历史… | Click=ConfirmClear |
| Button | 保留记录 | Click=KeepHistory |
| Button | 确认清空 | Click=ClearHistory |
| Button | CancelAction · 取消 | 框架行为或程序注册 |
| Button | PrimaryAction | Click=Apply |

[查看源码](../apps/windows-host/src/PiuLink.Host/InviteDialog.xaml)

### InviteDialog.xaml.cs

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| L62 | CancelAction.Click += (_, _) => finish(false); | 程序创建或注册 |

[查看源码](../apps/windows-host/src/PiuLink.Host/InviteDialog.xaml.cs)

### InviteQrWindow.xaml

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| Button | 收起 | 框架行为或程序注册 |

[查看源码](../apps/windows-host/src/PiuLink.Host/InviteQrWindow.xaml)

### LogViewerWindow.xaml

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| Button | Refresh | Click=Refresh_Click |
| Button | Copy | Click=Copy_Click |
| Button | Open folder | Click=OpenFolder_Click |
| Button | 上传连接与崩溃日志 | Click=Upload_Click |
| Button | Clear… | Click=Clear_Click |

[查看源码](../apps/windows-host/src/PiuLink.Host/LogViewerWindow.xaml)

### MainWindow.DeviceAccess.cs

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| L66 | var deny = new System.Windows.Controls.Button { Content = canHide ? "取消" : "拒绝", IsCancel = true }; | 程序创建或注册 |
| L67 | var allow = new System.Windows.Controls.Button { Content = action }; | 程序创建或注册 |
| L80 | allow.Click += (_, _) => { | 程序创建或注册 |
| L85 | var trust = new System.Windows.Controls.Button { | 程序创建或注册 |
| L89 | trust.Click += (_, _) => { | 程序创建或注册 |

[查看源码](../apps/windows-host/src/PiuLink.Host/MainWindow.DeviceAccess.cs)

### MainWindow.DeviceSettings.cs

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| L22 | var reveal = new Button { Content = "查看" }; | 程序创建或注册 |
| L53 | reveal.Click += async (_, _) => { | 程序创建或注册 |
| L62 | var save = new Button { Content = "保存密码", IsEnabled = false }; | 程序创建或注册 |
| L75 | var trust = new Button { Content = "设为信任", IsEnabled = false }; | 程序创建或注册 |
| L76 | var remove = new Button { Content = "移除", IsEnabled = false }; | 程序创建或注册 |
| L77 | var refresh = new Button { Content = "刷新" }; | 程序创建或注册 |
| L121 | refresh.Click += (_, _) => Refresh(); | 程序创建或注册 |
| L122 | save.Click += async (_, _) => | 程序创建或注册 |
| L151 | allowPublic.Click += async (_, _) => | 程序创建或注册 |
| L165 | trust.Click += async (_, _) => | 程序创建或注册 |
| L184 | remove.Click += async (_, _) => | 程序创建或注册 |

[查看源码](../apps/windows-host/src/PiuLink.Host/MainWindow.DeviceSettings.cs)

### MainWindow.SettingsRows.cs

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| L38 | var button = new Button { Content = title }; | 程序创建或注册 |
| L39 | button.Click += handler; | 程序创建或注册 |
| L205 | var qr = new Button { Content = "显示邀请二维码", HorizontalAlignment = System.Windows.HorizontalAlignment.Left, Margin = new Thickness(0, 10, 0, 0) }; | 程序创建或注册 |
| L206 | qr.Click += ShowInviteQr; | 程序创建或注册 |

[查看源码](../apps/windows-host/src/PiuLink.Host/MainWindow.SettingsRows.cs)

### MainWindow.Suite.cs

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| L91 | var remove = new Button { Content = "移除配对", Margin = new Thickness(8, 0, 0, 0), IsEnabled = false }; | 程序创建或注册 |
| L92 | var refresh = new Button { Content = "刷新", Margin = new Thickness(8, 0, 0, 0) }; | 程序创建或注册 |
| L114 | refresh.Click += async (_, _) => { if (section.IsVisible) await Load(); }; | 程序创建或注册 |
| L116 | remove.Click += async (_, _) => { | 程序创建或注册 |

[查看源码](../apps/windows-host/src/PiuLink.Host/MainWindow.Suite.cs)

### MainWindow.TabletGuide.cs

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| L33 | _guideNext.Click += (_,_) => SetTabletStep(_tabletStep == TabletStep.Copy ? TabletStep.Add : TabletStep.Pin); | 程序创建或注册 |
| L34 | _guideSkip.Click += (_,_) => SetTabletStep(TabletStep.Open); | 程序创建或注册 |
| L35 | _guideBack.Click += (_,_) => SetTabletStep(_tabletStep == TabletStep.Pin ? TabletStep.Add : TabletStep.Copy); | 程序创建或注册 |
| L36 | _guideEnd.Click += (_,_) => SetTabletStep(TabletStep.Off); | 程序创建或注册 |

[查看源码](../apps/windows-host/src/PiuLink.Host/MainWindow.TabletGuide.cs)

### MainWindow.xaml

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| RadioButton | OverviewNavButton · {i18n:Loc Nav.Overview} | Checked=OverviewNav_Checked |
| RadioButton | NetworkNavButton · {i18n:Loc Nav.PrivateNetwork} | Checked=NetworkNav_Checked |
| RadioButton | StreamingNavButton · {i18n:Loc Nav.StreamingHost} | Checked=StreamingNav_Checked |
| RadioButton | DisplaysNavButton · {i18n:Loc Nav.Displays} | Checked=DisplaysNav_Checked |
| RadioButton | VirtualDisplayNavButton · {i18n:Loc Nav.VirtualDisplay} | Checked=VirtualDisplayNav_Checked |
| RadioButton | WakeOnLanNavButton · {i18n:Loc Nav.WakeOnLan} | Checked=WakeOnLanNav_Checked |
| RadioButton | AdvancedSettingsNavButton · {i18n:Loc Nav.AdvancedSettings} | Checked=AdvancedSettingsNav_Checked |
| RadioButton | DiagnosticsNavButton · {i18n:Loc Nav.Diagnostics} | Checked=DiagnosticsNav_Checked |
| ComboBox | LanguageSelector · {i18n:Loc Language.Label} | SelectionChanged=LanguageSelector_SelectionChanged |
| Button | 检查更新 | Click=CheckForUpdate_Click |
| Button | RefreshButton · ↻ · {i18n:Loc Toolbar.RefreshDiagnostics} | Click=Refresh_Click |
| Button | CopyButton · Copy connection info | Click=Copy_Click |
| Button | InviteButton · 开启邀请 | Click=Invite_Click |
| Button | InviteSettingsButton · 邀请设置 · 打洞服务与邀请历史 | Click=InviteSettings_Click |
| Button | StopInviteButton · 关闭邀请 | Click=StopInvite_Click |
| Button | PunchApproval | Click=ApprovePunch_Click |
| Button | BrowserAccessButton · 网页访问… | Click=OpenWebAccess |
| Expander | {i18n:Loc Section.Services} | 框架行为或程序注册 |
| Button | TailscaleActionButton · Open Tailscale | Click=OpenTailscale_Click |
| Button | SunshineActionButton · Manage in PiuLink | Click=OpenSunshine_Click |
| Button | View diagnostics | Click=OpenDiagnostics_Click |
| Expander | {i18n:Loc Section.Device} | 框架行为或程序注册 |
| Button | TailscaleSignInButton · Start secure sign-in | Click=SignInTailscale_Click |
| Expander | NetworkSetupSection · {i18n:Loc Section.NetworkSetup} | 框架行为或程序注册 |
| Button | TailscaleDownloadButton · Open official download | Click=DownloadTailscale_Click |
| Button | TailscaleCheckInstallButton · Check installation | Click=CheckTailscaleInstallation_Click |
| Expander | {i18n:Loc Section.NetworkOptions} | 框架行为或程序注册 |
| CheckBox | TailscaleAcceptDnsCheckBox · Use tailnet DNS | 框架行为或程序注册 |
| CheckBox | TailscaleAcceptRoutesCheckBox · Accept subnet routes | 框架行为或程序注册 |
| CheckBox | TailscaleAutoUpdateCheckBox · Install Tailscale updates automatically | 框架行为或程序注册 |
| CheckBox | TailscaleSshCheckBox · Allow Tailscale SSH when policy permits | 框架行为或程序注册 |
| CheckBox | TailscaleWebClientCheckBox · Expose Tailscale's device web client | 框架行为或程序注册 |
| CheckBox | TailscaleShieldsUpCheckBox · Block all incoming Tailscale connections | 框架行为或程序注册 |
| Button | LoadTailscaleSettingsButton · Load settings | Click=LoadTailscaleSettings_Click |
| Button | SaveTailscaleSettingsButton · Save settings | Click=SaveTailscaleSettings_Click |
| Button | DisconnectTailscaleButton · Disconnect | Click=DisconnectTailscale_Click |
| Button | LogoutTailscaleButton · Sign out this device | Click=LogoutTailscale_Click |
| Button | Read GPLv3 | Click=OpenSunshineLicense_Click |
| Button | View source | Click=OpenSunshineSource_Click |
| CheckBox | SunshineInstallConsentCheckBox | Checked=SunshineInstallConsent_Changed, Unchecked=SunshineInstallConsent_Changed |
| Button | SunshineInstallButton · Install Sunshine | Click=InstallSunshine_Click |
| Button | SunshineConnectButton · {i18n:Loc Engine.Setup} | Click=ConnectSunshine_Click |
| Button | SunshineRefreshButton · {i18n:Loc Common.Refresh} | Click=RefreshSunshineControl_Click |
| CheckBox | SessionGuardianCheckBox · Automatically repair retained sessions | Checked=SessionGuardianPreference_Changed, Unchecked=SessionGuardianPreference_Changed |
| Button | EndSunshineSessionButton · End previous session | Click=EndSunshineSession_Click |
| Expander | {i18n:Loc Section.Microphone} | 框架行为或程序注册 |
| Button | InstallMicrophoneDeviceButton · Install virtual microphone | Click=InstallMicrophoneDevice_Click |
| Button | Open Windows sound settings | Click=OpenMicrophoneSettings_Click |
| Expander | {i18n:Loc Section.Terminal} | 框架行为或程序注册 |
| Button | Save account | Click=SaveSshDefaults_Click |
| Button | Install / enable OpenSSH | Click=EnableOpenSsh_Click |
| Button | Stop OpenSSH | Click=DisableOpenSsh_Click |
| Expander | {i18n:Loc Section.Configuration} | 框架行为或程序注册 |
| Button | LoadSunshineConfigurationButton · Load complete configuration | Click=LoadSunshineConfiguration_Click |
| Button | SaveSunshineConfigurationButton · Save and restart Sunshine | Click=SaveSunshineConfiguration_Click |
| CheckBox | ExclusiveDisplayCheckBox · Use only this display while streaming | Checked=ExclusiveDisplay_Changed, Unchecked=ExclusiveDisplay_Changed |
| CheckBox | SmartDisplayCheckBox · Match the virtual display to each client | Checked=SmartDisplayPreference_Changed, Unchecked=SmartDisplayPreference_Changed |
| CheckBox | MoveWindowsToVirtualDisplayCheckBox · Move open app windows to the virtual display | Checked=MoveWindowsPreference_Changed, Unchecked=MoveWindowsPreference_Changed |
| CheckBox | RecoverWindowsWhenDisplayDisappearsCheckBox · Return hidden windows when a display disappears | Checked=RecoverWindowsPreference_Changed, Unchecked=RecoverWindowsPreference_Changed |
| ComboBox | StreamingDisplayComboBox · Streaming display target | 框架行为或程序注册 |
| Button | RetryGatherWindowsButton · 重试移动未集中的窗口 | Click=RetryGatherWindows_Click |
| Button | ApplyDisplaySettingsButton · Save now | Click=ApplyDisplaySettings_Click |
| Button | RefreshDisplaysButton · {i18n:Loc Common.Refresh} | Click=RefreshDisplays_Click |
| Expander | {i18n:Loc Section.Recovery} | 框架行为或程序注册 |
| Button | 修复桌面布局 | Click=RepairDesktop_Click |
| Button | Recover windows | Click=RecoverWindows_Click |
| Button | Virtual display setup | Click=OpenVirtualDisplaySetup_Click |
| Button | CreateVirtualDisplayButton · Create virtual display | Click=CreateVirtualDisplay_Click |
| Button | DisableVirtualDisplayButton · Close virtual display | Click=DisableVirtualDisplay_Click |
| Expander | {i18n:Loc Section.Driver} | 框架行为或程序注册 |
| Button | Open official releases | Click=OpenVddReleases_Click |
| Button | Check again | Click=CheckVirtualDisplay_Click |
| Expander | {i18n:Loc Section.WindowSafety} | 框架行为或程序注册 |
| Button | Open display routing | Click=OpenDisplaysPage_Click |
| Button | {i18n:Loc Common.Refresh} | Click=RefreshWakeOnLan_Click |
| Expander | {i18n:Loc Section.WakeSetup} | 框架行为或程序注册 |
| Button | {i18n:Loc Wake.DeviceManager} | Click=OpenWakeDeviceManager_Click |
| Button | {i18n:Loc Wake.Power} | Click=OpenWakePowerOptions_Click |
| Button | View logs | Click=ViewLogs_Click |
| Button | ExportButton · Export report | Click=Export_Click |

[查看源码](../apps/windows-host/src/PiuLink.Host/MainWindow.xaml)

### MainWindow.xaml.cs

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| L709 | sendItem.Click += (_, _) => Dispatcher.Invoke(() => SendFilesToPhone()); | 程序创建或注册 |
| L714 | openItem.Click += (_, _) => Dispatcher.Invoke(OpenSuiteHome); | 程序创建或注册 |
| L715 | refreshItem.Click += (_, _) => Dispatcher.Invoke(async () => await RefreshAsync()); | 程序创建或注册 |
| L716 | recoverItem.Click += (_, _) => Dispatcher.Invoke(() => RecoverWindows_Click(this, new RoutedEventArgs())); | 程序创建或注册 |
| L717 | logsItem.Click += (_, _) => Dispatcher.Invoke(() => ViewLogs_Click(this, new RoutedEventArgs())); | 程序创建或注册 |
| L718 | autoStartItem.Click += (_, _) => Dispatcher.Invoke(() => UpdateStartupPreference(autoStartItem, silentItem)); | 程序创建或注册 |
| L719 | silentItem.Click += (_, _) => Dispatcher.Invoke(() => UpdateSilentStartupPreference(autoStartItem, silentItem)); | 程序创建或注册 |
| L720 | exitItem.Click += (_, _) => Dispatcher.Invoke(RequestExit); | 程序创建或注册 |
| L790 | var cancel = new System.Windows.Controls.Button { Content = "取消当前文件", IsEnabled = false }; | 程序创建或注册 |
| L793 | cancel.Click += (_, _) => { cancel.IsEnabled = false; sending?.Cancel(); }; | 程序创建或注册 |
| L801 | var button = new System.Windows.Controls.Button { Content = peer.Name, Margin = new Thickness(0, 4, 0, 4), Padding = new Thickness(12) }; | 程序创建或注册 |
| L803 | button.Click += async (_, _) => { | 程序创建或注册 |
| L1165 | button.Click += (_, _) => PageArtwork.Replay(); | 程序创建或注册 |
| L1166 | CopyButton.Click += (_, _) => AddressIcon.Replay(); | 程序创建或注册 |
| L1167 | InviteButton.Click += (_, _) => InvitationIcon.Replay(); | 程序创建或注册 |
| L1168 | BrowserAccessButton.Click += (_, _) => BrowserIcon.Replay(); | 程序创建或注册 |
| L1281 | var copyButton = new System.Windows.Controls.Button | 程序创建或注册 |
| L1291 | copyButton.Click += CopyWakeMac_Click; | 程序创建或注册 |

[查看源码](../apps/windows-host/src/PiuLink.Host/MainWindow.xaml.cs)

### WebAccessWindow.xaml

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| CheckBox | PresentationMode · 远程演示（默认仅观看） | 框架行为或程序注册 |
| Button | VoiceButton · 加入通话 | Click=ToggleVoice |
| Button | RevokeButton · 收回控制权 | Click=RevokeControl |
| Button | 发送 | Click=SendChat |
| Button | StopButton · 关闭网页访问 | Click=StopWeb |
| Button | DenyButton · 拒绝 | Click=Decide |
| Button | StartButton · 开启网页访问 | Click=StartWeb |
| Button | CopyButton · 复制网页链接 | Click=CopyWeb |
| Button | AllowButton · 允许控制 | Click=Decide |

[查看源码](../apps/windows-host/src/PiuLink.Host/WebAccessWindow.xaml)

## macOS / Linux Client

### LinuxFileSendWindow.cs

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| L68 | refresh.Click += async (_, _) => await Run(LoadDevices); | 程序创建或注册 |
| L69 | send.Click += async (_, _) => await Run(SendFiles); | 程序创建或注册 |
| L70 | cancel.Click += (_, _) => { cancel.IsEnabled = false; operation?.Cancel(); }; | 程序创建或注册 |
| L71 | discard.Click += (_, _) => { batch = null; ClearReport(); UpdateControls(); }; | 程序创建或注册 |

[查看源码](../apps/macos-client/src/PiuLink.Mac/LinuxFileSendWindow.cs)

### MainWindow.cs

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| L100 | var updateButton = new Button { Content = "检查更新" }; | 程序创建或注册 |
| L102 | var chooseBase = new Button { Content = "选择旧安装包", IsVisible = false }; | 程序创建或注册 |
| L104 | chooseBase.Click += async (_, _) => { | 程序创建或注册 |
| L119 | updateButton.Click += async (_, _) => { | 程序创建或注册 |
| L151 | var keyMappingsButton = new Button { Content = "键盘按键映射" }; | 程序创建或注册 |
| L152 | keyMappingsButton.Click += async (_, _) => | 程序创建或注册 |
| L160 | var fileButton = new Button { Content = "发送文件" }; | 程序创建或注册 |
| L168 | fileButton.Click += (_, _) => | 程序创建或注册 |
| L265 | var item = new RadioButton { Classes = { "route" }, Content = label, GroupName = "Workspace", | 程序创建或注册 |
| L344 | var button = new Button { Content = text, MinHeight = 40 }; | 程序创建或注册 |
| L346 | button.Click += async (_, _) => await Run(action, stage); | 程序创建或注册 |
| L373 | var close = new Button { Content = "关闭", IsDefault = true, IsCancel = true }; | 程序创建或注册 |
| L374 | close.Click += (_, _) => dialog.Close(); | 程序创建或注册 |
| L465 | var cancel = new Button { Content = "取消", IsCancel = true, IsDefault = true }; | 程序创建或注册 |
| L466 | var proceed = new Button { Content = action, Classes = { "connect" } }; | 程序创建或注册 |
| L467 | cancel.Click += (_, _) => dialog.Close(false); | 程序创建或注册 |
| L468 | proceed.Click += (_, _) => dialog.Close(true); | 程序创建或注册 |
| L489 | var submit = new Button { Content = "使用密码", IsEnabled = false, Classes = { "connect" } }; | 程序创建或注册 |
| L490 | var once = new Button { Content = "请求主机授权" }; | 程序创建或注册 |
| L491 | var cancel = new Button { Content = "取消", IsCancel = true }; | 程序创建或注册 |
| L493 | submit.Click += (_, _) => dialog.Close(1); | 程序创建或注册 |
| L494 | once.Click += (_, _) => dialog.Close(2); | 程序创建或注册 |
| L495 | cancel.Click += (_, _) => dialog.Close(0); | 程序创建或注册 |
| L728 | var refresh = new Button { Content = "刷新" }; | 程序创建或注册 |
| L729 | refresh.Click += (_, _) => text.Text = LocalLog.ReadAll(); | 程序创建或注册 |
| L730 | var upload = new Button { Content = "上传连接与崩溃日志" }; | 程序创建或注册 |
| L732 | upload.Click += async (_, _) => { if (window != null) await ShowDiagnosticUpload(window); }; | 程序创建或注册 |
| L733 | var clear = new Button { Content = "清空日志…" }; | 程序创建或注册 |
| L734 | clear.Click += async (_, _) => | 程序创建或注册 |
| L766 | var cancel = new Button { Content = "取消", IsCancel = true }; | 程序创建或注册 |
| L767 | var send = new Button { Content = "上传" }; | 程序创建或注册 |
| L792 | cancel.Click += (_, _) => dialog.Close(); | 程序创建或注册 |
| L793 | send.Click += async (_, _) => | 程序创建或注册 |

[查看源码](../apps/macos-client/src/PiuLink.Mac/MainWindow.cs)

## 桌面共享组件

### Navigation.xaml

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| ToggleButton | SectionToggle · {TemplateBinding Header} | 框架行为或程序注册 |

[查看源码](../packages/windows-ui/Artwork/Navigation.xaml)

### SettingLabel.xaml

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| Button | Help · {Binding Title, ElementName=LabelRoot, StringFormat={}{0}的说明} | Click=OpenHelp |

[查看源码](../packages/windows-ui/Artwork/SettingLabel.xaml)

### DesktopDialog.cs

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| L75 | var dismiss = new Button { Content = "取消", IsCancel = true, IsDefault = defaultResult != accept, MinWidth = 84, Margin = new Thickness(0, 0, 8, 0) }; | 程序创建或注册 |
| L79 | var proceed = new Button | 程序创建或注册 |
| L87 | proceed.Click += (_, _) => | 程序创建或注册 |

[查看源码](../packages/windows-ui/DesktopDialog.cs)

### PiuLinkTheme.xaml

| 控件或行号 | 标签、构造或注册 | 绑定 |
| --- | --- | --- |
| ToggleButton | HitArea | 框架行为或程序注册 |
| RepeatButton | 模板或运行时标签 | Command=ScrollBar.PageLeftCommand |
| RepeatButton | 模板或运行时标签 | Command=ScrollBar.PageRightCommand |
| RepeatButton | 模板或运行时标签 | Command=ScrollBar.PageUpCommand |
| RepeatButton | 模板或运行时标签 | Command=ScrollBar.PageDownCommand |

[查看源码](../packages/windows-ui/PiuLinkTheme.xaml)

## 其他端

- iOS 通过固定上游版本和项目补丁组装。具体入口见 [iOS 界面审阅](../apps/ios-client/UI-REVIEW.md)。
- Linux Host 使用 CLI 和 systemd。命令和配置入口见 [Linux Host 使用说明](../apps/linux-host/README.md)。
