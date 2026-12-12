using System.Diagnostics;
using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Media;
using System.Windows.Media.Effects;
using System.Windows.Media.Imaging;
using PiuLink.Desktop;
using PiuLink.Host.Core.Sunshine;
using PiuLink.Host.Localization;
using PiuLink.Host.Services;
using PiuLink.Rendezvous;
using Button = System.Windows.Controls.Button;
using Color = System.Windows.Media.Color;
using FontFamily = System.Windows.Media.FontFamily;
using HorizontalAlignment = System.Windows.HorizontalAlignment;
using Orientation = System.Windows.Controls.Orientation;
using Point = System.Windows.Point;
using VerticalAlignment = System.Windows.VerticalAlignment;

namespace PiuLink.Host;

public partial class MainWindow
{
    private TrayFlyoutWindow? _trayFlyout;
    private bool _pairedDevicesLoading;

    internal sealed record AuthorizedDeviceEntry(
        string Id,
        string Name,
        string Badge,
        string Subtitle,
        bool IsDeviceAccessRecord,
        bool IsEnginePairing);

    private int? _knownAuthorizedDeviceCount;
    private bool _syncingBentoTiles;
    private bool _syncingInviteToggle;

    private void InitializeUiEnhancements()
    {
        ApplyRustHostPresentation();
        UpdateCaptionState();
        RenderDisplayTopologyVisual(null);
        UpdateHeroConnectionClarity();

        if (MatteHostNameText is not null)
        {
            MatteHostNameText.Text = Environment.MachineName;
        }
        if (MatteVersionFooterText is not null)
        {
            var version = typeof(MainWindow).Assembly.GetName().Version?.ToString(3) ?? "0.0.0";
            MatteVersionFooterText.Text = $"ATIPiu Labs · v{version}";
        }

        AutoStartCheck.Checked += (_, _) => SyncHomeBentoTiles();
        AutoStartCheck.Unchecked += (_, _) => SyncHomeBentoTiles();
        AutoStartCheck.Click += (_, _) => SyncHomeBentoTiles();
        SilentStartCheck.Checked += (_, _) => SyncHomeBentoTiles();
        SilentStartCheck.Unchecked += (_, _) => SyncHomeBentoTiles();
        SilentStartCheck.Click += (_, _) => SyncHomeBentoTiles();
        RecoverWindowsWhenDisplayDisappearsCheckBox.Checked += (_, _) => SyncHomeBentoTiles();
        RecoverWindowsWhenDisplayDisappearsCheckBox.Unchecked += (_, _) => SyncHomeBentoTiles();
        SessionGuardianCheckBox.Checked += (_, _) => SyncHomeBentoTiles();
        SessionGuardianCheckBox.Unchecked += (_, _) => SyncHomeBentoTiles();

        Loaded += (_, _) =>
        {
            SyncHomeBentoTiles();
            SyncLanguagePills();
            UpdateMatteHomeSummary();
        };
    }

    internal void SetConsoleMode(bool showConsole)
    {
        if (MatteHomeStage is null || ConsoleStage is null) return;
        MatteHomeStage.Visibility = showConsole ? Visibility.Collapsed : Visibility.Visible;
        ConsoleStage.Visibility = showConsole ? Visibility.Visible : Visibility.Collapsed;
        if (BackToMatteHomeButton is not null)
        {
            BackToMatteHomeButton.Visibility = showConsole ? Visibility.Visible : Visibility.Collapsed;
        }
    }

    private void SwitchToConsole_Click(object sender, RoutedEventArgs e)
    {
        SetConsoleMode(showConsole: true);
    }

    private void SwitchToMatteHome_Click(object sender, RoutedEventArgs e)
    {
        SetConsoleMode(showConsole: false);
        UpdateMatteHomeSummary();
    }

    private void OpenDisplaysConsole_Click(object sender, RoutedEventArgs e)
    {
        SetConsoleMode(showConsole: true);
        DisplaysNavButton.IsChecked = true;
    }

    private void SendFilesToPhone_Click(object sender, RoutedEventArgs e) =>
        SendFilesToPhone();

    private void ExportDiagnoseSkill_Click(object sender, RoutedEventArgs e)
    {
        var dialog = new Microsoft.Win32.SaveFileDialog
        {
            Title = "导出 PiuLink AI 诊断 Skill 包",
            FileName = PiuLink.Diagnostics.DiagnosticSkillExporter.DefaultFileName,
            DefaultExt = ".zip",
            Filter = "Skill 压缩包 (*.zip)|*.zip|所有文件 (*.*)|*.*",
            AddExtension = true,
            OverwritePrompt = true
        };
        if ((VisibleDialogOwner is { } owner ? dialog.ShowDialog(owner) : dialog.ShowDialog()) != true || string.IsNullOrWhiteSpace(dialog.FileName))
        {
            return;
        }
        try
        {
            PiuLink.Diagnostics.DiagnosticSkillExporter.ExportZip(dialog.FileName);
            DesktopDialog.Show(
                InteractionWindow,
                message: $"已保存至：\n{dialog.FileName}\n\n解压后的 `piulink-diagnose` 目录可直接放入 Claude Code / Codex / Cursor 等 AI 助手的 skills 目录使用。\n\n该 Skill 支持自动上传脱敏诊断日志；每次上传前都会先展示完整摘要，征求你的同意并让你检查是否包含个人隐私内容。",
                title: "已导出 AI 诊断 Skill 包");
        }
        catch (Exception error)
        {
            DesktopDialog.Show(InteractionWindow, message: error.Message, title: "导出诊断 Skill 失败");
        }
    }

    private void HeaderSettingsSplit_Click(object sender, RoutedEventArgs e)
    {
        if (HeaderSettingsSplitButton?.ContextMenu is { } menu)
        {
            menu.PlacementTarget = HeaderSettingsSplitButton;
            menu.IsOpen = true;
        }
    }

    private void OpenUnifiedClient_Click(object sender, RoutedEventArgs e)
    {
        if (OpenIntegrated("Home"))
        {
            Hide();
            return;
        }
        SetConsoleMode(showConsole: true);
    }

    private void OpenSecurityAccess_Click(object sender, RoutedEventArgs e)
    {
        if (DeviceAccessRequested())
        {
            var settingsPanel = BuildDeviceAccessSettings();
            var scroller = new System.Windows.Controls.ScrollViewer
            {
                Content = settingsPanel,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                MaxHeight = Math.Max(320, SystemParameters.WorkArea.Height - 140),
                Padding = new Thickness(20, 16, 20, 20)
            };
            var dialog = DesktopDialog.Create(InteractionWindow, "安全密码与访问授权", scroller, width: 560);
            dialog.ShowDialog();
            UpdateMatteHomeSummary();
            return;
        }

        SetConsoleMode(showConsole: true);
        StreamingNavButton.IsChecked = true;
    }

    internal void UpdateMatteHomeSummary()
    {
        if (MatteEngineStatusText is null || MatteEngineDot is null) return;

        if (MatteHostNameText is not null)
        {
            var hostName = _snapshot?.DeviceName;
            MatteHostNameText.Text = string.IsNullOrWhiteSpace(hostName) ? Environment.MachineName : hostName;
        }

        var count = _knownAuthorizedDeviceCount;
        var streaming = _sunshineOverview is { HasActiveStreams: true, ActiveStreamCount: > 0 };
        if (streaming)
        {
            MatteEngineDot.Background = ResourceBrush("SuccessBrush");
            MatteEngineStatusText.Text = _sunshineOverview!.ActiveStreamCount > 1
                ? $"正在远程串流 · {_sunshineOverview.ActiveStreamCount} 台设备"
                : "正在远程串流";
        }
        else if (_snapshot is null)
        {
            MatteEngineDot.Background = ResourceBrush(_isUiPreview ? "SuccessBrush" : "SubtleBrush");
            MatteEngineStatusText.Text = _isUiPreview
                ? "UI 预览模式 · 可被连接"
                : "正在准备被控服务…";
        }
        else if (_snapshot.IsReady)
        {
            MatteEngineDot.Background = ResourceBrush("SuccessBrush");
            MatteEngineStatusText.Text = _publishedInvite is not null ? "二维码已就绪 · 扫码即可连接" : "被控端就绪 · 邀请已关闭";
        }
        else
        {
            MatteEngineDot.Background = ResourceBrush("WarningBrush");
            MatteEngineStatusText.Text = "被控服务正在启动…";
        }

        if (MatteInviteHintText is not null)
        {
            MatteInviteHintText.Text = StoreDistribution.IsStore ? StoreDistribution.LocalConnectionMessage : _publishedInvite is not null
                ? "邀请已开启，可随时查看或刷新。"
                : "开启邀请，分享二维码或链接。";
        }

        var hasInvite = _publishedInvite is not null;
        var inviteActive = hasInvite || (_inviteSession is { IsCancellationRequested: false });
        if (MatteInviteToggleSwitch is not null)
        {
            MatteInviteToggleSwitch.Visibility = StoreDistribution.IsStore ? Visibility.Collapsed : Visibility.Visible;
            _syncingInviteToggle = true;
            try { MatteInviteToggleSwitch.IsChecked = inviteActive; }
            finally { _syncingInviteToggle = false; }
        }

        if (MatteViewInviteRowButton is not null)
        {
            MatteViewInviteRowButton.Visibility = inviteActive ? Visibility.Visible : Visibility.Collapsed;
        }

        if (MatteInlineQrImage is not null && MatteQrFrame is not null && MatteQrGeneratingBox is not null)
        {
            var qr = CreateInviteQrBitmap(_publishedInvite?.Link);
            MatteInlineQrImage.Source = qr;
            MatteQrFrame.Visibility = qr is not null ? Visibility.Visible : Visibility.Collapsed;
            MatteQrGeneratingBox.Visibility = qr is null ? Visibility.Visible : Visibility.Collapsed;
            if (MatteInviteLinkBox is not null)
            {
                MatteInviteLinkBox.Text = _publishedInvite?.Link ?? string.Empty;
            }
        }

        if (MatteSecuritySubtitleText is not null)
        {
            var pwdText = DeviceAccessRequested() && _deviceAccess?.Authority.HasPassword == true ? "已设连接密码" : "未设连接密码";
            MatteSecuritySubtitleText.Text = $"安全密码（{pwdText}）· {FormatAuthorizedCount(count)}";
        }

        if (MatteLiveSessionBanner is not null && MatteLiveSessionText is not null)
        {
            MatteLiveSessionBanner.Visibility = streaming ? Visibility.Visible : Visibility.Collapsed;
            if (streaming)
            {
                MatteLiveSessionText.Text = _sunshineOverview!.ActiveStreamCount > 1
                    ? $"正在被远程连接 · {_sunshineOverview.ActiveStreamCount} 台设备"
                    : "正在被远程连接";
            }
        }
    }

    internal void SyncHomeBentoTiles()
    {
        if (_syncingBentoTiles || HomeAutoStartBentoTile is null) return;
        _syncingBentoTiles = true;
        try
        {
            HomeAutoStartBentoTile.IsChecked = AutoStartCheck.IsChecked;
            HomeSilentStartBentoTile.IsChecked = SilentStartCheck.IsChecked;
            HomeSilentStartBentoTile.IsEnabled = AutoStartCheck.IsChecked == true;
            HomeWindowRecoveryBentoTile.IsChecked = RecoverWindowsWhenDisplayDisappearsCheckBox.IsChecked;
            HomeSessionGuardianBentoTile.IsChecked = SessionGuardianCheckBox.IsChecked;
        }
        finally
        {
            _syncingBentoTiles = false;
        }
    }

    private void HomeAutoStartBentoTile_Click(object sender, RoutedEventArgs e)
    {
        if (_syncingBentoTiles) return;
        AutoStartCheck.IsChecked = HomeAutoStartBentoTile.IsChecked;
        AutoStartCheck.RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Primitives.ButtonBase.ClickEvent));
        SyncHomeBentoTiles();
        _trayFlyout?.RefreshFromHost();
    }

    private void HomeSilentStartBentoTile_Click(object sender, RoutedEventArgs e)
    {
        if (_syncingBentoTiles) return;
        SilentStartCheck.IsChecked = HomeSilentStartBentoTile.IsChecked;
        SilentStartCheck.RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Primitives.ButtonBase.ClickEvent));
        SyncHomeBentoTiles();
        _trayFlyout?.RefreshFromHost();
    }

    private void HomeWindowRecoveryBentoTile_Click(object sender, RoutedEventArgs e)
    {
        if (_syncingBentoTiles) return;
        RecoverWindowsWhenDisplayDisappearsCheckBox.IsChecked = HomeWindowRecoveryBentoTile.IsChecked;
        SyncHomeBentoTiles();
    }

    private void HomeSessionGuardianBentoTile_Click(object sender, RoutedEventArgs e)
    {
        if (_syncingBentoTiles) return;
        SessionGuardianCheckBox.IsChecked = HomeSessionGuardianBentoTile.IsChecked;
        SyncHomeBentoTiles();
    }

    private void LanguagePill_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not Button { Tag: string code }) return;
        LanguageSelector.SelectedValue = code;
        SyncLanguagePills();
    }

    internal void SyncLanguagePills()
    {
        if (LangSystemPill is null) return;
        var selected = (LanguageSelector?.SelectedValue as string) ?? LocalizationService.Instance.SelectedCode ?? "system";
        var pills = new[] { LangSystemPill, LangZhCnPill, LangZhTwPill, LangEnUsPill };
        var matchedPrimary = false;

        foreach (var pill in pills)
        {
            var active = string.Equals(pill.Tag as string, selected, StringComparison.OrdinalIgnoreCase);
            if (active) matchedPrimary = true;
            if (active)
            {
                pill.ClearValue(System.Windows.Controls.Control.BackgroundProperty);
                pill.ClearValue(System.Windows.Controls.Control.BorderBrushProperty);
                pill.ClearValue(System.Windows.Controls.Control.ForegroundProperty);
                pill.SetResourceReference(FrameworkElement.StyleProperty, "PrimaryCompactPillStyle");
                pill.MinHeight = 27;
                pill.Padding = new Thickness(12, 3, 12, 3);
            }
            else
            {
                pill.SetResourceReference(FrameworkElement.StyleProperty, "CompactPillButtonStyle");
                pill.Background = System.Windows.Media.Brushes.Transparent;
                pill.BorderBrush = System.Windows.Media.Brushes.Transparent;
                pill.SetResourceReference(System.Windows.Controls.Control.ForegroundProperty, "MutedBrush");
                pill.MinHeight = 27;
                pill.Padding = new Thickness(12, 3, 12, 3);
            }
        }

        if (!matchedPrimary && MoreLanguagesToggle is not null)
        {
            MoreLanguagesToggle.IsChecked = true;
        }
    }

    private void HeroAuthorizedDevicesPill_Click(object sender, System.Windows.Input.MouseButtonEventArgs e)
    {
        StreamingNavButton.IsChecked = true;
    }

    private static string FormatAuthorizedCount(int? count) => count.HasValue
        ? $"已授权 {count} 台设备" : LocalizationService.Instance.Translate("Devices.CountUnavailable");

    internal void UpdateHeroConnectionClarity()
    {
        if (OverallStatus is null || OverallStatusDot is null || HeroAuthorizedDevicesText is null) return;

        var count = _knownAuthorizedDeviceCount;
        HeroAuthorizedDevicesText.Text = FormatAuthorizedCount(count);
        HeroAuthorizedDevicesText.Foreground = ResourceBrush(count > 0 ? "TextBrush" : "MutedBrush");

        var streaming = _sunshineOverview is { HasActiveStreams: true, ActiveStreamCount: > 0 };
        if (streaming)
        {
            var emerald = ResourceBrush("SuccessBrush");
            OverallStatus.Text = _sunshineOverview!.ActiveStreamCount > 1
                ? $"正在被远程连接 · {_sunshineOverview.ActiveStreamCount} 台设备"
                : "正在被远程连接";
            OverallStatus.Foreground = emerald;
            OverallStatusDot.Background = emerald;
            HeroStatusGlyph.Text = "●";
            HeroStatusGlyph.Foreground = emerald;
            HeroStatusGlyphSurface.Background = ResourceBrush("SuccessFillBrush");
            if (HeroOnlineAura is not null) HeroOnlineAura.Opacity = 0.24;
            UpdateMatteHomeSummary();
            return;
        }

        if (_snapshot is null)
        {
            var subtle = ResourceBrush("SubtleBrush");
            OverallStatus.Text = LocalizationService.Instance.Translate("Status.Checking");
            OverallStatus.Foreground = ResourceBrush("TextBrush");
            OverallStatusDot.Background = subtle;
            HeroStatusGlyph.Text = "…";
            HeroStatusGlyph.Foreground = ResourceBrush("MutedBrush");
            HeroStatusGlyphSurface.Background = ResourceBrush("ControlBrush");
            if (HeroOnlineAura is not null) HeroOnlineAura.Opacity = 0.06;
            UpdateMatteHomeSummary();
            return;
        }

        if (_snapshot.IsReady)
        {
            var emerald = ResourceBrush("SuccessBrush");
            OverallStatus.Text = "允许远程连接 · 接收就绪";
            OverallStatus.Foreground = emerald;
            OverallStatusDot.Background = emerald;
            HeroStatusGlyph.Text = "✓";
            HeroStatusGlyph.Foreground = emerald;
            HeroStatusGlyphSurface.Background = ResourceBrush("SuccessFillBrush");
            if (HeroOnlineAura is not null) HeroOnlineAura.Opacity = 0.16;
        }
        else
        {
            var warning = ResourceBrush("WarningBrush");
            OverallStatus.Text = "连接服务待就绪";
            OverallStatus.Foreground = warning;
            OverallStatusDot.Background = warning;
            HeroStatusGlyph.Text = "!";
            HeroStatusGlyph.Foreground = warning;
            HeroStatusGlyphSurface.Background = ResourceBrush("WarningFillBrush");
            if (HeroOnlineAura is not null) HeroOnlineAura.Opacity = 0.06;
        }
        UpdateMatteHomeSummary();
    }

    private void MinimizeWindow_Click(object sender, RoutedEventArgs e) =>
        WindowState = WindowState.Minimized;

    private void MaximizeWindow_Click(object sender, RoutedEventArgs e) =>
        WindowState = WindowState == WindowState.Maximized ? WindowState.Normal : WindowState.Maximized;

    private void CloseWindow_Click(object sender, RoutedEventArgs e) =>
        Close();

    private void UpdateCaptionState()
    {
        if (MaximizeWindowGlyph is null || WindowRootGrid is null) return;
        var maximized = WindowState == WindowState.Maximized;
        MaximizeWindowGlyph.Text = maximized ? "\uE923" : "\uE922";
        MaximizeWindowButton.ToolTip = maximized ? "向下还原" : "最大化";
        WindowRootGrid.Margin = maximized ? new Thickness(7) : new Thickness(0);
    }

    private void ApplyRustHostPresentation()
    {
        if (!PairedDisplaySecurity.IsRustHost) return;
        SunshineInstallCard.Visibility = Visibility.Collapsed;
    }

    internal static BitmapImage? CreateInviteQrBitmap(string? link)
    {
        if (string.IsNullOrWhiteSpace(link)) return null;
        try
        {
            var png = QRCoder.PngByteQRCodeHelper.GetQRCode(link, QRCoder.QRCodeGenerator.ECCLevel.M, 8);
            using var stream = new MemoryStream(png);
            var image = new BitmapImage();
            image.BeginInit();
            image.CacheOption = BitmapCacheOption.OnLoad;
            image.StreamSource = stream;
            image.EndInit();
            image.Freeze();
            return image;
        }
        catch
        {
            return null;
        }
    }

    private void UpdateOverviewQr(HostInvite? invite)
    {
        if (OverviewQrCard is null || OverviewQrImage is null) return;
        var bitmap = CreateInviteQrBitmap(invite?.Link);
        if (bitmap is null)
        {
            OverviewQrImage.Source = null;
            OverviewQrCard.Visibility = Visibility.Collapsed;
            if (OverviewQrPlaceholder is not null) OverviewQrPlaceholder.Visibility = Visibility.Visible;
            return;
        }

        OverviewQrImage.Source = bitmap;
        OverviewQrCard.Visibility = Visibility.Visible;
        if (OverviewQrPlaceholder is not null) OverviewQrPlaceholder.Visibility = Visibility.Collapsed;
    }

    private void OverviewQrCard_Click(object sender, RoutedEventArgs e) =>
        ShowInviteQr(sender, new RoutedEventArgs());

    private void DeclinePunch_Click(object sender, RoutedEventArgs e) =>
        _punchApproval?.TrySetResult(false);

    private void UpdateLiveSessionBanner(SunshineOverview? overview)
    {
        if (LiveSessionBanner is null) return;
        if (overview is { HasActiveStreams: true, ActiveStreamCount: > 0 })
        {
            var activeDisplay = SelectedDisplayDetailText?.Text;
            if (string.IsNullOrWhiteSpace(activeDisplay) || activeDisplay.Contains("尚未选择", StringComparison.Ordinal))
            {
                activeDisplay = "正在采集桌面画面";
            }

            LiveSessionBanner.Background = ResourceBrush("SuccessFillBrush");
            LiveSessionBanner.BorderBrush = new SolidColorBrush(Color.FromArgb(0x4D, 0x2E, 0x7D, 0x5B));
            LiveSessionIconSurface.Background = new SolidColorBrush(Color.FromArgb(0x24, 0x2E, 0x7D, 0x5B));
            LiveSessionDot.Background = ResourceBrush("SuccessBrush");
            LiveSessionTitle.Text = overview.ActiveStreamCount > 1
                ? $"{LocalizationService.Instance.Translate("Session.LiveTitle")} · {overview.ActiveStreamCount} 台设备"
                : LocalizationService.Instance.Translate("Session.LiveTitle");
            LiveSessionDetail.Text = $"{activeDisplay} · 断开后自动还原屏幕布局";
            DisconnectActiveStreamButton.Content = LocalizationService.Instance.Translate("Session.DisconnectNow");
            LiveSessionBanner.Visibility = Visibility.Visible;
            UpdateHeroConnectionClarity();
            _trayFlyout?.RefreshFromHost();
            return;
        }

        if (overview is { HasRetainedApplication: true })
        {
            LiveSessionBanner.Background = ResourceBrush("WarningFillBrush");
            LiveSessionBanner.BorderBrush = new SolidColorBrush(Color.FromArgb(0x4D, 0xA8, 0x68, 0x20));
            LiveSessionIconSurface.Background = new SolidColorBrush(Color.FromArgb(0x24, 0xA8, 0x68, 0x20));
            LiveSessionDot.Background = ResourceBrush("WarningBrush");
            LiveSessionTitle.Text = LocalizationService.Instance.Translate("Session.RetainedTitle");
            LiveSessionDetail.Text = "客户端已断开，可立即释放残留会话以便新设备重连。";
            DisconnectActiveStreamButton.Content = "释放会话";
            LiveSessionBanner.Visibility = Visibility.Visible;
            UpdateHeroConnectionClarity();
            _trayFlyout?.RefreshFromHost();
            return;
        }

        LiveSessionBanner.Visibility = Visibility.Collapsed;
        UpdateHeroConnectionClarity();
        _trayFlyout?.RefreshFromHost();
    }

    internal async Task DisconnectActiveOrRetainedSessionAsync(bool confirmWhenStreaming = true, bool showDialogOnError = true)
    {
        var credential = ReadSunshineCredential();
        if (credential is null)
        {
            if (!showDialogOnError)
                throw new InvalidOperationException("串流引擎未就绪或未完成初始化，暂时无法断开串流。");
            return;
        }

        if (confirmWhenStreaming && _sunshineOverview is { HasActiveStreams: true, ActiveStreamCount: > 0 })
        {
            var answer = DesktopDialog.Show(
                InteractionWindow,
                "确定要立即断开当前正在进行的远程串流连接吗？断开后本机将自动恢复原有多显示器布局。",
                "断开远程串流",
                MessageBoxButton.YesNo,
                MessageBoxImage.Warning,
                MessageBoxResult.No);
            if (answer != MessageBoxResult.Yes) return;
        }

        DisconnectActiveStreamButton.IsEnabled = false;
        try
        {
            await _sunshineApi.CloseCurrentApplicationAsync(credential.Username, credential.Secret);
            await Task.Delay(TimeSpan.FromMilliseconds(450));
            var fresh = await GetSunshineOverviewWithRetryAsync(credential);
            RenderSunshineOverview(fresh);
            await _log.WriteAsync("Disconnected active or retained session from Host UI.");
        }
        catch (Exception ex)
        {
            await _log.WriteAsync($"Disconnect session from Host UI failed: {DescribeExceptionForLog(ex)}");
            if (!showDialogOnError)
                throw new InvalidOperationException($"未能立即结束当前会话：{ex.Message}", ex);
            DesktopDialog.Show(
                InteractionWindow,
                $"未能立即结束当前会话：{ex.Message}",
                "PiuLink",
                MessageBoxButton.OK,
                MessageBoxImage.Warning);
        }
        finally
        {
            DisconnectActiveStreamButton.IsEnabled = true;
        }
    }

    private async void DisconnectActiveStream_Click(object sender, RoutedEventArgs e) =>
        await DisconnectActiveOrRetainedSessionAsync(confirmWhenStreaming: true);

    private void RenderDisplayTopologyVisual(SunshineDisplayState? state)
    {
        if (DisplayTopologyHost is null) return;
        DisplayTopologyHost.Children.Clear();

        if (state is null || state.Displays.Count == 0)
        {
            DisplayTopologyHost.Children.Add(new TextBlock
            {
                Text = _sunshineAuthenticated
                    ? "尚未检测到活动显示器，请点击「刷新」重新枚举。"
                    : "串流引擎连接后将在此呈现多显示器与超级屏拓扑。",
                Foreground = ResourceBrush("MutedBrush"),
                FontSize = 12.5,
                Margin = new Thickness(8, 10, 8, 10),
                TextWrapping = TextWrapping.Wrap
            });
            return;
        }

        var ordered = state.Displays
            .OrderBy(d => d.Bounds?.X ?? (d.IsPrimary ? 0 : 10000))
            .ThenByDescending(d => d.IsPrimary)
            .ThenBy(d => d.IsVirtual)
            .ToArray();

        var index = 1;
        foreach (var display in ordered)
        {
            var isSelected = !string.IsNullOrWhiteSpace(state.SelectedDeviceId) &&
                             string.Equals(display.DeviceId, state.SelectedDeviceId, StringComparison.OrdinalIgnoreCase);
            var isPortrait = display.Width.HasValue && display.Height.HasValue && display.Height.Value > display.Width.Value;
            var cardWidth = isPortrait ? 116.0 : 172.0;
            var cardHeight = isPortrait ? 144.0 : 106.0;

            var tile = new Border
            {
                Width = cardWidth,
                MinHeight = cardHeight,
                CornerRadius = new CornerRadius(14),
                Margin = new Thickness(7, 5, 7, 5),
                Padding = new Thickness(12, 10, 12, 10),
                Background = isSelected
                    ? new SolidColorBrush(Color.FromRgb(0xE3, 0xF3, 0xEC))
                    : new SolidColorBrush(Color.FromArgb(0xEB, 0xFF, 0xFF, 0xFF)),
                BorderBrush = isSelected
                    ? ResourceBrush("SuccessBrush")
                    : display.IsVirtual
                        ? new SolidColorBrush(Color.FromArgb(0x55, 0x3D, 0x59, 0x64))
                        : new SolidColorBrush(Color.FromArgb(0x26, 0x32, 0x4E, 0x58)),
                BorderThickness = new Thickness(isSelected ? 1.5 : 1)
            };

            var stack = new StackPanel { VerticalAlignment = VerticalAlignment.Center };

            var badgeRow = new WrapPanel { Margin = new Thickness(0, 0, 0, 6) };
            badgeRow.Children.Add(CreateTopologyBadge(
                $"#{index}",
                isSelected ? "TextBrush" : "MutedBrush",
                Color.FromArgb(0x18, 0x32, 0x4E, 0x58)));
            if (display.IsVirtual)
            {
                badgeRow.Children.Add(CreateTopologyBadge(
                    "超级屏",
                    "WarmAccentBrush",
                    Color.FromArgb(0x20, 0x3D, 0x59, 0x64)));
            }
            else if (display.IsPrimary)
            {
                badgeRow.Children.Add(CreateTopologyBadge(
                    "主屏",
                    "TextBrush",
                    Color.FromArgb(0x18, 0x32, 0x4E, 0x58)));
            }
            if (isSelected)
            {
                badgeRow.Children.Add(CreateTopologyBadge(
                    state.ExclusiveDisplay ? "独占采集" : "正在采集",
                    "SuccessBrush",
                    Color.FromArgb(0x24, 0x2E, 0x7D, 0x5B)));
            }
            stack.Children.Add(badgeRow);

            var name = string.IsNullOrWhiteSpace(display.FriendlyName) ? display.DisplayName : display.FriendlyName;
            stack.Children.Add(new TextBlock
            {
                Text = name,
                FontSize = 13,
                FontWeight = FontWeights.SemiBold,
                Foreground = ResourceBrush("TextBrush"),
                TextTrimming = TextTrimming.CharacterEllipsis
            });

            var resText = display.Width.HasValue && display.Height.HasValue
                ? $"{display.Width}×{display.Height}" + (display.RefreshRate.HasValue ? $" · {display.RefreshRate.Value:0.##}Hz" : "")
                : UiText("Inactive");
            stack.Children.Add(new TextBlock
            {
                Text = resText,
                FontFamily = new FontFamily("Cascadia Mono, Consolas"),
                FontSize = 11.5,
                Foreground = isSelected ? ResourceBrush("SuccessBrush") : ResourceBrush("MutedBrush"),
                Margin = new Thickness(0, 3, 0, 0)
            });

            tile.Child = stack;
            DisplayTopologyHost.Children.Add(tile);
            index++;
        }
    }

    private Border CreateTopologyBadge(string text, string foregroundKey, Color fillColor)
    {
        var pill = new Border
        {
            Background = new SolidColorBrush(fillColor),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(7, 1.5, 7, 1.5),
            Margin = new Thickness(0, 0, 5, 3)
        };
        pill.Child = new TextBlock
        {
            Text = text,
            FontSize = 10.5,
            FontWeight = FontWeights.SemiBold,
            Foreground = ResourceBrush(foregroundKey)
        };
        return pill;
    }

    private async void RefreshPairedDevices_Click(object sender, RoutedEventArgs e) =>
        await RefreshPairedDevicesListAsync();

    private async Task RefreshPairedDevicesListAsync()
    {
        if (_pairedDevicesLoading || PairedDevicesItemsControl is null) return;
        _pairedDevicesLoading = true;
        RefreshPairedDevicesButton.IsEnabled = false;
        try
        {
            var entries = new List<AuthorizedDeviceEntry>();
            bool engineComplete = false;
            bool accessComplete = !DeviceAccessRequested();

            if (ReadSunshineCredential() is { } credential && _sunshineAuthenticated)
            {
                try
                {
                    var engineDevices = await _sunshineApi.GetPairedDevicesAsync(credential.Username, credential.Secret);
                    foreach (var device in engineDevices)
                    {
                        var shortId = device.Id.Length > 12 ? device.Id[..12] : device.Id;
                        entries.Add(new AuthorizedDeviceEntry(
                            device.Id,
                            string.IsNullOrWhiteSpace(device.Name) ? "已配对客户端" : device.Name,
                            "串流证书",
                            $"ID · {shortId}…",
                            IsDeviceAccessRecord: false,
                            IsEnginePairing: true));
                    }
                    engineComplete = true;
                }
                catch (Exception ex)
                {
                    await _log.WriteAsync($"Paired devices fetch skipped: {DescribeExceptionForLog(ex)}");
                }
            }

            if (!accessComplete)
            {
                try
                {
                    foreach (var connected in GetDeviceAccess().Authority.GetDevices())
                    {
                        var shortFp = connected.KeyFingerprint.Length > 12
                            ? connected.KeyFingerprint[..12]
                            : connected.KeyFingerprint;
                        entries.Add(new AuthorizedDeviceEntry(
                            connected.KeyFingerprint,
                            string.IsNullOrWhiteSpace(connected.Name) ? "直连设备" : connected.Name,
                            connected.Trusted ? "受信免密" : "单次记录",
                            $"公钥指纹 · {shortFp}…",
                            IsDeviceAccessRecord: true,
                            IsEnginePairing: false));
                    }
                    accessComplete = true;
                }
                catch (Exception ex)
                {
                    await _log.WriteAsync($"DeviceAccess list fetch skipped: {DescribeExceptionForLog(ex)}");
                }
            }

            RenderAuthorizedDeviceInventory(entries, engineComplete && accessComplete);
            UpdateHeroConnectionClarity();
            _trayFlyout?.RefreshFromHost();
        }
        finally
        {
            RefreshPairedDevicesButton.IsEnabled = true;
            _pairedDevicesLoading = false;
        }
    }

    private void RenderAuthorizedDeviceInventory(IReadOnlyList<AuthorizedDeviceEntry> entries, bool complete)
    {
        _knownAuthorizedDeviceCount = complete ? entries.Count : null;
        PairedDevicesUnavailableText.Visibility = complete ? Visibility.Collapsed : Visibility.Visible;
        PairedDevicesItemsControl.ItemsSource = entries;
        SunshineClientsCountText.Text = complete ? entries.Count.ToString() : "—";
        PairedDevicesEmptyPanel.Visibility = complete && entries.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
        PairedDevicesItemsControl.Visibility = entries.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        RevokeAllDevicesButton.Visibility = complete && entries.Count > 1 ? Visibility.Visible : Visibility.Collapsed;
    }

    private async void RevokeSingleDevice_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not Button { Tag: AuthorizedDeviceEntry entry }) return;
        var confirm = DesktopDialog.Show(
            InteractionWindow,
            $"确定要移除「{entry.Name}」的连接授权吗？\n\n移除后，该设备下次连接此电脑需要重新配对确认。",
            "移除设备授权",
            MessageBoxButton.YesNo,
            MessageBoxImage.Warning,
            MessageBoxResult.No);
        if (confirm != MessageBoxResult.Yes) return;

        await RevokeAuthorizedEntryAsync(entry);
        await RefreshPairedDevicesListAsync();
        if (ReadSunshineCredential() is { } credential && _sunshineAuthenticated)
        {
            try
            {
                RenderSunshineOverview(await _sunshineApi.GetOverviewAsync(credential.Username, credential.Secret));
            }
            catch { }
        }
    }

    private async void RevokeAllDevices_Click(object sender, RoutedEventArgs e)
    {
        if (!_knownAuthorizedDeviceCount.HasValue || PairedDevicesItemsControl.ItemsSource is not IReadOnlyList<AuthorizedDeviceEntry> entries || entries.Count == 0)
            return;

        var confirm = DesktopDialog.Show(
            InteractionWindow,
            $"确定要清空全部 {entries.Count} 台已配对与授信设备吗？\n\n清空后，所有手机、平板和电脑客户端都需要重新配对。",
            "清空全部设备",
            MessageBoxButton.YesNo,
            MessageBoxImage.Warning,
            MessageBoxResult.No);
        if (confirm != MessageBoxResult.Yes) return;

        RevokeAllDevicesButton.IsEnabled = false;
        try
        {
            foreach (var entry in entries.ToArray())
            {
                await RevokeAuthorizedEntryAsync(entry);
            }
        }
        finally
        {
            RevokeAllDevicesButton.IsEnabled = true;
        }

        await RefreshPairedDevicesListAsync();
        if (ReadSunshineCredential() is { } credential && _sunshineAuthenticated)
        {
            try
            {
                RenderSunshineOverview(await _sunshineApi.GetOverviewAsync(credential.Username, credential.Secret));
            }
            catch { }
        }
    }

    private async Task RevokeAuthorizedEntryAsync(AuthorizedDeviceEntry entry)
    {
        try
        {
            if (entry.IsEnginePairing && ReadSunshineCredential() is { } credential)
            {
                await _sunshineApi.RevokePairingAsync(entry.Id, credential.Username, credential.Secret);
            }
            else if (entry.IsDeviceAccessRecord && DeviceAccessRequested())
            {
                await GetDeviceAccess().RemoveAsync(entry.Id, CancellationToken.None);
            }
        }
        catch (Exception ex)
        {
            await _log.WriteAsync($"Failed to revoke device {entry.Name}: {DescribeExceptionForLog(ex)}");
            DesktopDialog.Show(
                InteractionWindow,
                $"未能移除设备「{entry.Name}」：{ex.Message}",
                "移除设备失败",
                MessageBoxButton.OK,
                MessageBoxImage.Warning);
        }
    }

    internal void ShowTrayFlyout()
    {
        if (SystemParameters.HighContrast)
        {
            OpenSuiteHome();
            return;
        }

        if (_trayFlyout is { IsVisible: true })
        {
            _trayFlyout.Hide();
            return;
        }
        if (_trayFlyout != null && (DateTime.UtcNow - _trayFlyout.LastDeactivatedUtc) < TimeSpan.FromMilliseconds(250))
        {
            return;
        }

        _trayFlyout ??= new TrayFlyoutWindow(this);
        _trayFlyout.ShowNearTray();
    }

    internal (string Title, bool Ready, bool Streaming, string SubStatus, bool InviteActive) GetTraySummary()
    {
        var ready = _snapshot?.IsReady == true;
        var streaming = _sunshineOverview is { HasActiveStreams: true, ActiveStreamCount: > 0 };
        var title = streaming
            ? "正在被远程连接"
            : ready
                ? "允许远程连接 · 接收就绪"
                : _snapshot is null
                    ? "正在检查服务…"
                    : "连接服务待就绪";
        var count = _knownAuthorizedDeviceCount;
        var network = _snapshot?.Tailscale.State == Core.Models.ComponentState.Ready
            ? $"{FormatAuthorizedCount(count)} · Tailscale {_snapshot.TailscaleIp ?? "已连接"}"
            : $"{FormatAuthorizedCount(count)} · 局域网与直连就绪";
        return (title, ready, streaming, network, _publishedInvite is not null);
    }

    internal async Task CopyOrStartInviteFromTrayAsync()
    {
        if (_publishedInvite is { } invite && _inviteSession is { } session)
        {
            await DesktopClipboard.CopyAsync(InteractionWindow, invite.Link, session.Token);
            return;
        }

        ShowHostWindowFromTray();
        OverviewNavButton.IsChecked = true;
        Invite_Click(InviteButton, new RoutedEventArgs());
    }

    internal void OpenExternalHttpsUrl(string url)
    {
        if (!Uri.TryCreate(url, UriKind.Absolute, out var uri) ||
            !string.Equals(uri.Scheme, Uri.UriSchemeHttps, StringComparison.OrdinalIgnoreCase))
        {
            DesktopDialog.Show(
                InteractionWindow,
                "仅支持打开安全的 HTTPS 外部链接。",
                "无效链接",
                MessageBoxButton.OK,
                MessageBoxImage.Warning);
            return;
        }

        try
        {
            Process.Start(new ProcessStartInfo(uri.AbsoluteUri) { UseShellExecute = true });
        }
        catch (Exception ex)
        {
            DesktopDialog.Show(
                InteractionWindow,
                $"未能自动打开浏览器访问：{uri.AbsoluteUri}\n\n{ex.Message}",
                "打开链接失败",
                MessageBoxButton.OK,
                MessageBoxImage.Warning);
        }
    }

    private void OpenCommunityLink_Click(object sender, RoutedEventArgs e)
    {
        if (sender is Button { Tag: string url })
        {
            OpenExternalHttpsUrl(url);
        }
    }

    private void OpenAboutCommunity_Click(object sender, RoutedEventArgs e)
    {
        var version = typeof(MainWindow).Assembly.GetName().Version?.ToString(3) ?? "0.0.0";
        var root = new StackPanel();

        var header = new Grid { Margin = new Thickness(0, 0, 0, 14) };
        header.ColumnDefinitions.Add(new ColumnDefinition());
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var titleStack = new StackPanel();
        titleStack.Children.Add(new TextBlock
        {
            Text = "PiuLink Host",
            FontFamily = (FontFamily)FindResource("DisplayFont"),
            FontSize = 19,
            FontWeight = FontWeights.SemiBold,
            Foreground = ResourceBrush("TextBrush")
        });
        titleStack.Children.Add(new TextBlock
        {
            Text = "跨平台低延迟远程桌面与游戏串流 · 开源社区版",
            FontSize = 12,
            Foreground = ResourceBrush("MutedBrush"),
            Margin = new Thickness(0, 2, 0, 0)
        });
        header.Children.Add(titleStack);

        var versionBadge = new Border
        {
            Background = new SolidColorBrush(Color.FromArgb(0xE6, 0xFF, 0xFF, 0xFF)),
            BorderBrush = ResourceBrush("BorderBrush"),
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(10),
            Padding = new Thickness(10, 4, 10, 4),
            VerticalAlignment = VerticalAlignment.Center,
            Child = new TextBlock
            {
                Text = $"v{version}",
                FontSize = 12,
                FontWeight = FontWeights.SemiBold,
                Foreground = ResourceBrush("PrimaryBrush")
            }
        };
        Grid.SetColumn(versionBadge, 1);
        header.Children.Add(versionBadge);
        root.Children.Add(header);

        var communityRows = new StackPanel();
        communityRows.Children.Add(CreateAboutActionRow(
            "⭐",
            "GitHub 开源主页",
            "github.com/ATIpiu/PiuLink-Community · 点亮 Star 支持",
            "https://github.com/ATIpiu/PiuLink-Community"));
        communityRows.Children.Add(CreateAboutDivider());
        communityRows.Children.Add(CreateAboutActionRow(
            "💬",
            "QQ 交流与 BUG 反馈群",
            "blog.atipiu.org/community · 群内直连问题排查与交流",
            "https://blog.atipiu.org/community/"));
        communityRows.Children.Add(CreateAboutDivider());
        communityRows.Children.Add(CreateAboutActionRow(
            "🐛",
            "提交 GitHub Issue",
            "反馈 Bug、兼容性问题与新功能建议",
            "https://github.com/ATIpiu/PiuLink-Community/issues/new/choose"));

        var communityGroup = new Border
        {
            Background = ResourceBrush("PanelBrush"),
            BorderBrush = ResourceBrush("BorderBrush"),
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(16),
            Padding = new Thickness(6, 4, 6, 4),
            Child = communityRows
        };
        root.Children.Add(communityGroup);

        root.Children.Add(new TextBlock
        {
            Text = "作者与创作者主页 · @ATIPIU",
            FontSize = 11.5,
            FontWeight = FontWeights.SemiBold,
            Foreground = ResourceBrush("MutedBrush"),
            Margin = new Thickness(4, 14, 4, 6)
        });

        var socialGrid = new UniformGrid { Columns = 2, Margin = new Thickness(-4, 0, -4, 0) };
        socialGrid.Children.Add(CreateCreatorSocialTile("个人博客", "blog.atipiu.org", "https://blog.atipiu.org/"));
        socialGrid.Children.Add(CreateCreatorSocialTile("哔哩哔哩", "@ATIPIU", "https://space.bilibili.com/113593166"));
        socialGrid.Children.Add(CreateCreatorSocialTile("小红书", "创作者主页", "https://www.xiaohongshu.com/user/profile/63610722000000001f01b8ac"));
        socialGrid.Children.Add(CreateCreatorSocialTile("抖音", "短视频主页", "https://www.douyin.com/user/MS4wLjABAAAAd4xTU3Y2zf-oWyxOcxvolhVusGsPYqmAVfRIlDwt38hJ6WEefz0eEJCE34MAHEtr"));
        root.Children.Add(socialGrid);

        var footer = new DockPanel { Margin = new Thickness(2, 14, 0, 0) };
        var closeButton = new Button
        {
            Content = "关闭",
            IsCancel = true,
            IsDefault = true,
            MinWidth = 84
        };
        closeButton.SetResourceReference(FrameworkElement.StyleProperty, "PrimaryCompactPillStyle");
        DockPanel.SetDock(closeButton, Dock.Right);
        footer.Children.Add(closeButton);

        footer.Children.Add(new TextBlock
        {
            Text = "ATIPiu Labs · 感谢使用与反馈",
            FontSize = 11.5,
            Foreground = ResourceBrush("SubtleBrush"),
            VerticalAlignment = VerticalAlignment.Center
        });
        root.Children.Add(footer);

        var cardGradient = new LinearGradientBrush(
            Color.FromArgb(0xF2, 0xFF, 0xFF, 0xFF),
            Color.FromArgb(0xE6, 0xF3, 0xF8, 0xF7),
            new Point(0, 0),
            new Point(1, 1));
        cardGradient.Freeze();
        var rimBrush = new SolidColorBrush(Color.FromArgb(0xEE, 0xFF, 0xFF, 0xFF));
        rimBrush.Freeze();

        var card = new Border
        {
            CornerRadius = new CornerRadius(20),
            BorderThickness = new Thickness(1),
            Padding = new Thickness(20, 18, 20, 18),
            Margin = new Thickness(14),
            Background = cardGradient,
            BorderBrush = rimBrush,
            Effect = new DropShadowEffect
            {
                BlurRadius = 32,
                ShadowDepth = 8,
                Opacity = 0.22,
                Color = Color.FromArgb(0x20, 0x32, 0x4E, 0x58)
            },
            Child = new System.Windows.Controls.ScrollViewer
            {
                Content = root,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                MaxHeight = Math.Max(320, SystemParameters.WorkArea.Height - 120)
            }
        };

        var dialog = DesktopDialog.Create(InteractionWindow, "关于 PiuLink · 开源与交流", card, width: 490);
        closeButton.Click += (_, _) => dialog.Close();
        dialog.ShowDialog();
    }

    private Button CreateAboutActionRow(string icon, string title, string subtitle, string url)
    {
        var grid = new Grid();
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(30) });
        grid.ColumnDefinitions.Add(new ColumnDefinition());
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var iconText = new TextBlock
        {
            Text = icon,
            FontSize = 15,
            VerticalAlignment = VerticalAlignment.Center,
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 0, 6, 0)
        };
        grid.Children.Add(iconText);

        var textStack = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        textStack.Children.Add(new TextBlock
        {
            Text = title,
            FontSize = 13.5,
            FontWeight = FontWeights.SemiBold,
            Foreground = ResourceBrush("TextBrush")
        });
        textStack.Children.Add(new TextBlock
        {
            Text = subtitle,
            FontSize = 11.5,
            Foreground = ResourceBrush("MutedBrush"),
            TextTrimming = TextTrimming.CharacterEllipsis,
            Margin = new Thickness(0, 1.5, 0, 0)
        });
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        var chevron = new TextBlock
        {
            Text = "\uE76C",
            FontFamily = new FontFamily("Segoe Fluent Icons, Segoe MDL2 Assets"),
            FontSize = 11,
            Foreground = ResourceBrush("SubtleBrush"),
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(8, 0, 2, 0)
        };
        Grid.SetColumn(chevron, 2);
        grid.Children.Add(chevron);

        var button = new Button
        {
            Content = grid,
            ToolTip = url
        };
        button.SetResourceReference(FrameworkElement.StyleProperty, "MatteActionRowButtonStyle");
        button.Click += (_, _) => OpenExternalHttpsUrl(url);
        return button;
    }

    private Border CreateAboutDivider() =>
        new()
        {
            Height = 1,
            Margin = new Thickness(10, 0, 10, 0),
            Background = ResourceBrush("DividerBrush")
        };

    private Button CreateCreatorSocialTile(string title, string subtitle, string url)
    {
        var grid = new Grid();
        grid.ColumnDefinitions.Add(new ColumnDefinition());
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var stack = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        stack.Children.Add(new TextBlock
        {
            Text = title,
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = ResourceBrush("TextBrush")
        });
        stack.Children.Add(new TextBlock
        {
            Text = subtitle,
            FontSize = 11,
            Foreground = ResourceBrush("MutedBrush"),
            TextTrimming = TextTrimming.CharacterEllipsis,
            Margin = new Thickness(0, 1.5, 0, 0)
        });
        grid.Children.Add(stack);

        var arrow = new TextBlock
        {
            Text = "↗",
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            Foreground = ResourceBrush("SubtleBrush"),
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(8, 0, 0, 0)
        };
        Grid.SetColumn(arrow, 1);
        grid.Children.Add(arrow);

        var tile = new Button
        {
            Content = grid,
            ToolTip = url,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            MinHeight = 50,
            Padding = new Thickness(12, 8, 12, 8),
            Margin = new Thickness(4)
        };
        tile.SetResourceReference(FrameworkElement.StyleProperty, "CompactPillButtonStyle");
        tile.Click += (_, _) => OpenExternalHttpsUrl(url);
        return tile;
    }
}
