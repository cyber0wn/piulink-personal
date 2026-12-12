using System.Diagnostics;
using Avalonia.Controls;
using Avalonia.Media;
using Avalonia.Threading;
using PiuLink.Client.Core.Streaming;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private async Task ShowMacHostPasswordAsync(MacHostRuntime host)
    {
        if (closed || !host.IsRunning) return;
        using var open = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token);
        var value = new SelectableTextBlock { Text = "正在读取…", TextWrapping = TextWrapping.Wrap };
        var copy = new Button { Content = "复制密码", IsEnabled = false };
        var close = new Button { Content = "关闭", IsDefault = true, IsCancel = true };
        var dialog = new Window { Title = "当前连接密码", Width = 400, SizeToContent = SizeToContent.Height,
            WindowStartupLocation = WindowStartupLocation.CenterOwner, CanResize = false };
        dialog.Content = HostCard("当前连接密码", value, Flow(copy, close));
        close.Click += (_, _) => dialog.Close();
        copy.Click += async (_, _) =>
        {
            if (!copy.IsEnabled || value.Text is not { } text || Clipboard is not { } clipboard) return;
            try { await clipboard.SetTextAsync(text); if (!open.IsCancellationRequested) copy.Content = "已复制"; }
            catch (Exception) { if (!open.IsCancellationRequested) copy.Content = "未能复制，点击重试"; }
        };
        dialog.Opened += async (_, _) =>
        {
            try
            {
                string password = await host.RevealDeviceAccessPasswordAsync(open.Token);
                if (open.IsCancellationRequested) return;
                value.Text = password;
                copy.IsEnabled = true;
            }
            catch (Exception e) { if (!open.IsCancellationRequested) value.Text = e.Message; }
        };
        try { await ShowMatteDialogAsync<object?>(dialog); }
        finally { open.Cancel(); value.Text = ""; copy.IsEnabled = false; }
    }

    private (Control View, Func<bool> Sync, Func<bool> HasPassword, Func<Task> Refresh, Func<Task> PollApproval, Action<string?> SetHint) CreateHostAccessCard(
        MacHostRuntime host, Func<bool, string?, CancellationToken, Task<MacHostAccessSettings>> saveAccessAsync,
        Func<MacHostAccessSettings, Task> saved)
    {
        var password = new SecureEntryTextBox { PasswordChar = '●', MaxLength = 128, Watermark = "新密码（8–128 字符，修改无需旧密码）" };
        var showCurrentPassword = new Button { Content = "查看或复制当前连接密码", Classes = { "host-compact", "client-secondary" } };
        var currentPasswordField = Label("当前连接密码", showCurrentPassword);
        var status = HostHint("启动主机后可管理设备授权。");
        var feedback = HostHint("");
        var routeHint = HostHint("");
        var validation = HostHint("");
        var fingerprint = new SelectableTextBlock { TextWrapping = TextWrapping.Wrap };
        var fingerprintField = Label("主机标识", fingerprint);
        var save = new Button { Content = "保存连接密码", MinHeight = 40 };
        var refresh = new Button { Content = "刷新授权状态", MinHeight = 40 };
        var trusted = new ComboBox { PlaceholderText = "选择受信设备", MinWidth = 180 };
        var revokeTrust = new Button { Content = "撤销信任", MinHeight = 40 };
        var trustedEmpty = HostHint("没有记住的受信设备。");
        var trustedActions = Flow(trusted, revokeTrust);
        var trustedField = Label("已记住的设备信任", new StackPanel { Children = { trustedEmpty, trustedActions } });
        IReadOnlyList<MacHostTrustedDevice> trustedSnapshot = [];
        string? pendingTrustFingerprint = null;
        long pendingTrustAt = 0;
        MacHostAccessSettings? verified = null;
        bool updating = false;
        Window? approvalDialog = null;
        CancellationTokenSource? approvalLifetime = null;
        Guid? shownApproval = null;

        bool Sync()
        {
            bool running = host.IsRunning;
            if (!running)
            {
                verified = null;
                if (!string.IsNullOrEmpty(password.Text)) password.Text = "";
                feedback.Text = "";
            }
            bool editable = running && !updating && verified is not null;
            password.IsEnabled = editable;
            refresh.IsEnabled = running && !updating;
            bool changingPassword = !string.IsNullOrEmpty(password.Text);
            bool validPassword = password.Text is { Length: >= 8 and <= 128 } text &&
                !text.All(char.IsWhiteSpace) && !text.Any(char.IsControl);
            save.IsEnabled = editable && changingPassword && validPassword;
            status.Text = !running ? "启动主机后可管理设备授权。"
                : verified is null ? "正在核对主机的设备授权状态。"
                : verified.HasPassword ? "已启用设备授权，已设置统一连接密码（远端连接与本机授权共用）。"
                : "已启用设备授权，可在 Mac 上直接点击确认连接（无开机密码也可用）。";
            validation.Text = changingPassword && !validPassword ? "密码须为 8 至 128 个字符，且不能全为空白或含控制字符。" : "";
            validation.IsVisible = !string.IsNullOrEmpty(validation.Text);
            currentPasswordField.IsVisible = verified?.HasPassword == true;
            showCurrentPassword.IsEnabled = editable;
            fingerprintField.IsVisible = verified is not null;
            fingerprint.Text = verified?.HostFingerprint;
            feedback.IsVisible = !string.IsNullOrEmpty(feedback.Text);
            var devices = verified?.TrustedDevices;
            trustedField.IsVisible = devices is not null;
            var current = devices ?? [];
            if (!trustedSnapshot.SequenceEqual(current))
            {
                var selection = (trusted.SelectedItem as MacHostTrustedDevice)?.Fingerprint;
                trustedSnapshot = current;
                trusted.ItemsSource = current;
                trusted.SelectedItem = current.FirstOrDefault(item => item.Fingerprint == selection);
            }
            trustedEmpty.IsVisible = current.Length == 0;
            trustedActions.IsVisible = current.Length > 0;
            trusted.IsEnabled = editable;
            revokeTrust.IsEnabled = editable && trusted.SelectedItem is MacHostTrustedDevice;
            return running && verified is not null;
        }

        async Task<MacHostAccessSettings?> UpdateAsync(Func<CancellationToken, Task<MacHostAccessSettings>> action,
            string? progress, bool saving = false)
        {
            if (closed || !host.IsRunning || updating) return null;
            updating = true;
            if (progress is not null) feedback.Text = progress;
            Sync();
            try
            {
                var settings = await action(lifetime.Token);
                if (closed) return null;
                verified = settings;
                if (progress is not null)
                {
                    feedback.Text = "";
                }
                return settings;
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception error)
            {
                if (!closed && progress is not null)
                {
                    if (!saving) verified = null;
                    feedback.Text = (saving ? "未能保存授权设置。请重试。" : "无法核对设备授权状态。") + error.Message;
                }
            }
            finally
            {
                updating = false;
                if (!closed) Sync();
            }
            return null;
        }

        Task Refresh() => UpdateAsync(host.ReadDeviceAccessAsync, "正在读取授权设置…");

        async Task PollApproval()
        {
            var active = host.PendingAccessApproval;
            if (active is null && pendingTrustFingerprint is { } expected)
            {
                if (closed || !host.IsRunning || Stopwatch.GetElapsedTime(pendingTrustAt) > TimeSpan.FromSeconds(5))
                    pendingTrustFingerprint = null;
                else if (!updating && approvalDialog is null)
                {
                    await UpdateAsync(host.ReadDeviceAccessAsync, null);
                    if (verified?.TrustedDevices?.Any(device => device.Fingerprint == expected) == true)
                        pendingTrustFingerprint = null;
                }
            }
            if (approvalDialog is { } current)
            {
                if (active?.Id != shownApproval || verified is null || !host.IsRunning)
                {
                    approvalLifetime?.Cancel();
                    if (current.IsVisible) current.Close();
                }
                return;
            }
            if (closed || !host.IsRunning || verified is null || active is null || active.Id == shownApproval) return;
            // The status menu brings this window forward before presenting a modal approval.
            if (!IsActive || WindowState == WindowState.Minimized) return;

            shownApproval = active.Id;
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token);
            deadline.CancelAfter(TimeSpan.FromSeconds(25));
            approvalLifetime = deadline;
            var dialog = new Window
            {
                Title = "远程连接请求",
                Width = 460,
                SizeToContent = SizeToContent.Height,
                CanResize = false,
                Topmost = true,
                WindowStartupLocation = WindowStartupLocation.CenterOwner
            };
            approvalDialog = dialog;
            var deny = new Button { Content = "拒绝", IsCancel = true, IsDefault = true };
            var allow = new Button { Content = "仅允许本次", Classes = { "connect" } };
            bool hasPassword = verified?.HasPassword == true;
            var trust = new Button
            {
                Content = hasPassword ? "验证密码并信任设备" : "在本机确认并信任设备",
                IsVisible = active.CanTrust
            };
            var verifyPasswordBox = new SecureEntryTextBox
            {
                PasswordChar = '●',
                MaxLength = 128,
                Watermark = "输入本机连接密码",
                IsVisible = active.CanTrust && hasPassword
            };
            var verifyPasswordPrompt = HostHint("长期信任此设备需输入本机连接密码确认。");
            verifyPasswordPrompt.IsVisible = active.CanTrust && hasPassword;
            var ownerFeedback = HostHint("");
            ownerFeedback.IsVisible = false;
            deny.Click += (_, _) => dialog.Close("deny");
            allow.Click += (_, _) => dialog.Close("once");
            trust.Click += async (_, _) =>
            {
                if (deadline.IsCancellationRequested || host.PendingAccessApproval?.Id != active.Id) return;
                if (!hasPassword)
                {
                    dialog.Close("trust");
                    return;
                }
                string? candidate = verifyPasswordBox.Text;
                if (string.IsNullOrEmpty(candidate))
                {
                    ownerFeedback.Text = "请输入本机连接密码以信任该设备。";
                    ownerFeedback.IsVisible = true;
                    verifyPasswordBox.Focus();
                    return;
                }
                trust.IsEnabled = allow.IsEnabled = verifyPasswordBox.IsEnabled = false;
                ownerFeedback.Text = "正在核对连接密码…";
                ownerFeedback.IsVisible = true;
                try
                {
                    await host.VerifyDeviceAccessPasswordAsync(candidate, deadline.Token);
                    if (!deadline.IsCancellationRequested && host.PendingAccessApproval?.Id == active.Id)
                    {
                        dialog.Close("trust");
                        return;
                    }
                }
                catch (OperationCanceledException) when (deadline.IsCancellationRequested) { }
                catch (Exception error)
                {
                    ownerFeedback.Text = string.IsNullOrWhiteSpace(error.Message)
                        ? "连接密码不正确，可重试或选择仅允许本次。"
                        : error.Message;
                }
                finally
                {
                    if (dialog.IsVisible && !deadline.IsCancellationRequested)
                        trust.IsEnabled = allow.IsEnabled = verifyPasswordBox.IsEnabled = true;
                }
            };
            dialog.Opened += (_, _) =>
            {
                if (verifyPasswordBox.IsVisible) verifyPasswordBox.Focus();
                else deny.Focus();
            };
            dialog.Content = new Border { Classes = { "matte-dialog" }, Child = new StackPanel { Spacing = 14, Children =
            {
                new TextBlock { Text = dialog.Title, Classes = { "dialog-title" } },
                HostHint($"{active.Name}（{active.Address}）请求操作这台 Mac。"),
                HostHint(active.Fingerprint is { } peer ? $"设备标识 {peer[..16]}" : "客户端请求仅允许本次。"),
                verifyPasswordPrompt,
                verifyPasswordBox,
                ownerFeedback,
                Flow(deny, allow, trust)
            } } };
            using var closeOnExpiry = deadline.Token.Register(() => Dispatcher.UIThread.Post(() =>
            {
                if (dialog.IsVisible) dialog.Close();
            }));
            try
            {
                var decision = await ShowMatteDialogAsync<string?>(dialog, radius: 28);
                verifyPasswordBox.Text = "";
                if (closed || deadline.IsCancellationRequested || host.PendingAccessApproval?.Id != active.Id) return;
                deadline.Cancel();
                var snapshot = await host.DecideDeviceAccessAsync(active.Id, decision ?? "deny", lifetime.Token);
                if (closed) return;
                verified = snapshot;
                // Enrollment commits only after the local approval reply is sent.
                if (decision == "trust")
                {
                    pendingTrustFingerprint = active.Fingerprint;
                    pendingTrustAt = Stopwatch.GetTimestamp();
                }
                feedback.Text = (decision is "once" or "trust") ? "已提交允许连接的决定。" : "已拒绝这次请求。";
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception error)
            {
                if (!closed) feedback.Text = "无法提交授权决定。" + error.Message;
            }
            finally
            {
                approvalDialog = null;
                approvalLifetime = null;
                if (!closed) Sync();
            }
        }

        showCurrentPassword.Click += async (_, _) => await ShowMacHostPasswordAsync(host);
        password.TextChanged += (_, _) => Sync();
        refresh.Click += async (_, _) => await Refresh();
        trusted.SelectionChanged += (_, _) => Sync();
        revokeTrust.Click += async (_, _) =>
        {
            if (!revokeTrust.IsEnabled || trusted.SelectedItem is not MacHostTrustedDevice device) return;
            if (!await ConfirmHostActionAsync("撤销设备信任",
                $"「{device.Name}」下次连接需要密码或机主批准。原有串流配对会保留。", "撤销信任"))
                return;
            await UpdateAsync(token => host.RevokeDeviceTrustAsync(device.Fingerprint, token), "正在撤销设备信任…");
        };
        save.Click += async (_, _) =>
        {
            if (!save.IsEnabled) return;
            string? replacement = string.IsNullOrEmpty(password.Text) ? null : password.Text;
            var result = await UpdateAsync(token => saveAccessAsync(true, replacement, token), "正在保存连接密码…", saving: true);
            if (result is null) return;
            password.Text = "";
            feedback.Text = replacement is null ? "已保存授权设置。" : "连接密码已保存（无需重启，远端与本机操作已同步）。";
            Sync();
            await saved(result);
        };
        var view = HostCard("设备授权与统一连接密码", status,
            routeHint, currentPasswordField, Label("设置 / 重置连接密码（8 至 128 字符，无需旧密码）", password), validation,
            Flow(save, refresh), feedback, fingerprintField, trustedField);
        routeHint.IsVisible = false;
        Sync();
        return (view, Sync, () => verified is { HasPassword: true }, Refresh, PollApproval, message =>
        {
            routeHint.Text = message;
            routeHint.IsVisible = !string.IsNullOrEmpty(message);
        });
    }
}
