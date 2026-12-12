using System.Windows;
using System.Windows.Threading;
using PiuLink.Desktop;
using PiuLink.Host.Services;
using PiuLink.Rendezvous;

namespace PiuLink.Host;

public partial class AccessWindow : Window
{
    private readonly MainWindow _local;
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromSeconds(1) };
    private readonly CancellationTokenSource _closed = new();

    internal AccessWindow(MainWindow local)
    {
        _local = local;
        InitializeComponent();
        FluidWindowMotion.Attach(this, RootCard);
        Refresh();
        _timer.Tick += (_, _) => Refresh();
        _timer.Start();
        Closed += (_, _) => { _timer.Stop(); _closed.Cancel(); _closed.Dispose(); };
    }

    private void OpenMainWindow_Click(object sender, RoutedEventArgs e)
    {
        _local.ShowFromTray();
        Close();
    }

    private void Refresh()
    {
        var (enabled, link, request) = _local.InvitationState;
        Share.Content = link != null ? "复制邀请链接" : enabled ? "正在准备邀请…" : "开启邀请";
        Share.IsEnabled = link != null || !enabled;
        Stop.Visibility = enabled ? Visibility.Visible : Visibility.Collapsed;
        NetworkRequest.Visibility = request != null ? Visibility.Visible : Visibility.Collapsed;
        NetworkRequest.Content = request;
        NetworkRequest.Tag = _local.PendingNetworkRequest;
    }

    private async void Share_Click(object sender, RoutedEventArgs e)
    {
        try {
            if (!_local.ConfirmShareInvite()) return;
            var link = _local.InvitationState.Link;
            if (link == null) { _local.EnableInvitation(); InviteFeedback.Text = "等待连接服务就绪后，点「复制邀请链接」。"; }
            else {
                var result = await DesktopClipboard.CopyAsync(this, link, _closed.Token);
                InviteFeedback.Text = result == CopyResult.Copied ? "已复制。将链接发给对方即可。" : "未能复制，请重试。";
            }
        } catch (Exception) { InviteFeedback.Text = "邀请暂时无法使用，请检查网络后再试。"; }
        Refresh();
    }

    private void Stop_Click(object sender, RoutedEventArgs e)
    {
        try { _local.DisableInvitation(); InviteFeedback.Text = "已关闭邀请，旧链接将在约 90 秒内失效。已确认的设备仍可连接。"; }
        catch (Exception) { InviteFeedback.Text = "没有成功关闭邀请，请重试。"; }
        Refresh();
    }

    private void NetworkRequest_Click(object sender, RoutedEventArgs e)
    {
        if (NetworkRequest.Tag is TaskCompletionSource<bool> request && ReferenceEquals(request, _local.PendingNetworkRequest))
            request.TrySetResult(true);
    }
}

public partial class MainWindow
{
    private AccessWindow? _accessCenter;
    private TaskCompletionSource<bool>? _nativeNetworkRequest;
    private Guid _nativeNetworkRequestId;
    internal (bool Enabled, string? Link, string? Request) InvitationState =>
        (_inviteSession != null, _publishedInvite?.Link, _punchApproval != null ? PunchApproval.Content as string : null);
    internal void ShowAccessCenter()
    {
        if (OpenIntegrated("Access")) return;
        if (_accessCenter == null) {
            _accessCenter = new AccessWindow(this);
            _accessCenter.Closed += (_, _) => _accessCenter = null;
        }
        _accessCenter.Show();
        _accessCenter.Activate();
    }
    internal TaskCompletionSource<bool>? PendingNetworkRequest => _punchApproval;

    internal (bool Ready, bool Enabled, string? Link, Guid? ApprovalId, string? ApprovalLabel, ulong InvitationPresentations) NativeAccessState()
    {
        var request = PendingNetworkRequest;
        if (!ReferenceEquals(request, _nativeNetworkRequest))
        {
            _nativeNetworkRequest = request;
            _nativeNetworkRequestId = request == null ? Guid.Empty : Guid.NewGuid();
        }
        var (enabled, link, label) = InvitationState;
        var pending = request != null && !request.Task.IsCompleted ? _nativeNetworkRequestId : (Guid?)null;
        return (ReadSunshineCredential() != null && PairedDisplaySecurity.HasServerCertificate(),
            enabled, link, pending, pending != null ? label : null, _nativeInvitationPresentations);
    }

    internal bool ApproveNativeNetworkRequest(Guid id)
    {
        if (id == Guid.Empty || id != _nativeNetworkRequestId || _nativeNetworkRequest is not { } pending ||
            !ReferenceEquals(pending, PendingNetworkRequest))
            return false;
        return pending.TrySetResult(true);
    }
    internal void EnableInvitation()
    {
        if (StoreDistribution.IsStore) { InviteStatus.Text = StoreDistribution.LocalConnectionMessage; return; }
        if (_inviteSession != null) return;
        var service = InvitePreferences.Service;
        var owner = InvitePublisher.NewOwner();
        _ = MaintainInviteAsync(owner, service, persistCredential: true);
    }
    internal async Task<string?> EnsureHostReadyForInviteAsync(CancellationToken token)
    {
        if (StoreDistribution.IsStore) return StoreDistribution.LocalConnectionMessage;
        async Task<(bool Ready, PiuLink.Host.Core.Diagnostics.LocalStreamingResponse Probe)> CheckReadyAsync()
        {
            var probe = await PiuLink.Host.Core.Diagnostics.LocalStreamingProbe.CheckAsync();
            var ready = ReadSunshineCredential() is not null
                && PairedDisplaySecurity.HasServerCertificate()
                && probe == PiuLink.Host.Core.Diagnostics.LocalStreamingResponse.Ready;
            return (ready, probe);
        }

        var (initialReady, probe) = await CheckReadyAsync();
        if (initialReady)
        {
            return null;
        }
        await Task.Run(EnsureRustStreamStartedIfStopped, token);
        var restartedForCredential = false;
        for (var attempt = 0; attempt < 16; attempt++)
        {
            var (ready, attemptProbe) = await CheckReadyAsync();
            probe = attemptProbe;
            if (ready)
            {
                return null;
            }
            if (!restartedForCredential && attempt == 3 && ReadSunshineCredential() is null &&
                probe == PiuLink.Host.Core.Diagnostics.LocalStreamingResponse.Ready)
            {
                restartedForCredential = true;
                await Task.Run(RestartRustStreamService, token);
                continue;
            }
            await Task.Delay(500, token);
        }
        var reason = probe switch
        {
            PiuLink.Host.Core.Diagnostics.LocalStreamingResponse.NoListener => "refused",
            PiuLink.Host.Core.Diagnostics.LocalStreamingResponse.TimedOut => "timeout",
            PiuLink.Host.Core.Diagnostics.LocalStreamingResponse.UnexpectedResponse => "protocol",
            PiuLink.Host.Core.Diagnostics.LocalStreamingResponse.Unreachable => "unreachable",
            _ => "offline",
        };
        PiuLink.Diagnostics.DiagnosticUpload.ConnectionFailure("host", reason: reason,
            port: PiuLink.Host.Core.Diagnostics.RustHostPortConfig.HttpPort);
        if (!PairedDisplaySecurity.HasServerCertificate())
        {
            return "本机串流引擎证书尚未就绪，请确认 PiuLinkRustStream 服务已启动或修复安装。";
        }
        if (ReadSunshineCredential() is null)
        {
            return "本机串流服务（PiuLinkRustStream）未就绪，请检查服务是否已启动或修复安装。";
        }
        return $"未检测到本机串流引擎监听（端口 {PiuLink.Host.Core.Diagnostics.RustHostPortConfig.HttpPort}），请确认 PiuLinkRustStream 服务已启动且未被安全软件拦截。";
    }
    internal async Task<bool> EnableInvitationAndWaitAsync(CancellationToken token)
    {
        if (_inviteSession != null && _publishedInvite is null && _lastInviteError is not null)
        {
            DisableInvitation();
        }
        EnableInvitation();
        return await WaitForPublishedInviteAsync(token);
    }
    internal async Task<bool> RotateInvitationAndWaitAsync(CancellationToken token)
    {
        DisableInvitation();
        EnableInvitation();
        return await WaitForPublishedInviteAsync(token);
    }
    private async Task<bool> WaitForPublishedInviteAsync(CancellationToken token)
    {
        for (var attempt = 0; attempt < 160; attempt++)
        {
            if (_publishedInvite is not null)
                return true;
            if (_lastInviteError is not null)
                return false;
            if (_inviteSession is null || _inviteSession.IsCancellationRequested || token.IsCancellationRequested)
                return false;
            await Task.Delay(50, token);
        }
        return _publishedInvite is not null;
    }
    internal void DisableInvitation()
    {
        StopInvite_Click(this, new RoutedEventArgs());
        if (_inviteSession != null) throw new InvalidOperationException();
    }
}
