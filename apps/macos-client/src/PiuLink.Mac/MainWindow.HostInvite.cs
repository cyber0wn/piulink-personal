using System.Security.Cryptography;
using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using Avalonia.Threading;
using PiuLink.Rendezvous;
using QRCoder;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    internal static HostInvite? VisibleHostInviteQr(bool available, MacHostInvitation? active,
        (Guid Id, HostInvite Link)? created, bool externalReady, long now) =>
        available && active is not null && active.ExpiresAtUnixSeconds > now &&
        created is { } candidate && candidate.Id == active.Id && (!active.IsExternal || externalReady)
            ? candidate.Link : null;

    internal static byte[] EncodeHostInviteQr(HostInvite invite) =>
        PngByteQRCodeHelper.GetQRCode(invite.Link, QRCodeGenerator.ECCLevel.M, 8);

    internal static (int Size, string Path) EncodeHostInviteQrVector(HostInvite invite)
    {
        using var generator = new QRCodeGenerator();
        using var data = generator.CreateQrCode(invite.Link, QRCodeGenerator.ECCLevel.M);
        var modules = data.ModuleMatrix;
        const int quiet = 4;
        int total = modules.Count + quiet * 2;
        var sb = new System.Text.StringBuilder();
        for (int y = 0; y < modules.Count; y++)
        {
            var row = modules[y];
            for (int x = 0; x < row.Count; x++)
            {
                if (row[x]) sb.Append($"M{x + quiet},{y + quiet}h1v1h-1z");
            }
        }
        return (total, sb.ToString());
    }

    internal static string? ChooseDirectInviteAddress(IReadOnlyList<string> addresses, string? current, IReadOnlyList<string> preferred) =>
        current is not null && addresses.Contains(current, StringComparer.Ordinal) ? current :
        preferred.FirstOrDefault(candidate => addresses.Contains(candidate, StringComparer.Ordinal)) ?? addresses.FirstOrDefault();

    private sealed record HostInviteHomeState(bool Busy, bool Active, bool CanCopyExternal, string? Status,
        string? Link = null, int QrSize = 0, string? QrPath = null);
    private sealed record HostInviteHomeActions(Func<Task> Generate, Func<Func<bool>, Task> ShowQr, Func<Task> Revoke,
        Action<Action<HostInviteHomeState>> Observe,
        Func<bool, Task>? EnsureOrRotate = null, Func<Task>? CopyLink = null, Func<Task>? RevokeDirect = null);

    private (Control View, Control QrCard, Control Options, Action Sync, Func<Task> Refresh, Func<Task> StopExternalAsync,
        Func<bool, Task> ShowLocalQr, HostInviteHomeActions Home) CreateHostInviteCard(
        MacHostRuntime host, Func<bool> hasAccessPassword, Func<bool> canShowQr,
        SemaphoreSlim inviteChanges)
    {
        var address = new ComboBox { PlaceholderText = "选择接收方能访问的地址" };
        var addressField = Label("邀请地址", address);
        var external = new CheckBox { Content = "使用外部 P2P", IsChecked = false };
        var status = HostHint("");
        var feedback = HostHint("");
        var refresh = new Button { Content = "重试读取", Classes = { "host-compact", "client-secondary" } };
        var create = new Button { Content = "生成直连邀请", Classes = { "host-compact", "connect" } };
        var optionHint = HostHint("");
        var copyQuick = new Button { Content = "复制连接邀请", Classes = { "host-compact", "client-secondary" } };
        var scanQuick = new Button { Content = "扫码配对", Classes = { "connect", "host-compact" } };
        var closeQuick = new Button { Content = "关闭邀请", Classes = { "host-compact" }, IsVisible = false };
        var qrTitle = new TextBlock { Text = "连接二维码", FontWeight = FontWeight.SemiBold, TextAlignment = TextAlignment.Center };
        var qrHint = new TextBlock { Classes = { "hint" }, FontSize = 11, TextAlignment = TextAlignment.Center };
        var qrPlaceholder = new Button
        {
            Classes = { "host-qr-placeholder" },
            Content = new StackPanel
            {
                Spacing = 7,
                Children = { HostNavigationIcon("M2,2 H8 V8 H2 Z M12,2 H18 V8 H12 Z M2,12 H8 V18 H2 Z M12,12 H15 V15 H18 V18 H12 Z", 24), qrTitle, qrHint },
            },
            HorizontalContentAlignment = HorizontalAlignment.Center,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalContentAlignment = VerticalAlignment.Center,
            MinHeight = 120,
        };
        AutomationProperties.SetName(qrPlaceholder, "二维码配对卡");
        var qrImage = new Image { Width = 114, Height = 114 };
        AutomationProperties.SetName(qrImage, "当前连接邀请二维码");
        RenderOptions.SetBitmapInterpolationMode(qrImage, BitmapInterpolationMode.None);
        var qrLive = new StackPanel { Spacing = 6, IsVisible = false, Children =
        {
            new Border { Background = Brushes.White, Padding = new Thickness(6), CornerRadius = new CornerRadius(12), Child = qrImage },
            new TextBlock { Text = "手机 PiuLink 扫码", Classes = { "hint" }, FontSize = 11, TextAlignment = TextAlignment.Center },
        } };
        var qrContent = new Panel { Children = { qrPlaceholder, qrLive } };
        var qrCard = new Border
        {
            Name = "HostInviteQrCard",
            Width = 144, Padding = new Thickness(9), CornerRadius = new CornerRadius(18),
            Background = HostBrush("#D9FFFFFF"), BorderBrush = HostMatteLine,
            BorderThickness = new Thickness(1), Child = qrContent,
        };
        var details = new Expander
        {
            Header = "邀请设置", Classes = { "host-disclosure" },
            Background = HostBrush("#61FFFFFF"), BorderBrush = HostMatteLine,
            BorderThickness = new Thickness(1, 0, 1, 1), CornerRadius = new CornerRadius(10),
            Padding = new Thickness(12, 10), HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
        };
        Action<HostInviteHomeState>? updateHome = null;
        HostInvite? displayedQr = null;
        HostInvite? modalInvite = null;
        Window? qrDialog = null;
        Bitmap? qrBitmap = null;
        MacHostInviteState? snapshot = null;
        (Guid Id, HostInvite Link)? copyable = null;
        (Guid Id, CancellationTokenSource Lifetime)? registration = null;
        Task registrationCompletion = Task.CompletedTask;
        bool externalReady = false;
        bool busy = false;
        bool confirmedAccess = false;
        long accessRevision = host.DeviceAccessRevision;

        MacHostInvitation? ActiveInvitation() => snapshot?.Invitation is { IsActive: true } invite ? invite : null;
        bool CanCopyInvite() => host.IsRunning && !busy && confirmedAccess && copyable is not null &&
            ActiveInvitation() is { } invitation && (invitation.IsExternal == false || externalReady);

        void ShowQr(HostInvite? invite)
        {
            if (ReferenceEquals(displayedQr, invite)) return;
            qrImage.Source = null;
            qrLive.IsVisible = false;
            qrPlaceholder.IsVisible = true;
            qrBitmap?.Dispose();
            qrBitmap = null;
            displayedQr = null;
            if (invite is null) return;

            using var png = new MemoryStream(EncodeHostInviteQr(invite));
            qrBitmap = new Bitmap(png);
            qrImage.Source = qrBitmap;
            qrLive.IsVisible = true;
            qrPlaceholder.IsVisible = false;
            displayedQr = invite;
        }

        Closed += (_, _) => ShowQr(null);

        void StopRegistration()
        {
            var current = registration;
            registration = null;
            externalReady = false;
            current?.Lifetime.Cancel();
        }

        async Task StopRegistrationAsync()
        {
            StopRegistration();
            await registrationCompletion;
        }

        void UpdateControls()
        {
            bool running = host.IsRunning;
            bool authorized = running;
            long currentRevision = host.DeviceAccessRevision;
            if (accessRevision != currentRevision)
            {
                accessRevision = currentRevision;
                if (snapshot is not null) snapshot = snapshot with { Invitation = null };
                feedback.Text = "";
            }
            if (!running || (confirmedAccess && !authorized))
            {
                snapshot = null;
                copyable = null;
                if (address.ItemsSource is not null) address.ItemsSource = null;
                if (external.IsChecked == true) external.IsChecked = false;
                feedback.Text = "";
            }
            confirmedAccess = authorized;
            if (snapshot?.Invitation is { IsActive: false })
            {
                snapshot = snapshot with { Invitation = null };
                if (!busy) feedback.Text = "邀请已到期。";
            }
            var active = ActiveInvitation();
            if (copyable?.Id != active?.Id) copyable = null;
            int httpPort = host.HttpPort;
            bool standardPort = httpPort == MacHostPortConfig.DefaultHttpPort;
            bool canRegister = authorized && hasAccessPassword() && standardPort;
            if (registration is { } current && (current.Id != active?.Id || !canRegister))
            {
                StopRegistration();
                copyable = null;
            }
            bool available = running && !busy;
            bool externalSelected = external.IsChecked == true;
            external.IsEnabled = available && canRegister;
            addressField.IsVisible = !externalSelected;
            address.IsEnabled = available && authorized && !externalSelected && snapshot?.Addresses.Length > 0;
            refresh.IsVisible = authorized && snapshot is null;
            refresh.IsEnabled = available;
            create.IsEnabled = externalSelected ? available && canRegister && snapshot is not null
                : address.IsEnabled && address.SelectedItem is string;
            create.Content = externalSelected ? "生成外部邀请" : active is null ? "生成直连邀请" : "生成新直连邀请";
            copyQuick.Content = active?.IsExternal == true ? "复制外部邀请" : "复制连接邀请";
            copyQuick.IsEnabled = available && (active?.IsExternal != true || CanCopyInvite());
            scanQuick.IsEnabled = qrPlaceholder.IsEnabled = available;
            qrHint.Text = !running ? "启动主机后可扫码" : "点击显示二维码";
            ShowQr(VisibleHostInviteQr(available && authorized && canShowQr(), active, copyable, externalReady,
                DateTimeOffset.UtcNow.ToUnixTimeSeconds()));
            closeQuick.IsEnabled = available && active is not null;
            closeQuick.IsVisible = active is not null;
            if (qrDialog is not null && !ReferenceEquals(modalInvite, VisibleHostInviteQr(authorized, active, copyable,
                    externalReady, DateTimeOffset.UtcNow.ToUnixTimeSeconds())))
                qrDialog.Close();
            status.Text = !running ? "启动主机后可创建邀请。"
                : snapshot is null ? "请刷新以获取可用地址和邀请状态。"
                : active is { } invitation
                    ? $"{(invitation.IsExternal ? externalReady ? "外部 P2P 已就绪" : "外部 P2P 尚未就绪"
                        : $"邀请地址 {MacHostPortConfig.FormatEndpoint(invitation.Addresses[0], httpPort)}")} · {DateTimeOffset.FromUnixTimeSeconds(invitation.ExpiresAtUnixSeconds).ToLocalTime():HH:mm:ss} 到期"
                    : snapshot.Addresses.Length == 0 ? "未找到可用于邀请的局域网或虚拟组网 IPv4 地址。"
                    : "当前没有有效的邀请。";
            status.IsVisible = running;
            optionHint.Text = !standardPort ? "外部 P2P 需要默认串流端口。"
                : authorized && !canRegister ? "使用外部 P2P 前，先设置连接密码。"
                : externalSelected ? "用于跨网络连接，接收方还需要连接密码。"
                : "用于同一局域网或虚拟组网。";
            feedback.IsVisible = !string.IsNullOrEmpty(feedback.Text);
            var liveLink = authorized && active is not null && copyable is { } liveCopy && (!active.IsExternal || externalReady)
                ? liveCopy.Link : null;
            var (qrSize, qrPath) = liveLink is not null ? EncodeHostInviteQrVector(liveLink) : (0, null);
            updateHome?.Invoke(new HostInviteHomeState(busy, active is not null, active?.IsExternal == true && CanCopyInvite(),
                running ? feedback.Text : null, liveLink?.Link, qrSize, qrPath));
        }

        void Sync() => UpdateControls();

        async Task MaintainExternalInviteAsync(MacHostInvitation invitation, string owner, HostInvite link, bool copyWhenReady)
        {
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token);
            var remaining = DateTimeOffset.FromUnixTimeSeconds(invitation.ExpiresAtUnixSeconds) - DateTimeOffset.UtcNow;
            if (remaining <= TimeSpan.Zero) return;
            deadline.CancelAfter(remaining);
            var copyUntil = DateTimeOffset.UtcNow.AddSeconds(6);
            registration = (invitation.Id, deadline);
            try
            {
                await MacHostP2pInvite.RunAsync(host, invitation.Id, owner, link, ready => Dispatcher.UIThread.Post(() =>
                {
                    if (closed || deadline.IsCancellationRequested || registration?.Lifetime != deadline) return;
                    externalReady = ready;
                    feedback.Text = ready ? "邀请已就绪。" : "正在准备 P2P 邀请…";
                    Sync();
                    if (!ready || !copyWhenReady || !IsActive || DateTimeOffset.UtcNow > copyUntil ||
                        ActiveInvitation()?.Id != invitation.Id || !CanCopyInvite()) return;
                    copyWhenReady = false;
                    _ = CopyAsync();
                }), deadline.Token);
            }
            catch (OperationCanceledException) when (deadline.IsCancellationRequested) { }
            catch (Exception error)
            {
                await LocalLog.WriteAsync($"External P2P invite loop failed: {error}");
            }
            finally
            {
                if (registration?.Lifetime == deadline)
                {
                    registration = null;
                    externalReady = false;
                    copyable = null;
                    if (!closed)
                    {
                        feedback.Text = deadline.IsCancellationRequested ? "外部邀请已到期。" : "外部 P2P 邀请服务已停止。可重新开启邀请。";
                        Sync();
                    }
                }
            }
        }

        void SetSnapshot(MacHostInviteState next)
        {
            var selected = address.SelectedItem as string;
            snapshot = next;
            address.ItemsSource = next.Addresses.Distinct(StringComparer.Ordinal).ToList();
            address.SelectedItem = ChooseDirectInviteAddress(next.Addresses, selected, MacHostRuntime.GetConnectionAddresses().Preferred);
        }

        async Task RunAsync(Func<Task> action, string progress, bool preserveInviteOnFailure = false)
        {
            if (closed || busy || !host.IsRunning) return;
            busy = true;
            feedback.Text = progress;
            Sync();
            try { await action(); }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception)
            {
                if (!closed)
                {
                    if (preserveInviteOnFailure)
                        feedback.Text = "无法复制邀请。请重试，或使用二维码。";
                    else
                    {
                        StopRegistration();
                        snapshot = null;
                        copyable = null;
                        address.ItemsSource = null;
                        feedback.Text = "无法完成邀请操作。请刷新状态后重试。";
                    }
                }
            }
            finally
            {
                busy = false;
                if (!closed) Sync();
            }
        }

        Task Refresh() => RunAsync(async () =>
        {
            var next = await host.ListInvitesAsync(lifetime.Token);
            if (closed) return;
            SetSnapshot(next);
            feedback.Text = "";
        }, "正在读取邀请状态…");

        address.SelectionChanged += (_, _) => Sync();
        external.IsCheckedChanged += (_, _) => Sync();
        refresh.Click += async (_, _) => await Refresh();
        async Task CreateAsync(bool copyWhenReady = false)
        {
            if (!create.IsEnabled) return;
            bool useExternal = external.IsChecked == true;
            var selected = useExternal ? null : address.SelectedItem as string;
            if (!useExternal && selected is null) return;
            var previousId = ActiveInvitation()?.Id;
            if (useExternal && !await ConfirmHostActionAsync("开启外部 P2P 邀请",
                previousId.HasValue ? "PiuLink 将向邀请服务登记连接信息。新邀请会使当前邀请失效。" :
                    "PiuLink 将向邀请服务登记连接信息。接收方需要提供此邀请和连接密码。", "开启外部邀请")) return;
            if (!useExternal && previousId.HasValue && !await ConfirmHostActionAsync("生成新邀请",
                "生成新邀请后，当前邀请会立即失效。", "生成新邀请")) return;
            if (closed || !create.IsEnabled || useExternal != (external.IsChecked == true) ||
                (useExternal ? !hasAccessPassword() : !Equals(selected, address.SelectedItem)) ||
                (ActiveInvitation()?.Id is { } currentId && currentId != previousId)) return;
            long revision = host.DeviceAccessRevision;
            await RunAsync(async () =>
            {
                await inviteChanges.WaitAsync(lifetime.Token);
                try
                {
                    if (host.DeviceAccessRevision != revision)
                    {
                        feedback.Text = "设备授权设置已更新。请重新创建邀请。";
                        return;
                    }
                    await StopRegistrationAsync();
                    var next = useExternal ? await host.CreateExternalInviteAsync(lifetime.Token)
                        : await host.CreateInviteAsync(selected!, lifetime.Token);
                    if (closed) return;
                    var invitation = next.Invitation!;
                    var owner = useExternal ? Convert.ToHexString(RandomNumberGenerator.GetBytes(32)).ToLowerInvariant() : null;
                    var link = invitation.CreateLink(selected, owner);
                    SetSnapshot(next with { Invitation = invitation with { Secret = null } });
                    copyable = (invitation.Id, link);
                    if (useExternal)
                    {
                        feedback.Text = "正在准备 P2P 邀请…";
                        registrationCompletion = MaintainExternalInviteAsync(invitation, owner!, link, copyWhenReady);
                    }
                    else feedback.Text = "";
                }
                finally { inviteChanges.Release(); }
            }, "正在创建邀请…");
        }
        async Task CopyAsync()
        {
            if (!CanCopyInvite() || copyable is not { } current) return;
            await RunAsync(async () =>
            {
                var next = await host.ListInvitesAsync(lifetime.Token);
                if (closed) return;
                SetSnapshot(next);
                if (ActiveInvitation()?.Id != current.Id)
                {
                    feedback.Text = "该邀请已失效。请创建新邀请。";
                    return;
                }
                if (next.Invitation is { IsExternal: true } && (!externalReady || !hasAccessPassword()))
                {
                    feedback.Text = "外部 P2P 邀请服务暂未就绪。";
                    return;
                }
                if (Clipboard is not { } clipboard)
                {
                    feedback.Text = "无法访问剪贴板。";
                    return;
                }
                await clipboard.SetTextAsync(current.Link.Link);
                if (!closed) feedback.Text = next.Invitation?.IsExternal == true
                    ? "已复制 P2P 邀请。"
                    : "已复制邀请链接。仅分享给预期的接收方。";
            }, "正在核对邀请状态…", preserveInviteOnFailure: true);
        }
        async Task StartExternalAsync()
        {
            if (closed || busy || !host.IsRunning) return;
            if (CanCopyInvite() && ActiveInvitation()?.IsExternal == true)
            {
                await CopyAsync();
                return;
            }
            if (ActiveInvitation() is { IsExternal: true } current && registration?.Id == current.Id)
            {
                feedback.Text = "正在等待外部 P2P 邀请服务就绪。";
                Sync();
                return;
            }
            if (!hasAccessPassword())
            {
                feedback.Text = "请在「安全密码与访问授权」中设置连接密码。";
                Sync();
                return;
            }
            if (host.HttpPort != MacHostPortConfig.DefaultHttpPort)
            {
                feedback.Text = "外部 P2P 邀请需要默认串流端口。可使用局域网二维码和邀请。";
                Sync();
                return;
            }
            if (snapshot is null) await Refresh();
            if (closed || snapshot is null) return;
            external.IsChecked = true;
            await CreateAsync(copyWhenReady: true);
        }
        async Task QuickInviteAsync(bool copyLink)
        {
            if (!host.IsRunning || busy || closed) return;
            if (snapshot is null) await Refresh();
            if (snapshot is null) return;
            if (copyable is null && ActiveInvitation()?.IsExternal != true)
            {
                if (snapshot.Addresses.Length == 0)
                {
                    feedback.Text = "未找到可用于邀请的局域网或虚拟组网地址。";
                    Sync();
                    return;
                }
                external.IsChecked = false;
                await CreateAsync();
            }
            if (copyLink && CanCopyInvite()) await CopyAsync();
            if (displayedQr is null)
            {
                details.IsExpanded = true;
                if (ActiveInvitation() is { IsExternal: true } current && registration?.Id != current.Id)
                {
                    feedback.Text = "当前外部邀请不可用。请重新生成 P2P 邀请。";
                    Sync();
                }
            }
        }
        async Task OpenQrDialogAsync(Func<bool> viewIsCurrent)
        {
            if (qrDialog is not null || !viewIsCurrent()) return;
            await QuickInviteAsync(copyLink: false);
            if (closed || qrDialog is not null || !viewIsCurrent() || displayedQr is not { } invite) return;
            using var stream = new MemoryStream(EncodeHostInviteQr(invite));
            using var image = new Bitmap(stream);
            var qr = new Image { Source = image, Width = 224, Height = 224 };
            AutomationProperties.SetName(qr, "当前连接邀请二维码");
            RenderOptions.SetBitmapInterpolationMode(qr, BitmapInterpolationMode.None);
            var dialog = new Window
            {
                Title = "连接邀请二维码", Width = 420, SizeToContent = SizeToContent.Height,
                CanResize = false, WindowStartupLocation = WindowStartupLocation.CenterOwner,
            };
            var done = HostMatteButton("关闭", primary: true);
            done.IsCancel = true;
            done.Click += (_, _) => dialog.Close();
            var copyInvite = HostMatteButton("复制邀请", HostCopyIcon);
            var copyFeedback = HostHint("");
            copyFeedback.IsVisible = false;
            copyFeedback.TextAlignment = TextAlignment.Center;
            AutomationProperties.SetLiveSetting(copyFeedback, AutomationLiveSetting.Polite);
            copyInvite.Click += async (_, _) =>
            {
                await CopyAsync();
                copyFeedback.Text = feedback.Text;
                copyFeedback.IsVisible = !string.IsNullOrEmpty(copyFeedback.Text);
            };
            var actions = new StackPanel
            {
                Orientation = Orientation.Horizontal, Spacing = 8, HorizontalAlignment = HorizontalAlignment.Center,
                Children = { copyInvite, done },
            };
            dialog.Content = new Border
            {
                Classes = { "matte-dialog" },
                Child = new StackPanel
                {
                    Spacing = 14,
                    Children =
                    {
                        new TextBlock { Text = "连接邀请二维码", Classes = { "dialog-title" }, TextAlignment = TextAlignment.Center },
                        new Border { Background = Brushes.White, CornerRadius = new CornerRadius(16),
                            Padding = new Thickness(10), HorizontalAlignment = HorizontalAlignment.Center, Child = qr },
                        new TextBlock { Text = "打开手机上的 PiuLink 扫码", Foreground = HostMuted, TextAlignment = TextAlignment.Center },
                        actions, copyFeedback,
                    },
                },
            };
            modalInvite = invite;
            qrDialog = dialog;
            try { await ShowMatteDialogAsync(dialog, radius: 28); }
            finally
            {
                qrDialog = null;
                modalInvite = null;
                qr.Source = null;
            }
        }
        async Task EnsureOrRotateHomeAsync(bool rotate)
        {
            if (closed || busy || !host.IsRunning) return;
            if (!rotate && ActiveInvitation() is { IsExternal: true } && copyable is not null) return;
            if (!hasAccessPassword())
            {
                feedback.Text = "开启跨网 P2P 邀请前，请先在「连接设置 → 安全与授权」中设置 8–128 位连接密码。";
                Sync();
                return;
            }
            if (host.HttpPort != MacHostPortConfig.DefaultHttpPort)
            {
                feedback.Text = $"外部 P2P 邀请需要默认串流端口 {MacHostPortConfig.DefaultHttpPort}，请先在「连接设置 → 网络与端口」恢复默认端口。";
                Sync();
                return;
            }
            if (snapshot is null) await Refresh();
            if (closed || snapshot is null) return;

            external.IsChecked = true;
            long revision = host.DeviceAccessRevision;
            await RunAsync(async () =>
            {
                await inviteChanges.WaitAsync(lifetime.Token);
                try
                {
                    if (host.DeviceAccessRevision != revision)
                    {
                        feedback.Text = "设备授权设置已更新。请重新开启 P2P 邀请。";
                        return;
                    }
                    await StopRegistrationAsync();
                    var next = await host.CreateExternalInviteAsync(lifetime.Token);
                    if (closed) return;
                    var invitation = next.Invitation!;
                    var owner = Convert.ToHexString(RandomNumberGenerator.GetBytes(32)).ToLowerInvariant();
                    var link = invitation.CreateLink(null, owner);
                    SetSnapshot(next with { Invitation = invitation with { Secret = null } });
                    copyable = (invitation.Id, link);
                    feedback.Text = "正在注册跨网 P2P 邀请…";
                    registrationCompletion = MaintainExternalInviteAsync(invitation, owner, link, false);
                }
                finally { inviteChanges.Release(); }
            }, rotate ? "正在刷新 P2P 二维码与邀请…" : "正在开启跨网 P2P 邀请…");
        }
        async Task RevokeDirectAsync()
        {
            if (closed || busy || ActiveInvitation() is not { } invite) return;
            await RunAsync(async () =>
            {
                var next = await host.RevokeInviteAsync(invite.Id, lifetime.Token);
                if (closed) return;
                await StopRegistrationAsync();
                SetSnapshot(next);
                copyable = null;
                feedback.Text = "已关闭当前邀请。";
            }, "正在关闭邀请…");
        }
        create.Click += async (_, _) => await CreateAsync();
        copyQuick.Click += async (_, _) => await QuickInviteAsync(copyLink: true);
        scanQuick.Click += async (_, _) => await QuickInviteAsync(copyLink: false);
        qrPlaceholder.Click += async (_, _) => await QuickInviteAsync(copyLink: false);
        async Task RevokeAsync()
        {
            if (!closeQuick.IsEnabled || ActiveInvitation() is not { } invite ||
                !await ConfirmHostActionAsync("撤销邀请", "撤销后，已复制的邀请链接会立即失效。", "撤销邀请") ||
                ActiveInvitation()?.Id != invite.Id) return;
            await RunAsync(async () =>
            {
                var next = await host.RevokeInviteAsync(invite.Id, lifetime.Token);
                if (closed) return;
                await StopRegistrationAsync();
                SetSnapshot(next);
                copyable = null;
                feedback.Text = "已撤销邀请。";
            }, "正在撤销邀请…");
        }
        closeQuick.Click += async (_, _) => await RevokeAsync();

        details.Content = new StackPanel { Spacing = 8, Children =
        {
            external, optionHint, addressField, Flow(create, refresh),
        } };
        var view = new StackPanel
        {
            Spacing = 7, VerticalAlignment = VerticalAlignment.Center,
            Children = { status, feedback, Flow(copyQuick, scanQuick, closeQuick) },
        };
        Sync();
        return (view, qrCard, details, UpdateControls, Refresh, StopRegistrationAsync, QuickInviteAsync,
            new HostInviteHomeActions(StartExternalAsync, OpenQrDialogAsync, RevokeAsync, observer => updateHome = observer,
                EnsureOrRotateHomeAsync, CopyAsync, RevokeDirectAsync));
    }
}
