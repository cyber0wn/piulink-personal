using Avalonia;
using Avalonia.Controls;
using Avalonia.Layout;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private readonly Button cancelMacStartup = new() { Content = "取消连接", IsVisible = false, Classes = { "community-pill" } };
    private readonly ProgressBar macStartupProgress = new() { IsVisible = false, IsIndeterminate = true, Height = 3 };
    private CancellationTokenSource? macStartup;

    private Control CreateMacConnectionFooter()
    {
        cancelMacStartup.Click += (_, _) => macStartup?.Cancel();
        DockPanel.SetDock(cancelMacStartup, Dock.Right);
        var message = new DockPanel
        {
            LastChildFill = true,
            Children = { cancelMacStartup, new ScrollViewer { MaxHeight = 96, Content = status } }
        };
        return new StackPanel { Spacing = 5, Children = { macStartupProgress, message } };
    }

    private async Task StartMacConnectionAsync(string? app, HostProfile? connectionHost = null, string? startupPassword = null)
    {
        using var startup = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token);
        Func<Task>? releaseTunnel = null;
        macStartup = startup;
        cancelMacStartup.IsVisible = macStartupProgress.IsVisible = true;

        void StopShowingStartup()
        {
            macStartup = null;
            cancelMacStartup.IsVisible = macStartupProgress.IsVisible = false;
            RefreshWebMatte();
        }

        var progress = new Progress<InviteConnectionStage>(step =>
        {
            if (macStartup != startup || startup.IsCancellationRequested) return;
            status.Text = step switch
            {
                InviteConnectionStage.ExistingTunnel => "正在检查已有直连…",
                InviteConnectionStage.PublishedAddresses => "正在探测已发布的连接线路…",
                InviteConnectionStage.HostIdentity => "正在核对主机身份…",
                InviteConnectionStage.RegisterPunch => "正在请求 P2P 直连…",
                InviteConnectionStage.NegotiateTunnel => "正在协商加密通道…",
                InviteConnectionStage.VerifyTunnel => "正在验证直连通道…",
                _ => "正在连接…",
            };
        });
        status.Text = "正在连接…";
        try
        {
            await Stream(app, startup.Token, progress, StopShowingStartup, connectionHost,
                tunnelCreated: release => releaseTunnel = release, receiverReady: () => releaseTunnel = null, startupPassword: startupPassword);
            if (macStartup == startup && !closed) status.Text = MacClientIdleStatus();
        }
        finally
        {
            await ReleaseUnclaimedTunnelAsync(releaseTunnel);
            StopShowingStartup();
        }
    }

    private static async Task ReleaseUnclaimedTunnelAsync(Func<Task>? release)
    {
        if (release == null) return;
        try { await release(); }
        catch (Exception error) when (error is IOException or InvalidOperationException or System.ComponentModel.Win32Exception)
        {
            await LocalLog.WriteAsync("Could not release an unused P2P tunnel: " + error.Message);
        }
    }
}
