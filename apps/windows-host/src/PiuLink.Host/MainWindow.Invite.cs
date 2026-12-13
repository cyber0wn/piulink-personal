using System.Windows;
using PiuLink.Desktop;
using PiuLink.Host.Services;
using PiuLink.Rendezvous;

namespace PiuLink.Host;

public partial class MainWindow
{
    private const string InviteCredential = "PiuLink/AddressInvite/v1";
    private CancellationTokenSource? _inviteSession;
    private HostInvite? _publishedInvite;
    private InviteQrWindow? _inviteQrWindow;
    private bool _inviteAddressRegistered;
    private bool _invitePunchRegistered;
    private string? _currentDeviceId;
    private bool _relayEnabled;
    private string? _lastInviteError;
    internal string? LastInviteError => _lastInviteError;

    private string InviteRouteStatus()
    {
        var idLabel = string.IsNullOrEmpty(_currentDeviceId)
            ? ""
            : $"设备 ID：{DeviceIdProtocol.FormatDeviceId(_currentDeviceId)} · ";
        if (_deviceAccess?.PublicEnabled == false)
            return $"{idLabel}仅局域网直连（如需跨网请在设置中开启允许公网直连）。";
        if (_inviteAddressRegistered && _invitePunchRegistered)
            return _relayEnabled
                ? $"{idLabel}同网优先局域网，跨网 P2P 直连，失败自动走云端中继。"
                : $"{idLabel}同网优先局域网，跨网自动尝试 P2P 直连。";
        return $"{idLabel}正在连接自建信令与中继服务…";
    }

    private void RefreshInviteRoute()
    {
        if (_publishedInvite is null) return;
        InviteStatus.Text = InviteRouteStatus();
        if (_inviteQrWindow is { } window) window.RouteStatus.Text = InviteStatus.Text;
        UpdateMatteHomeSummary();
    }
    private TaskCompletionSource<bool>? _punchApproval;
    private WebAccessWindow? _webAccess;

    private void OpenWebAccess(object sender, RoutedEventArgs e)
    {
        if (StoreDistribution.IsStore) return;
        if (_desktop != null) {
            if (_webAccess == null) {
                _webAccess = new WebAccessWindow();
                _webAccess.Closed += (_, _) => _webAccess = null;
                _browserOptions.Content = TakeBody(_webAccess);
            }
            Reveal(_browserOptions);
            return;
        }
        if (_webAccess is { } existing) { existing.Activate(); return; }
        _webAccess = new WebAccessWindow { Owner = InteractionWindow };
        _webAccess.Closed += (_, _) => _webAccess = null;
        _webAccess.Show();
    }

    private async Task<bool> ApprovePunchAsync(string fingerprint, CancellationToken token)
    {
        // 1. 启用固定密码或临时密码时，客户端已通过服务端密码摘要鉴权，免弹窗自动放行
        if (InvitePreferences.HasActivePassword) return true;
        if (_punchApproval != null) return false;
        var pending = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        _punchApproval = pending;
        PunchApproval.Content = $"允许连接 · {fingerprint[..12]}";
        PunchApproval.Visibility = Visibility.Visible;
        IncomingApprovalBanner.Visibility = Visibility.Visible;
        if (!IsVisible) ShowAccessCenter();
        try { return await pending.Task.WaitAsync(TimeSpan.FromSeconds(20),token); }
        catch (TimeoutException) { return false; }
        finally { IncomingApprovalBanner.Visibility = Visibility.Collapsed; PunchApproval.Visibility = Visibility.Collapsed; _punchApproval = null; }
    }

    private void ApprovePunch_Click(object sender,RoutedEventArgs e) => _punchApproval?.TrySetResult(true);

    private void RestoreInvite()
    {
        if (_isUiPreview || StoreDistribution.IsStore) return;
        try
        {
            var stored = new WindowsCredentialStore().Read(InviteCredential);
            if (_inviteSession == null && stored != null && (stored.Username == "enabled" ||
                stored.Username.StartsWith("https://", StringComparison.OrdinalIgnoreCase) ||
                stored.Username.StartsWith("http://", StringComparison.OrdinalIgnoreCase)))
                _ = MaintainInviteAsync(stored.Secret, stored.Username == "enabled" ? HostInvite.Base : HostInvite.NormalizeService(stored.Username));
            else if (_inviteSession == null && stored == null && DeviceAccessRequested())
                EnableInvitation();
        }
        catch (Exception error) { InviteStatus.Text = error.Message; }
    }

    private void SetInviteButtonText(string label)
    {
        if (InviteButtonLabel is not null)
        {
            InviteButtonLabel.Text = label;
        }
        else if (InviteButton is not null)
        {
            InviteButton.Content = label;
        }
    }

    private async Task<(HostInvite Invite, CancellationTokenSource Session)?> EnsureInvitePublishedAsync()
    {
        if (StoreDistribution.IsStore) { InviteStatus.Text = StoreDistribution.LocalConnectionMessage; return null; }
        if (!ConfirmShareInvite()) return null;
        if (_publishedInvite is { } ready && _inviteSession is { } activeSession && !activeSession.IsCancellationRequested)
        {
            return (ready, activeSession);
        }

        if (_inviteSession != null && _publishedInvite is null && _lastInviteError is not null)
        {
            DisableInvitation();
        }

        if (_inviteSession == null)
        {
            if (await EnsureHostReadyForInviteAsync(CancellationToken.None) is { } readyError)
            {
                InviteStatus.Text = readyError;
                UpdateMatteHomeSummary();
                return null;
            }
            if (DeviceAccessRequested())
            {
                EnableInvitation();
            }
            else
            {
                var service = InvitePreferences.Service;
                var warning = new InviteDialog(true, service, false, null) { Owner = InteractionWindow };
                if (_desktop != null)
                {
                    var tcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
                    ShowInlineInvite(warning, ok => tcs.TrySetResult(ok));
                    if (!await tcs.Task) return null;
                }
                else if (warning.ShowDialog() != true)
                {
                    return null;
                }
                EnableInvitation();
            }
        }

        for (var attempt = 0; attempt < 75; attempt++)
        {
            if (_publishedInvite is { } published && _inviteSession is { } current && !current.IsCancellationRequested)
            {
                return (published, current);
            }
            if (_inviteSession is null || _inviteSession.IsCancellationRequested)
            {
                break;
            }
            await Task.Delay(80);
        }

        return null;
    }

    private async void ShowInviteQr(object sender, RoutedEventArgs e)
    {
        try
        {
            var ensured = await EnsureInvitePublishedAsync();
            if (ensured is not var (invitation, session) || session.IsCancellationRequested) return;
            var dialog = new InviteQrWindow(invitation, _currentDeviceId, () =>
            {
                // 密码变更时立即后台同步一次 9 位设备 ID 摘要
                _ = RegisterCurrentDeviceIdAsync(invitation, session.Token);
            }) { Owner = InteractionWindow };
            dialog.RouteStatus.Text = InviteRouteStatus();
            _inviteQrWindow = dialog;
            using var registration = session.Token.Register(() => Dispatcher.BeginInvoke(new Action(() => { if (dialog.IsVisible) dialog.Close(); })));
            try { if (!session.IsCancellationRequested) dialog.ShowDialog(); }
            finally { _inviteQrWindow = null; }
        }
        catch (Exception error)
        {
            InviteStatus.Text = error.Message;
        }
    }

    private bool _rotatingInvite;

    private async void EnableInviteFromHome_Click(object sender, RoutedEventArgs e)
    {
        if (_rotatingInvite) return;
        _rotatingInvite = true;
        try
        {
            InviteStatus.Text = "正在生成二维码与邀请链接…";
            UpdateMatteHomeSummary();
            if (await EnsureHostReadyForInviteAsync(CancellationToken.None) is { } readyError)
            {
                InviteStatus.Text = readyError;
                UpdateMatteHomeSummary();
                return;
            }
            var ok = await EnableInvitationAndWaitAsync(CancellationToken.None);
            if (!ok) InviteStatus.Text = _lastInviteError ?? "正在启动本机服务，请稍候片刻再试。";
            UpdateMatteHomeSummary();
        }
        catch (Exception error)
        {
            InviteStatus.Text = error.Message;
            UpdateMatteHomeSummary();
        }
        finally
        {
            _rotatingInvite = false;
        }
    }

    private async void RotateInvite_Click(object sender, RoutedEventArgs e)
    {
        if (_rotatingInvite) return;
        _rotatingInvite = true;
        try
        {
            InviteStatus.Text = "正在更换全新的二维码与邀请链接…";
            UpdateMatteHomeSummary();
            if (await EnsureHostReadyForInviteAsync(CancellationToken.None) is { } readyError)
            {
                InviteStatus.Text = readyError;
                UpdateMatteHomeSummary();
                return;
            }
            var ok = await RotateInvitationAndWaitAsync(CancellationToken.None);
            if (!ok) InviteStatus.Text = _lastInviteError ?? "暂时未能生成新邀请，请稍后重试。";
            UpdateMatteHomeSummary();
        }
        catch (Exception error)
        {
            InviteStatus.Text = error.Message;
            UpdateMatteHomeSummary();
        }
        finally
        {
            _rotatingInvite = false;
        }
    }

    private async void Invite_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            var ensured = await EnsureInvitePublishedAsync();
            if (ensured is not var (invite, session) || session.IsCancellationRequested) return;

            var copyText = string.IsNullOrEmpty(_currentDeviceId)
                ? invite.Link
                : $"设备 ID: {DeviceIdProtocol.FormatDeviceId(_currentDeviceId)}\n临时密码: {InvitePreferences.TempPassword}";
            var result = await DesktopClipboard.CopyAsync(InteractionWindow, copyText, session.Token);
            if (result == CopyResult.Canceled || session != _inviteSession || invite != _publishedInvite) return;
            if (result == CopyResult.Copied)
            {
                HideInviteLink();
                InviteStatus.Text = string.IsNullOrEmpty(_currentDeviceId)
                    ? "✓ 连接邀请已复制。"
                    : $"✓ 已复制设备 ID ({DeviceIdProtocol.FormatDeviceId(_currentDeviceId)}) 与临时密码。";
                UpdateMatteHomeSummary();
                if (!DeviceAccessRequested() && _tabletStep == TabletStep.Copy) SetTabletStep(TabletStep.Add);
            }
            else
            {
                InviteStatus.Text = "暂时无法写入剪贴板。可重试，或手动复制下方内容。";
                InviteLinkFallback.Text = copyText;
                InviteLinkFallback.Visibility = Visibility.Visible;
                InviteLinkFallback.Focus();
                InviteLinkFallback.SelectAll();
            }
        }
        catch (Exception error) { InviteStatus.Text = error.Message; }
    }

    private void HideInviteLink()
    {
        InviteLinkFallback.Clear();
        InviteLinkFallback.Visibility = Visibility.Collapsed;
    }

    private async Task MaintainInviteAsync(string owner, string service, bool persistCredential = false)
    {
        if (StoreDistribution.IsStore) return;
        using var session = new CancellationTokenSource();
        _inviteSession = session;
        var token = session.Token;
        Task? punch = null;
        _inviteAddressRegistered = _invitePunchRegistered = false;
        _lastInviteError = null;
        var credentialPersisted = !persistCredential;

        void PersistCredentialOnce()
        {
            if (credentialPersisted) return;
            try
            {
                new WindowsCredentialStore().Write(InviteCredential, new(service == HostInvite.Base ? "enabled" : service, owner));
                credentialPersisted = true;
            }
            catch (Exception ex)
            {
                _ = _log.WriteAsync("Invite credential save failed: " + ex.GetType().Name);
            }
        }

        StopInviteButton.Visibility = Visibility.Visible;
        InviteButton.IsEnabled = false;
        InviteStatus.Text = "正在登记这台电脑的直连地址…";
        try
        {
            var access = DeviceAccessRequested() ? GetDeviceAccess() : null;
            var retrySeconds = 2;
            while (!token.IsCancellationRequested)
            {
                var published = false;
                var localHostPhase = false;
                var configuredPort = PiuLink.Host.Core.Diagnostics.RustHostPortConfig.HttpPort;
                try
                {
                    HostInvite invite;
                    if (access is not null)
                    {
                        localHostPhase = true;
                        var id = await HostInvite.ReadHostIdAsync(System.Net.IPAddress.Loopback, configuredPort, token);
                        localHostPhase = false;
                        invite = HostInvite.FromOwner(owner, id, service)
                            .WithDeviceAccess(owner, access.HostKey, InvitePublisher.LocalCandidates(), configuredPort);
                        token.ThrowIfCancellationRequested();
                        var inviteSecret = Convert.FromHexString(invite.AccessSecret!);
                        try { access.Authority.SetInvitation(inviteSecret, DateTimeOffset.UtcNow.AddMinutes(2)); }
                        finally { System.Security.Cryptography.CryptographicOperations.ZeroMemory(inviteSecret); }
                        _publishedInvite = invite;
                        PersistCredentialOnce();
                        UpdateOverviewQr(invite);
                        SetInviteButtonText("复制连接邀请");
                        InviteButton.IsEnabled = true;
                        RefreshInviteRoute();
                        PreloginInviteBridge.Save(owner, service, access.PublicEnabled);
                        // Start the P2P direct listener immediately instead of blocking on public
                        // directory registration, so transient sign-in network timeouts never stall
                        // incoming P2P reconnects for 30 seconds.
                        if (punch == null || punch.IsCompleted)
                            punch = DirectInviteHost.RunAsync(owner, invite, ApprovePunchAsync, s => _log.WriteAsync(s), token,
                                () => access.PublicEnabled, ready =>
                                {
                                    if (session != _inviteSession || token.IsCancellationRequested || ready == _invitePunchRegistered) return;
                                    _invitePunchRegistered = ready;
                                    RefreshInviteRoute();
                                });
                        try
                        {
                            await InvitePublisher.PublishPresenceAsync(owner, invite, token);
                            var reg = await DeviceIdProtocol.RegisterAsync(
                                service,
                                owner,
                                _currentDeviceId,
                                invite.HostId,
                                InvitePublisher.LocalCandidates(),
                                InvitePreferences.FixedPassword,
                                InvitePreferences.TempPassword,
                                access.HostKey,
                                token);
                            _currentDeviceId = reg.DeviceId;
                            _relayEnabled = reg.RelayEnabled;
                        }
                        catch (Exception failure) when (!token.IsCancellationRequested)
                        {
                            _inviteAddressRegistered = false;
                            RefreshInviteRoute();
                            await _log.WriteAsync("PiuLink public invitation registration unavailable: " + failure.GetType().Name);
                            var backoff = retrySeconds;
                            retrySeconds = Math.Min(retrySeconds * 2, 30);
                            await Task.Delay(TimeSpan.FromSeconds(backoff), token);
                            continue;
                        }
                    }
                    else
                    {
                        localHostPhase = true;
                        var id = await HostInvite.ReadHostIdAsync(System.Net.IPAddress.Loopback, configuredPort, token);
                        localHostPhase = false;
                        invite = HostInvite.FromOwner(owner, id, service);
                        await InvitePublisher.PublishPresenceAsync(owner, invite, token);
                        var reg = await DeviceIdProtocol.RegisterAsync(
                            service,
                            owner,
                            _currentDeviceId,
                            invite.HostId,
                            InvitePublisher.LocalCandidates(),
                            InvitePreferences.FixedPassword,
                            InvitePreferences.TempPassword,
                            null,
                            token);
                        _currentDeviceId = reg.DeviceId;
                        _relayEnabled = reg.RelayEnabled;
                    }
                    token.ThrowIfCancellationRequested();
                    published = true;
                    retrySeconds = 2;
                    _inviteAddressRegistered = true;
                    PersistCredentialOnce();
                    PreloginInviteBridge.Save(owner, service, access?.PublicEnabled == true);
                    if(punch == null || punch.IsCompleted)
                        punch = DirectInviteHost.RunAsync(owner,invite,ApprovePunchAsync,s => _log.WriteAsync(s),token,
                            access is null ? null : () => access.PublicEnabled, ready =>
                            {
                                if (session != _inviteSession || token.IsCancellationRequested || ready == _invitePunchRegistered) return;
                                _invitePunchRegistered = ready;
                                RefreshInviteRoute();
                            });
                    if (_publishedInvite != invite)
                    {
                        try { InvitePreferences.Remember(invite.Link); }
                        catch (Exception ex) { await _log.WriteAsync("Invite history unavailable: " + ex.GetType().Name); }
                        HideInviteLink();
                        InviteStatus.Text = access is null ? "邀请已开启。首次连接仍需在本机确认配对。" : "邀请已开启。仅向认识的人分享。";
                    }
                    _publishedInvite = invite;
                    _lastInviteError = null;
                    UpdateOverviewQr(invite);
                    SetInviteButtonText("复制连接邀请");
                    RefreshInviteRoute();
                    InviteButton.IsEnabled = true;
                }
                catch (Exception error) when (!token.IsCancellationRequested)
                {
                    if (localHostPhase)
                    {
                        PiuLink.Diagnostics.DiagnosticUpload.ConnectionFailure("host", error, port: configuredPort);
                        _lastInviteError = $"未检测到本机串流引擎监听（端口 {configuredPort}），请确认 PiuLinkRustStream 服务已启动。";
                        InviteStatus.Text = $"本机串流引擎未就绪（端口 {configuredPort}），{retrySeconds} 秒后自动重试，也可点击立即重试。";
                    }
                    else
                    {
                        PiuLink.Diagnostics.DiagnosticUpload.ConnectionFailure("signal", error);
                        _lastInviteError = "连接信令服务登记失败，请检查网络连接或代理设置后重试。";
                        InviteStatus.Text = $"登记失败，请检查网络或代理设置。{retrySeconds} 秒后自动重试，也可点击立即重试。";
                    }
                    _publishedInvite = null;
                    UpdateOverviewQr(null);
                    HideInviteLink();
                    SetInviteButtonText("立即重试");
                    InviteButton.IsEnabled = true;
                }
                var delaySeconds = published ? 30 : retrySeconds;
                if (!published) retrySeconds = Math.Min(retrySeconds * 2, 30);
                await Task.Delay(TimeSpan.FromSeconds(delaySeconds), token);
            }
        }
        catch (OperationCanceledException) when (token.IsCancellationRequested) { }
        catch (Exception error)
        {
            if (!token.IsCancellationRequested)
            {
                PiuLink.Diagnostics.DiagnosticUpload.ConnectionFailure("host", error,
                    port: PiuLink.Host.Core.Diagnostics.RustHostPortConfig.HttpPort);
                _lastInviteError = "连接设置暂不可用，请检查本机串流服务。";
                InviteButton.IsEnabled = true;
                InviteStatus.Text = "连接设置暂不可用，请检查本机串流服务。";
                await _log.WriteAsync("Device access initialization failed: " + error.GetType().Name);
            }
        }
        finally {
            session.Cancel();
            if (punch != null) try { await punch; } catch (Exception ex) { await _log.WriteAsync("P2P listener ended: " + ex.GetType().Name); }
            if (ReferenceEquals(_inviteSession, session)) _inviteSession = null;
        }
    }

    private void MatteInviteToggleSwitch_Click(object sender, RoutedEventArgs e)
    {
        if (_syncingInviteToggle) return;
        if (MatteInviteToggleSwitch?.IsChecked == true)
        {
            if (MatteInviteQrOverlay is not null) MatteInviteQrOverlay.Visibility = Visibility.Visible;
            EnableInviteFromHome_Click(sender, e);
        }
        else
        {
            StopInviteFromOverlay_Click(sender, e);
        }
    }

    private void OpenInviteQrOverlay_Click(object sender, RoutedEventArgs e)
    {
        UpdateMatteHomeSummary();
        if (MatteInviteQrOverlay is not null) MatteInviteQrOverlay.Visibility = Visibility.Visible;
    }

    private void CloseInviteQrOverlay_Click(object sender, RoutedEventArgs e)
    {
        if (MatteInviteQrOverlay is not null) MatteInviteQrOverlay.Visibility = Visibility.Collapsed;
    }

    private void MatteInviteQrBackdrop_MouseDown(object sender, System.Windows.Input.MouseButtonEventArgs e)
    {
        if (MatteInviteQrOverlay is not null) MatteInviteQrOverlay.Visibility = Visibility.Collapsed;
    }

    private void MatteInviteQrCard_MouseDown(object sender, System.Windows.Input.MouseButtonEventArgs e)
    {
        e.Handled = true;
    }

    private void StopInviteFromOverlay_Click(object sender, RoutedEventArgs e)
    {
        if (MatteInviteQrOverlay is not null) MatteInviteQrOverlay.Visibility = Visibility.Collapsed;
        StopInvite_Click(sender, e);
    }

    private void StopInvite_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            new WindowsCredentialStore().Write(InviteCredential, new("disabled", "-"));
            PreloginInviteBridge.Clear();
            _deviceAccess?.Authority.CloseInvitation();
            _inviteSession?.Cancel();
            _inviteSession = null;
            _publishedInvite = null;
            _lastInviteError = null;
            UpdateOverviewQr(null);
            HideInviteLink();
            StopInviteButton.Visibility = Visibility.Collapsed;
            SetInviteButtonText("复制连接邀请");
            InviteButton.IsEnabled = true;
            InviteStatus.Text = DeviceAccessRequested() ? "旧邀请链接已关闭。再次开启会生成新链接。" : "已停止登记，旧链接将在 90 秒内过期。再次开启会生成新链接。";
            UpdateMatteHomeSummary();
        }
        catch (Exception error) { InviteStatus.Text = error.Message; }
    }

    private void InviteSettings_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            var service = _publishedInvite?.ServiceBase ?? InvitePreferences.Service;
            var window = new InviteDialog(false, service, _inviteSession != null, _publishedInvite?.Link) { Owner = InteractionWindow };
            if (_desktop != null) ShowInlineInvite(window);
            else window.ShowDialog();
        }
        catch (Exception ex) { InviteStatus.Text = ex.Message; }
    }

    /// <summary>
    /// 返回供主界面一体化展示的 9 位设备 ID、临时密码、固定密码、当前服务器地址及中继状态
    /// </summary>
    internal (string? DeviceId, string TempPassword, string FixedPassword, string ServerUrl, bool RelayEnabled) CurrentDeviceIdInfo()
    {
        var id = _currentDeviceId;
        if (string.IsNullOrEmpty(id) && _publishedInvite is { } inv)
        {
            var stored = new WindowsCredentialStore().Read(InviteCredential);
            if (stored is not null && stored.Secret.Length == 64)
                id = DeviceIdProtocol.DeriveDeviceId(stored.Secret, inv.HostId);
        }
        return (id, InvitePreferences.TempPassword, InvitePreferences.FixedPassword, InvitePreferences.Service, _relayEnabled);
    }

    /// <summary>
    /// 响应主界面修改自建服务器地址：持久化保存并立即切换邀请会话重新向新服务端注册 9 位设备 ID
    /// </summary>
    /// <param name="rawUrl">主界面输入的服务器地址（支持纯 IP）</param>
    /// <param name="token">取消令牌</param>
    internal async Task ApplyServerUrlFromClientAsync(string rawUrl, CancellationToken token)
    {
        // 1. 规范化并保存新服务器地址（为空时恢复默认地址）
        var target = string.IsNullOrWhiteSpace(rawUrl) ? HostInvite.Base : HostInvite.NormalizeService(rawUrl);
        InvitePreferences.Service = target;
        _currentDeviceId = null;
        _relayEnabled = false;

        // 2. 停止旧会话并使用原持有者凭据立即重连新服务器
        var stored = new WindowsCredentialStore().Read(InviteCredential);
        var owner = stored is not null && stored.Secret.Length == 64 ? stored.Secret : InvitePublisher.NewOwner();
        _inviteSession?.Cancel();
        _inviteSession = null;
        _publishedInvite = null;
        new WindowsCredentialStore().Write(InviteCredential, new(target == HostInvite.Base ? "enabled" : target, owner));
        _ = MaintainInviteAsync(owner, target, persistCredential: true);

        // 3. 短暂等待新会话完成首次 9 位 ID 注册以便主界面立刻刷新
        for (var i = 0; i < 20 && !token.IsCancellationRequested; i++)
        {
            if (!string.IsNullOrEmpty(_currentDeviceId)) break;
            await Task.Delay(150, token).ConfigureAwait(false);
        }
    }

    /// <summary>
    /// 响应主界面设置固定密码并立即同步摘要到自建服务器
    /// </summary>
    /// <param name="fixedPassword">新固定密码（留空表示关闭固定密码）</param>
    /// <param name="token">取消令牌</param>
    internal async Task ApplyFixedPasswordFromClientAsync(string fixedPassword, CancellationToken token)
    {
        InvitePreferences.FixedPassword = fixedPassword;
        if (_publishedInvite is { } inv)
            await RegisterCurrentDeviceIdAsync(inv, token).ConfigureAwait(false);
    }

    /// <summary>
    /// 响应主界面刷新 6 位临时密码并立即同步摘要到自建服务器
    /// </summary>
    /// <param name="token">取消令牌</param>
    internal async Task RefreshTempPasswordFromClientAsync(CancellationToken token)
    {
        InvitePreferences.RefreshTempPassword();
        if (_publishedInvite is { } inv)
            await RegisterCurrentDeviceIdAsync(inv, token).ConfigureAwait(false);
    }

    /// <summary>
    /// 在固定密码或临时密码修改后立即将最新摘要同步到自建信令服务
    /// </summary>
    /// <param name="invite">当前已发布的邀请上下文</param>
    /// <param name="token">取消令牌</param>
    private async Task RegisterCurrentDeviceIdAsync(HostInvite invite, CancellationToken token)
    {
        try
        {
            var stored = new WindowsCredentialStore().Read(InviteCredential);
            if (stored is null || string.IsNullOrWhiteSpace(stored.Secret)) return;
            var serviceUrl = InvitePreferences.Service;
            var reg = await DeviceIdProtocol.RegisterAsync(
                serviceUrl,
                stored.Secret,
                _currentDeviceId,
                invite.HostId,
                InvitePublisher.LocalCandidates(),
                InvitePreferences.FixedPassword,
                InvitePreferences.TempPassword,
                invite.HostKey,
                token);
            _currentDeviceId = reg.DeviceId;
            _relayEnabled = reg.RelayEnabled;
            RefreshInviteRoute();
        }
        catch (Exception ex)
        {
            await _log.WriteAsync("Device ID password sync failed: " + ex.GetType().Name);
        }
    }

    private bool StartDisplayCompanionWithRetry()
    {
        for (var attempt = 0; attempt < 8; attempt++)
        {
            if (_displayCompanion.Start()) return true;
            Thread.Sleep(150);
        }
        return false;
    }
}
