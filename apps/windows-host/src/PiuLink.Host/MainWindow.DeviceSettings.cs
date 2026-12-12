using System.Diagnostics;
using System.IO;
using System.Net.Http;
using System.Security.Principal;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using PiuLink.Host.Core;
using PiuLink.Host.Core.Access;
using PiuLink.Host.Core.Diagnostics;
using PiuLink.Host.Core.Sunshine;
using PiuLink.Host.Services;
using Button = System.Windows.Controls.Button;
using CheckBox = System.Windows.Controls.CheckBox;
using ListBox = System.Windows.Controls.ListBox;

namespace PiuLink.Host;

public partial class MainWindow
{
    private FrameworkElement? _identityFields;

    private FrameworkElement BuildDeviceAccessSettings()
    {
        var password = new PasswordBox { MaxLength = 128 };
        var passwordStatus = new TextBlock();
        var plain = new System.Windows.Controls.TextBox { MaxLength = 128, IsUndoEnabled = false, Visibility = Visibility.Collapsed };
        var reveal = new Button { Content = "显示", MinHeight = 28, MinWidth = 44, Padding = new Thickness(6, 2, 6, 2),
            Margin = new Thickness(0, 4, 4, 4), HorizontalAlignment = System.Windows.HorizontalAlignment.Right };
        AutomationProperties.SetName(reveal, "显示连接密码");
        var address = new TextBlock { FontSize = 16, FontWeight = FontWeights.SemiBold, TextWrapping = TextWrapping.Wrap };
        var fingerprint = new TextBlock { FontFamily = new System.Windows.Media.FontFamily("Consolas"), TextWrapping = TextWrapping.Wrap };
        var remainingAddresses = new TextBlock { TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 4, 0, 4) };
        var addressOptions = Disclosure(HostSymbol.Address, Stack(remainingAddresses));
        addressOptions.Header = "其他网络地址";
        const double labelColumnWidth = 88;
        static Grid Field(string caption, FrameworkElement content)
        {
            var row = new Grid { Margin = new Thickness(0, 8, 0, 8) };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(labelColumnWidth) });
            row.ColumnDefinitions.Add(new ColumnDefinition { MaxWidth = 420 });
            var label = new TextBlock { Text = caption, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 12, 0), TextWrapping = TextWrapping.Wrap };
            label.SetResourceReference(TextBlock.ForegroundProperty, "MutedBrush");
            row.Children.Add(label);
            Grid.SetColumn(content, 1);
            row.Children.Add(content);
            return row;
        }
        
        bool loaded = false;
        bool masking = false;
        void Mask()
        {
            masking = true;
            if (plain.Visibility == Visibility.Visible) password.Password = plain.Text;
            plain.Clear();
            plain.Visibility = Visibility.Collapsed;
            password.Visibility = Visibility.Visible;
            reveal.Content = "显示";
            AutomationProperties.SetName(reveal, "显示连接密码");
            masking = false;
        }
        reveal.Click += async (_, _) => {
            if (plain.Visibility == Visibility.Visible) { Mask(); return; }
            if (password.Password.Length == 0) { passwordStatus.Text = "请先在框内输入连接密码并保存。"; return; }
            if (!await ConfirmSettingsChangeAsync("显示连接密码", "允许在这台电脑上显示连接密码。") || !password.IsVisible || !password.IsEnabled) return;
            plain.Text = password.Password;
            plain.Visibility = Visibility.Visible;
            password.Visibility = Visibility.Collapsed;
            reveal.Content = "隐藏";
            AutomationProperties.SetName(reveal, "隐藏连接密码");
        };
        var save = new Button { Content = "保存密码", IsEnabled = false, Visibility = Visibility.Collapsed };
        bool saving = false;
        void Edited()
        {
            if (!loaded || saving || masking) return;
            passwordStatus.Text = "密码已修改，保存后生效。";
            save.Visibility = Visibility.Visible;
            save.IsEnabled = true;
        }
        password.PasswordChanged += (_, _) => Edited();
        plain.TextChanged += (_, _) => { if (plain.IsVisible) Edited(); };
        var allowPublic = new CheckBox { Content = "允许公网直连", MinHeight = 32, VerticalContentAlignment = VerticalAlignment.Center };
        allowPublic.ToolTip = "允许其他网络上的设备直接连接。关闭后仍可在同一局域网连接。";
        AutomationProperties.SetHelpText(allowPublic, (string)allowPublic.ToolTip);
        var publicStatus = new TextBlock { TextWrapping = TextWrapping.Wrap, Visibility = Visibility.Collapsed };
        publicStatus.SetResourceReference(TextBlock.ForegroundProperty, "WarningBrush");
        var prepareRecovery = new Button { Content = "生成或更换恢复码" };
        var useRecovery = new Button { Content = "使用恢复码开启" };
        var revokeRecovery = new Button { Content = "作废恢复码" };
        var recoveryStatus = new TextBlock { TextWrapping = TextWrapping.Wrap };
        var recoverySettings = Disclosure(HostSymbol.Shield, Stack(recoveryStatus, Buttons(prepareRecovery, useRecovery, revokeRecovery)));
        recoverySettings.Header = "公网直连恢复码";
        bool changingPublic = false;
        recoverySettings.Expanded += (_, _) => RefreshRecovery();

        void PublicMessage(string message)
        {
            publicStatus.Text = message;
            publicStatus.Visibility = Visibility.Visible;
        }

        void RefreshRecovery()
        {
            allowPublic.IsEnabled = prepareRecovery.IsEnabled = !changingPublic;
            useRecovery.IsEnabled = revokeRecovery.IsEnabled = false;
            if (!recoverySettings.IsExpanded) return;
            try
            {
                var prepared = GetDeviceAccess().Authority.HasPublicRecoveryCode;
                useRecovery.IsEnabled = !changingPublic && prepared && allowPublic.IsChecked != true;
                revokeRecovery.IsEnabled = !changingPublic && prepared;
                recoveryStatus.Text = prepared
                    ? "已准备一个一次性恢复码。离开电脑后可以用它开启公网直连。"
                    : "可提前准备一个一次性恢复码，供离开电脑后开启公网直连。";
            }
            catch (Exception error)
            {
                recoveryStatus.Text = "暂时无法读取恢复码状态。";
                _ = _log.ErrorAsync("access.public_recovery_status_failed", "access", "Could not read public access recovery status", error);
            }
        }

        async Task ChangePublicAsync(Func<Task> change)
        {
            if (changingPublic) return;
            changingPublic = true;
            publicStatus.Visibility = Visibility.Collapsed;
            RefreshRecovery();
            try { await change(); }
            catch (Exception error)
            {
                PublicMessage("操作失败。请在「本机服务与诊断」查看运行日志。");
                _ = _log.ErrorAsync("access.public_settings_failed", "access", "Could not change public access settings", error);
            }
            finally
            {
                changingPublic = false;
                allowPublic.IsChecked = _deviceAccess?.PublicEnabled == true;
                RefreshRecovery();
            }
        }

        async Task ApplyPublicAsync(bool enable)
        {
            await GetDeviceAccess().SetPublicAsync(enable, CancellationToken.None);
            RefreshInviteRoute();
        }
        var devices = new ListBox { HorizontalAlignment = System.Windows.HorizontalAlignment.Stretch, DisplayMemberPath = nameof(ConnectedDevice.DisplayLabel) };
        devices.SetResourceReference(StyleProperty, "SegmentedPillListBoxStyle");
        var deviceStatus = new TextBlock();
        var trust = new Button { Content = "设为信任", IsEnabled = false };
        var remove = new Button { Content = "移除", IsEnabled = false };
        var refresh = new Button { Content = "刷新" };

        void Refresh()
        {
            try
            {
                var previous = (devices.SelectedItem as ConnectedDevice)?.KeyFingerprint;
                var access = GetDeviceAccess();
                allowPublic.IsChecked = access.PublicEnabled;
                RefreshRecovery();
                var addresses = System.Net.NetworkInformation.NetworkInterface.GetAllNetworkInterfaces()
                    .Where(n => n.OperationalStatus == System.Net.NetworkInformation.OperationalStatus.Up &&
                        n.NetworkInterfaceType != System.Net.NetworkInformation.NetworkInterfaceType.Loopback)
                    .OrderByDescending(n => n.GetIPProperties().GatewayAddresses.Count != 0 &&
                        n.GetIPProperties().UnicastAddresses.Any(a => a.Address.AddressFamily == System.Net.Sockets.AddressFamily.InterNetwork &&
                            IsLanAddress(a.Address)))
                    .SelectMany(n => n.GetIPProperties().UnicastAddresses).Select(a => a.Address)
                    .Where(a => a.AddressFamily == System.Net.Sockets.AddressFamily.InterNetwork).Distinct().ToArray();
                address.Text = addresses.FirstOrDefault()?.ToString() ?? "—";
                remainingAddresses.Text = string.Join("   ·   ", addresses.Skip(1));
                addressOptions.Visibility = addresses.Length > 1 ? Visibility.Visible : Visibility.Collapsed;
                fingerprint.Text = access.HostKey[..16];
                if (!loaded)
                {
                    var credentialTarget = "PiuLink/ConnectionPassword/" + access.HostKey;
                    var saved = new WindowsCredentialStore().Read(credentialTarget);
                    if (saved is not null && access.Authority.MatchesConfiguredPassword(saved.Secret)) password.Password = saved.Secret;
                    else if (access.Authority.HasPassword) passwordStatus.Text = "已有密码继续有效。重新输入并保存后可查看。";
                    loaded = true;
                }
                var rows = access.Authority.GetDevices();
                devices.ItemsSource = rows;
                devices.SelectedItem = rows.FirstOrDefault(device => device.KeyFingerprint == previous);
                if (devices.SelectedItem is null) deviceStatus.Text = $"已连接 {rows.Length} 台设备";
            }
            catch (Exception error) { deviceStatus.Text = "设备列表暂不可用。"; _ = _log.WriteAsync(error.GetType().Name); }
        }

        devices.SelectionChanged += (_, _) =>
        {
            var selected = devices.SelectedItem as ConnectedDevice;
            trust.IsEnabled = remove.IsEnabled = selected is not null;
            trust.Content = selected?.Trusted == true ? "取消信任" : "设为信任";
            if (selected is not null) deviceStatus.Text = selected.Trusted ? "已信任 · 验证设备身份后免密" : "每次连接需授权 · 可由主机仅允许本次";
        };
        refresh.Click += (_, _) => Refresh();
        save.Click += async (_, _) =>
        {
            Mask();
            string candidate = password.Password;
            if (!DeviceAccessAuthority.ValidPassword(candidate)) {
                passwordStatus.Text = "请输入 8 到 128 个字符，不能全为空白或包含控制字符。";
                return;
            }
            saving = true;
            bool applied = false;
            password.IsEnabled = reveal.IsEnabled = save.IsEnabled = false;
            try
            {
                if (await EnsureHostReadyForInviteAsync(CancellationToken.None) is { } readyError)
                {
                    passwordStatus.Text = readyError;
                    return;
                }
                // Setting or resetting the connection password locally must never lock out the local host user.
                var access = GetDeviceAccess();
                await access.SetPasswordAsync(candidate, CancellationToken.None);
                applied = true;
                try { new WindowsCredentialStore().Write("PiuLink/ConnectionPassword/" + access.HostKey, new("local", candidate)); }
                catch (System.ComponentModel.Win32Exception) { passwordStatus.Text = "密码已生效，Windows 未能保存可查看的副本。"; return; }
                passwordStatus.Text = "连接密码已保存。";
            }
            catch (ArgumentException) { passwordStatus.Text = "请输入 8 到 128 个字符的密码。"; }
            catch (InvalidOperationException error)
            {
                passwordStatus.Text = error.Message;
                PiuLink.Diagnostics.DiagnosticUpload.ConnectionFailure("host", error, port: RustHostPortConfig.HttpPort);
                _ = _log.WriteAsync("SetPassword failed: " + error.GetType().Name);
            }
            catch (Exception error)
            {
                passwordStatus.Text = "保存密码失败，请稍后重试。";
                PiuLink.Diagnostics.DiagnosticUpload.ConnectionFailure("host", error, port: RustHostPortConfig.HttpPort);
                _ = _log.WriteAsync(error.GetType().Name);
            }
            finally {
                saving = false;
                password.IsEnabled = reveal.IsEnabled = true;
                save.IsEnabled = !applied;
                save.Visibility = applied ? Visibility.Collapsed : Visibility.Visible;
            }
        };
        allowPublic.Click += async (_, _) => await ChangePublicAsync(async () =>
        {
            bool enable = allowPublic.IsChecked == true;
            if (!await ConfirmSettingsChangeAsync(enable ? "允许公网直连" : "关闭公网直连",
                    enable ? "允许从公网地址请求连接这台电脑。" : "停止从公网地址请求直连。"))
            {
                PublicMessage("公网直连设置未更改。请使用本机连接密码或在本机确认。");
                return;
            }
            await ApplyPublicAsync(enable);
        });
        prepareRecovery.Click += async (_, _) => await ChangePublicAsync(async () =>
        {
            if (!await ConfirmSettingsChangeAsync("生成一次性恢复码", "生成后请由电脑机主妥善保存。使用新恢复码将替换旧码。"))
                return;
            var code = new System.Windows.Controls.TextBox { Text = GetDeviceAccess().Authority.PreparePublicRecoveryCode(), IsReadOnly = true, IsUndoEnabled = false };
            var close = new Button { Content = "关闭", IsCancel = true };
            var dialog = PiuLink.Desktop.DesktopDialog.Create(InteractionWindow, "一次性恢复码",
                Stack(new TextBlock { Text = "此码只显示一次。请保存到自己的密码管理器。", TextWrapping = TextWrapping.Wrap }, code, close));
            try { dialog.ShowDialog(); }
            finally { code.Clear(); }
        });
        useRecovery.Click += async (_, _) => await ChangePublicAsync(async () =>
        {
            var input = new PasswordBox { MaxLength = 32 };
            var confirm = new Button { Content = "开启公网直连", IsDefault = true };
            var cancel = new Button { Content = "取消", IsCancel = true };
            var dialog = PiuLink.Desktop.DesktopDialog.Create(InteractionWindow, "使用一次性恢复码",
                Stack(new TextBlock { Text = "输入机主此前保存的恢复码。开启后，公网设备可以请求连接。", TextWrapping = TextWrapping.Wrap },
                    input, Buttons(cancel, confirm)));
            confirm.Click += (_, _) => dialog.DialogResult = true;
            dialog.Loaded += (_, _) => input.Focus();
            try
            {
                if (dialog.ShowDialog() != true) return;
                if (!await GetDeviceAccess().EnablePublicWithRecoveryCodeAsync(input.Password, CancellationToken.None))
                {
                    PublicMessage("恢复码无效或已使用，公网直连设置未更改。");
                    return;
                }
                RefreshInviteRoute();
                _ = _log.InfoAsync("access.public_recovery_used", "access", "Public direct access enabled using a recovery code");
            }
            finally { input.Clear(); }
        });
        revokeRecovery.Click += async (_, _) => await ChangePublicAsync(async () =>
        {
            if (await ConfirmSettingsChangeAsync("作废恢复码", "之前保存的恢复码将立即失效。"))
                GetDeviceAccess().Authority.RevokePublicRecoveryCode();
        });
        trust.Click += async (_, _) =>
        {
            if (devices.SelectedItem is not ConnectedDevice selected) return;
            trust.IsEnabled = false;
            try
            {
                var action = selected.Trusted ? "取消信任" : "设为信任";
                var effect = selected.Trusted ? "下次连接需要重新授权。" : "以后它可以免密远控这台电脑。只信任自己管理的设备。";
                if (!await ConfirmSettingsChangeAsync(action, $"{selected.Name} · 设备标识 {selected.KeyFingerprint[..12]}。{effect}")) {
                    deviceStatus.Text = "设备信任状态未更改。";
                    return;
                }
                if (!await GetDeviceAccess().ChangeTrustAsync(selected.KeyFingerprint, !selected.Trusted, CancellationToken.None))
                    deviceStatus.Text = "设备信任状态未能更新。";
                else Refresh();
            }
            catch (Exception error) { deviceStatus.Text = "设备信任状态未能更新。"; _ = _log.WriteAsync(error.GetType().Name); }
            finally { trust.IsEnabled = devices.SelectedItem is not null; }
        };
        remove.Click += async (_, _) =>
        {
            if (devices.SelectedItem is not ConnectedDevice selected) return;
            remove.IsEnabled = false;
            try
            {
                if (!await ConfirmSettingsChangeAsync("移除设备", $"{selected.Name} · 设备标识 {selected.KeyFingerprint[..12]}。将删除这台设备的连接记录。")) { deviceStatus.Text = "设备记录已保留。"; return; }
                if (!await GetDeviceAccess().RemoveAsync(selected.KeyFingerprint, CancellationToken.None))
                    deviceStatus.Text = "无法移除此设备。";
                else Refresh();
            }
            catch (Exception error) { deviceStatus.Text = "无法移除此设备。"; _ = _log.WriteAsync(error.GetType().Name); }
            finally { remove.IsEnabled = devices.SelectedItem is not null; }
        };

        var passwordControls = new Grid();
        passwordControls.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        passwordControls.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        foreach (System.Windows.Controls.Control field in new System.Windows.Controls.Control[] { password, plain }) {
            field.Height = 40;
            field.Padding = new Thickness(10, 3, 60, 3);
            field.VerticalContentAlignment = VerticalAlignment.Center;
        }
        save.HorizontalAlignment = System.Windows.HorizontalAlignment.Left;
        save.Margin = new Thickness(0, 6, 0, 0);
        Grid.SetRow(save, 1);
        passwordControls.Children.Add(password);
        passwordControls.Children.Add(plain);
        passwordControls.Children.Add(reveal);
        passwordControls.Children.Add(save);
        var actions = Buttons(refresh, trust, remove);
        actions.HorizontalAlignment = System.Windows.HorizontalAlignment.Left;
        var trustSettings = Disclosure(HostSymbol.Shield, Stack(
            Field("已连接设备", devices),
            Field("授权状态", deviceStatus),
            Field("设备操作", actions)));
        trustSettings.Header = "已连接设备与信任";
        trustSettings.Expanded += (_, _) => Refresh();
        AutomationProperties.SetName(devices, "已连接设备");
        var customPortToggle = new CheckBox
        {
            Content = $"启用高级自定义被控端口（默认 {RustHostPortConfig.DefaultHttpPort}）",
            IsChecked = RustHostPortConfig.HttpPort != RustHostPortConfig.DefaultHttpPort,
            MinHeight = 32,
            VerticalContentAlignment = VerticalAlignment.Center
        };
        var customPortInput = new System.Windows.Controls.TextBox
        {
            Text = RustHostPortConfig.HttpPort.ToString(),
            Width = 120,
            IsEnabled = customPortToggle.IsChecked == true
        };
        var applyPortButton = new Button { Content = "应用端口" };
        var portStatus = new TextBlock { TextWrapping = TextWrapping.Wrap };
        portStatus.SetResourceReference(TextBlock.ForegroundProperty, "MutedBrush");
        customPortToggle.Click += async (_, _) =>
        {
            bool custom = customPortToggle.IsChecked == true;
            customPortInput.IsEnabled = custom;
            if (!custom)
            {
                if (!await ConfirmSettingsChangeAsync("恢复默认端口", $"将本机被控端口恢复为默认 {RustHostPortConfig.DefaultHttpPort}。"))
                {
                    customPortToggle.IsChecked = RustHostPortConfig.HttpPort != RustHostPortConfig.DefaultHttpPort;
                    customPortInput.IsEnabled = customPortToggle.IsChecked == true;
                    return;
                }
                var previousAdmin = RustHostPortConfig.AdminPort;
                RustHostPortConfig.SetConfiguredHttpPort(null);
                customPortInput.Text = RustHostPortConfig.DefaultHttpPort.ToString();
                portStatus.Text = $"已恢复默认端口 {RustHostPortConfig.DefaultHttpPort}，正在应用到串流引擎。";
                UpdateMatteHomeSummary();
                if (RustHostPortConfig.AdminPort != previousAdmin && ReadSunshineCredential() is { } cred)
                    _ = RestartEngineOnPortAsync(previousAdmin, cred, CancellationToken.None);
                portStatus.Text += await FirewallStatusAsync();
            }
        };
        applyPortButton.Click += async (_, _) =>
        {
            int? nextPort = null;
            if (customPortToggle.IsChecked == true)
            {
                if (!int.TryParse(customPortInput.Text.Trim(), out var parsed) || !RustHostPortConfig.IsValidBasePort(parsed))
                {
                    portStatus.Text = $"请输入 {RustHostPortConfig.MinPort} 到 {RustHostPortConfig.MaxPort} 之间的端口。";
                    return;
                }
                nextPort = parsed;
            }
            if (!await ConfirmSettingsChangeAsync("应用被控端口",
                nextPort is int p ? $"将本机被控基础端口设为 {p}。" : $"将本机被控基础端口恢复为 {RustHostPortConfig.DefaultHttpPort}。"))
                return;
            var previousAdmin = RustHostPortConfig.AdminPort;
            RustHostPortConfig.SetConfiguredHttpPort(nextPort);
            portStatus.Text = nextPort is int savedPort
                ? $"已保存自定义基础端口 {savedPort}（管理端口 {RustHostPortConfig.AdminPort}）。"
                : $"已恢复默认端口 {RustHostPortConfig.DefaultHttpPort}。";
            UpdateMatteHomeSummary();
            if (RustHostPortConfig.AdminPort != previousAdmin && ReadSunshineCredential() is { } cred)
                _ = RestartEngineOnPortAsync(previousAdmin, cred, CancellationToken.None);
            portStatus.Text += await FirewallStatusAsync();
        };
        static async Task<string> FirewallStatusAsync()
        {
            var health = await new FirewallProbe(new ProcessRunner()).ApplyConfiguredPortsAsync();
            return health.IsReady
                ? " 防火墙规则已就绪。"
                : $" 防火墙需要检查：{health.Summary}。{health.Detail} 请使用管理员权限运行 Host 的 set-port 命令，或按新端口调整此程序的入站规则。";
        }
        var portRow = new StackPanel { Orientation = System.Windows.Controls.Orientation.Horizontal, Margin = new Thickness(0, 6, 0, 6) };
        portRow.Children.Add(customPortInput);
        applyPortButton.Margin = new Thickness(8, 0, 0, 0);
        portRow.Children.Add(applyPortButton);
        var portSettings = Disclosure(HostSymbol.Address, Stack(
            new TextBlock
            {
                Text = $"仅高级玩家需要更改。默认使用 PiuLink 专用端口 {RustHostPortConfig.DefaultHttpPort}，修改后将自动派生 HTTPS/RTSP/媒体端口。",
                TextWrapping = TextWrapping.Wrap
            },
            customPortToggle, portRow, portStatus));
        portSettings.Header = "高级自定义端口";

        var statusSnap = ReadNativeHostSettingsSnapshot();
        var runtimeSummary = new TextBlock
        {
            Text = $"监听端口 :{statusSnap.HostPort} · 局域网 {string.Join(" / ", statusSnap.Addresses.Take(2))} · " +
                   $"{(statusSnap.VddEnabled ? "超级屏开" : statusSnap.VddInstalled ? "超级屏就绪" : "物理屏")} · " +
                   $"{(statusSnap.SshRunning ? "OpenSSH开" : "OpenSSH关")} · {FormatAuthorizedCount(statusSnap.AuthorizedDeviceCount)} · " +
                   $"串流 {statusSnap.ActiveStreamCount}",
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 2, 0, 8)
        };
        runtimeSummary.SetResourceReference(TextBlock.ForegroundProperty, "MutedBrush");
        var passwordFields = Stack(passwordControls, passwordStatus);
        _identityFields = Stack(Heading("本机地址与标识"), Field("本机 IP", address), Field("主机标识", fingerprint), addressOptions, portSettings);
        _identityFields.Focusable = true;
        System.Windows.Input.KeyboardNavigation.SetIsTabStop(_identityFields, false);
        AutomationProperties.SetName(_identityFields, "本机地址与标识");
        var settings = Stack(
            Heading("运行状态与连接权限"), runtimeSummary, allowPublic, publicStatus, recoverySettings,
            Field("连接密码", passwordFields),
            _identityFields, trustSettings);
        if (StoreDistribution.IsStore) allowPublic.Visibility = publicStatus.Visibility = recoverySettings.Visibility = Visibility.Collapsed;
        AutomationProperties.SetName(password, "连接密码");
        AutomationProperties.SetName(plain, "连接密码（可见）");
        AutomationProperties.SetLiveSetting(passwordStatus, AutomationLiveSetting.Polite);
        AutomationProperties.SetLiveSetting(publicStatus, AutomationLiveSetting.Polite);
        passwordStatus.TextWrapping = TextWrapping.Wrap;
        passwordStatus.SetResourceReference(TextBlock.ForegroundProperty, "MutedBrush");
        settings.IsVisibleChanged += (_, _) => { if (settings.IsVisible) Refresh(); else Mask(); };
        return settings;
    }

    private static bool IsLanAddress(System.Net.IPAddress address)
    {
        var bytes = address.GetAddressBytes();
        return bytes.Length == 4 && (bytes[0] == 10 || (bytes[0] == 192 && bytes[1] == 168) ||
            (bytes[0] == 172 && bytes[1] >= 16 && bytes[1] <= 31));
    }

    internal sealed record NativeHostSettingsSnapshot(
        bool HasPassword,
        bool PublicEnabled,
        int HostPort,
        string[] Addresses,
        string? HostFingerprint,
        int? AuthorizedDeviceCount,
        bool AutoStart,
        bool SilentStart,
        bool RecoverWindows,
        bool SessionGuardian,
        bool VddInstalled,
        bool VddEnabled,
        string VddStatus,
        bool MicReady,
        bool MicHasPackage,
        string MicStatus,
        bool TailscaleReady,
        string? TailscaleIp,
        bool SshRunning,
        string SshStatus,
        string SshUsername,
        int SshPort,
        int ActiveStreamCount,
        bool CompanionListening,
        bool FileTransferListening,
        string FileInbox);

    internal enum NativeDeviceResult { Changed, Declined, Stale }

    internal ConnectedDevice[] NativeAuthorizedDevices() => GetDeviceAccess().Authority.GetDevices();

    internal async Task<string?> RevealNativeHostPasswordAsync(CancellationToken token)
    {
        var access = GetDeviceAccess();
        if (!access.Authority.HasPassword || !await ConfirmSettingsChangeAsync(
                "显示连接密码", "允许将连接密码显示或复制到本机控制端。", token))
            return null;
        return await Task.Run(() => {
            token.ThrowIfCancellationRequested();
            var saved = new WindowsCredentialStore().Read("PiuLink/ConnectionPassword/" + access.HostKey);
            return saved is not null && access.Authority.MatchesConfiguredPassword(saved.Secret)
                ? saved.Secret : null;
        }, token);
    }

    internal NativeHostSettingsSnapshot ReadNativeHostSettingsSnapshot()
    {
        var port = RustHostPortConfig.HttpPort;
        string[] addresses = [];
        try
        {
            addresses = System.Net.NetworkInformation.NetworkInterface.GetAllNetworkInterfaces()
                .Where(n => n.OperationalStatus == System.Net.NetworkInformation.OperationalStatus.Up &&
                    n.NetworkInterfaceType != System.Net.NetworkInformation.NetworkInterfaceType.Loopback)
                .OrderByDescending(n => n.GetIPProperties().GatewayAddresses.Count != 0 &&
                    n.GetIPProperties().UnicastAddresses.Any(a =>
                        a.Address.AddressFamily == System.Net.Sockets.AddressFamily.InterNetwork && IsLanAddress(a.Address)))
                .SelectMany(n => n.GetIPProperties().UnicastAddresses).Select(a => a.Address)
                .Where(a => a.AddressFamily == System.Net.Sockets.AddressFamily.InterNetwork)
                .Select(a => a.ToString())
                .Distinct()
                .ToArray();
        }
        catch { }

        bool hasPassword = false;
        bool publicEnabled = false;
        string? hostFingerprint = null;
        try
        {
            var access = GetDeviceAccess();
            hasPassword = access.Authority.HasPassword;
            publicEnabled = access.PublicEnabled;
            hostFingerprint = access.HostKey.Length >= 16 ? access.HostKey[..16] : access.HostKey;
        }
        catch { }

        bool autoStart = AutoStartCheck?.IsChecked == true;
        bool silentStart = HostPreferences.StartSilently;
        bool recoverWindows = HostPreferences.RecoverWindowsWhenDisplayDisappears;
        bool sessionGuardian = HostPreferences.SessionGuardianEnabled;

        bool vddInstalled = _virtualDisplayStatus?.Installed == true;
        bool vddEnabled = _virtualDisplayStatus?.Enabled == true;
        string vddStatus = !string.IsNullOrWhiteSpace(VirtualDisplayManagerStatusText?.Text)
            ? VirtualDisplayManagerStatusText.Text
            : vddInstalled
                ? (vddEnabled ? "超级隐私屏已启用" : "虚拟屏驱动已安装（当前关闭）")
                : "尚未安装虚拟显示驱动 (MttVDD)";

        var foundationDisplay = PiuLink.Host.Core.Sunshine.FoundationVirtualDisplay.Probe();
        if (foundationDisplay == PiuLink.Host.Core.Sunshine.FoundationVirtualDisplay.ControlStatus.Ready)
            vddStatus += " · ZakoVDD 已就绪，可选择已启用的 Zako HDR 屏幕";
        else if (foundationDisplay == PiuLink.Host.Core.Sunshine.FoundationVirtualDisplay.ControlStatus.AccessDenied)
            vddStatus += " · ZakoVDD 控制接口需要额外权限";
        else if (foundationDisplay == PiuLink.Host.Core.Sunshine.FoundationVirtualDisplay.ControlStatus.Unreachable)
            vddStatus += " · ZakoVDD 控制接口不可访问";

        bool micHasPackage = VirtualMicrophoneDevice.HasPackage;
        bool micReady = VirtualMicrophoneDevice.HasNativeDriver &&
            InstallMicrophoneDeviceButton?.Visibility != Visibility.Visible;
        string micStatus = !string.IsNullOrWhiteSpace(MicrophoneDeviceStatus?.Text)
            ? MicrophoneDeviceStatus.Text
            : micReady
                ? "虚拟麦克风已就绪"
                : micHasPackage
                    ? "已随附安装包，可在下方点击安装虚拟麦克风"
                    : "尚未签名捆绑，等待微软 WHCP 认证签名";

        if (!string.IsNullOrWhiteSpace(UsbInputDeviceStatus?.Text))
            micStatus += "  " + UsbInputDeviceStatus.Text;

        bool tailscaleReady = _snapshot?.Tailscale.State == Core.Models.ComponentState.Ready;
        string? tailscaleIp = _snapshot?.TailscaleIp;

        var sshDefaults = SshDefaults.Read();
        string sshStatus = !string.IsNullOrWhiteSpace(SshTerminalStatusText?.Text)
            ? SshTerminalStatusText.Text
            : "正在检测 OpenSSH 状态…";
        bool sshRunning = sshStatus.Contains("已启动", StringComparison.Ordinal) ||
            sshStatus.Contains("Running", StringComparison.OrdinalIgnoreCase);

        int activeStreamCount = _sunshineOverview?.ActiveStreamCount ?? 0;
        bool companionListening = _displayCompanion?.IsListening == true;
        bool fileTransferListening = _fileTransferServer?.BoundEndpoint is not null;
        string fileInbox = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
            "Downloads",
            "PiuLink");

        return new(
            hasPassword,
            publicEnabled,
            port,
            addresses,
            hostFingerprint,
            _knownAuthorizedDeviceCount,
            autoStart,
            silentStart,
            recoverWindows,
            sessionGuardian,
            vddInstalled,
            vddEnabled,
            vddStatus,
            micReady,
            micHasPackage,
            micStatus,
            tailscaleReady,
            tailscaleIp,
            sshRunning,
            sshStatus,
            sshDefaults.Username,
            sshDefaults.Port,
            activeStreamCount,
            companionListening,
            fileTransferListening,
            fileInbox);
    }

    internal Task SetNativeHostPrefAsync(string name, bool value, CancellationToken token)
    {
        token.ThrowIfCancellationRequested();
        switch (name)
        {
            case "autoStart":
                if (_trayAutoStart.Checked != value)
                    _trayAutoStart.PerformClick();
                if (AutoStartCheck is not null)
                    AutoStartCheck.IsChecked = _trayAutoStart.Checked;
                break;
            case "silentStart":
                if (_trayStartSilently.Checked != value)
                    _trayStartSilently.PerformClick();
                if (SilentStartCheck is not null)
                    SilentStartCheck.IsChecked = _trayStartSilently.Checked;
                break;
            case "recoverWindows":
                HostPreferences.RecoverWindowsWhenDisplayDisappears = value;
                if (RecoverWindowsWhenDisplayDisappearsCheckBox is not null)
                    RecoverWindowsWhenDisplayDisappearsCheckBox.IsChecked = value;
                break;
            case "sessionGuardian":
                HostPreferences.SessionGuardianEnabled = value;
                if (SessionGuardianCheckBox is not null)
                    SessionGuardianCheckBox.IsChecked = value;
                break;
            default:
                throw new InvalidOperationException("未知的被控端偏好开关。");
        }
        SyncHomeBentoTiles();
        UpdateMatteHomeSummary();
        return Task.CompletedTask;
    }

    internal async Task ExecuteNativeHostActionAsync(string action, string? password, CancellationToken token)
    {
        token.ThrowIfCancellationRequested();
        var requiredLabel = action switch
        {
            "enableSsh" => "开启 OpenSSH 远程终端",
            "disableSsh" => "关闭 OpenSSH 远程终端",
            "disableVdd" => "停用虚拟超级屏",
            "wingetVdd" => "安装虚拟显示驱动 (WinGet)",
            "openHostConsole" => "打开独立 Host 控制台",
            _ => null
        };
        if (requiredLabel is not null)
        {
            await VerifyControllerPasswordIfRequiredAsync(GetDeviceAccess(), password, requiredLabel, token);
        }

        switch (action)
        {
            case "refreshStatus":
                await RefreshAsync();
                LoadVirtualDisplayStatus();
                await RefreshSshTerminalStatusAsync();
                await ConfigureMicrophoneDeviceAsync(automatic: true);
                break;
            case "createVdd":
                await RunCreateVirtualDisplayAsync(throwOnBlocked: true);
                break;
            case "disableVdd":
                await RunDisableVirtualDisplayAsync(throwOnBlocked: true);
                break;
            case "wingetVdd":
            {
                await _virtualDisplayControl.InstallFromWinGetAsync(token);
                LoadVirtualDisplayStatus();
                await RefreshAsync();
                break;
            }
            case "openVddReleases":
                Process.Start(new ProcessStartInfo(OfficialLinks.VirtualDisplayDriverReleases)
                {
                    UseShellExecute = true
                });
                break;
            case "recoverWindows":
                WindowPlacementService.RecoverOffscreenApplicationWindows();
                break;
            case "repairDesktop":
                await DisplayRecoveryJournal.RepairDesktopAsync();
                break;
            case "disconnectStream":
                await DisconnectActiveOrRetainedSessionAsync(confirmWhenStreaming: false, showDialogOnError: false);
                break;
            case "installMic":
                await ConfigureMicrophoneDeviceAsync(automatic: false);
                break;
            case "openSoundSettings":
                Process.Start(new ProcessStartInfo("ms-settings:sound") { UseShellExecute = true });
                break;
            case "enableSsh":
                await SshTerminalSetup.SetOpenSshAsync(true);
                await RefreshSshTerminalStatusAsync();
                break;
            case "disableSsh":
                await SshTerminalSetup.SetOpenSshAsync(false);
                await RefreshSshTerminalStatusAsync();
                break;
            case "openWebAccess":
                _ = Dispatcher.BeginInvoke(new Action(() =>
                {
                    ShowHostWindowFromTray();
                    OpenWebAccess(this, new RoutedEventArgs());
                }));
                break;
            case "openSendFiles":
                _ = Dispatcher.BeginInvoke(new Action(() => SendFilesToPhone()));
                break;
            case "openInbox":
            {
                var inbox = Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                    "Downloads",
                    "PiuLink");
                Directory.CreateDirectory(inbox);
                Process.Start(new ProcessStartInfo("explorer.exe", inbox) { UseShellExecute = true });
                break;
            }
            case "openHostLogs":
                Directory.CreateDirectory(_log.DirectoryPath);
                Process.Start(new ProcessStartInfo("explorer.exe", _log.DirectoryPath) { UseShellExecute = true });
                break;
            case "openHostConsole":
                _ = Dispatcher.BeginInvoke(new Action(() =>
                {
                    SetConsoleMode(showConsole: true);
                    ShowHostWindowFromTray();
                }));
                break;
            default:
                throw new InvalidOperationException("不支持的被控端操作。");
        }
        UpdateMatteHomeSummary();
    }

    internal async Task SetNativePublicAsync(bool enabled, string? password, CancellationToken token)
    {
        var access = GetDeviceAccess();
        await VerifyControllerPasswordIfRequiredAsync(access, password, "修改公网直连设置", token);
        await access.SetPublicAsync(enabled, token);
        RefreshInviteRoute();
        UpdateMatteHomeSummary();
    }

    internal async Task SetNativePasswordAsync(string? currentPassword, string newPassword, CancellationToken token)
    {
        if (!DeviceAccessAuthority.ValidPassword(newPassword))
            throw new InvalidOperationException("请输入 8 到 128 个字符的连接密码，不能全为空白或包含控制字符。");
        var access = GetDeviceAccess();
        await access.SetPasswordAsync(newPassword, token);
        try { new WindowsCredentialStore().Write("PiuLink/ConnectionPassword/" + access.HostKey, new("local", newPassword)); }
        catch (System.ComponentModel.Win32Exception) { }
    }

    internal async Task SetNativeHostPortAsync(int? port, string? password, CancellationToken token)
    {
        var access = GetDeviceAccess();
        await VerifyControllerPasswordIfRequiredAsync(access, password, "修改被控端口", token);
        if (port is int value && !RustHostPortConfig.IsValidBasePort(value))
            throw new InvalidOperationException($"端口必须在 {RustHostPortConfig.MinPort} 到 {RustHostPortConfig.MaxPort} 之间。");

        var previousAdminPort = RustHostPortConfig.AdminPort;
        RustHostPortConfig.SetConfiguredHttpPort(port);
        UpdateMatteHomeSummary();
        UpdateHeroConnectionClarity();

        if (RustHostPortConfig.AdminPort != previousAdminPort && ReadSunshineCredential() is { } credential)
        {
            await RestartEngineOnPortAsync(previousAdminPort, credential, token);
        }
        if (_inviteSession is not null)
        {
            DisableInvitation();
            EnableInvitation();
        }
    }

    private static async Task RestartEngineOnPortAsync(int previousAdminPort, SunshineDeviceCredential credential, CancellationToken token)
    {
        try
        {
            using var restartCts = CancellationTokenSource.CreateLinkedTokenSource(token);
            restartCts.CancelAfter(TimeSpan.FromSeconds(6));
            var handler = new HttpClientHandler
            {
                UseProxy = false,
                ServerCertificateCustomValidationCallback = (request, _, _, _) => request.RequestUri?.IsLoopback == true
            };
            using var http = new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(5) };
            using var api = new SunshineApiClient(http, new Uri($"https://127.0.0.1:{previousAdminPort}/"));
            await api.RestartAsync(credential.Username, credential.Secret, restartCts.Token);
        }
        catch { }
    }

    private static async Task VerifyControllerPasswordIfRequiredAsync(DeviceAccessCoordinator access, string? password, string actionLabel, CancellationToken token)
    {
        if (!access.Authority.HasPassword) return;
        if (string.IsNullOrEmpty(password))
            throw new InvalidOperationException($"请输入本机连接密码以确认「{actionLabel}」。");
        var check = await Task.Run(() => access.Authority.CheckConfiguredPasswordRateLimited(password), token);
        if (check == LocalPasswordCheckStatus.RateLimited)
            throw new InvalidOperationException("密码尝试次数过多，请一分钟后重试。");
        if (check == LocalPasswordCheckStatus.Rejected)
            throw new InvalidOperationException("连接密码不正确，请重试。");
    }

    internal async Task<NativeDeviceResult> ChangeNativeDeviceAsync(
        string fingerprint, bool? trusted, CancellationToken token, string? password = null)
    {
        var access = GetDeviceAccess();
        var device = access.Authority.GetDevices().FirstOrDefault(row => row.KeyFingerprint == fingerprint);
        if (device is null || trusted == device.Trusted) return NativeDeviceResult.Stale;
        var action = trusted switch { true => "设为信任", false => "取消信任", null => "移除设备" };
        await VerifyControllerPasswordIfRequiredAsync(access, password, action, token);
        token.ThrowIfCancellationRequested();
        var changed = trusted is bool decision
            ? await access.ChangeTrustAsync(fingerprint, decision, token, expectedTrust: device.Trusted)
            : await access.RemoveAsync(fingerprint, token, expectedTrust: device.Trusted);
        UpdateHeroConnectionClarity();
        return changed ? NativeDeviceResult.Changed : NativeDeviceResult.Stale;
    }

    private Task<bool> ConfirmSettingsChangeAsync(string action, string description,
        CancellationToken cancellationToken = default)
    {
        if (cancellationToken.IsCancellationRequested) return Task.FromResult(false);
        var mode = OwnerConfirmation.ForPasswordState(GetDeviceAccess().Authority.HasPassword);
        return Task.FromResult(ConfirmAccess(action, description, action, false, cancellationToken, mode: mode)
            && !cancellationToken.IsCancellationRequested);
    }
}
