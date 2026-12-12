using System.Net;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Layout;
using Avalonia.Media;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Streaming;
using PiuLink.Rendezvous;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private void ShowMacClientHistory() => ShowMacClientHistoryForDevice(null);

    private void ShowMacClientHistoryForDevice(Guid? hostId)
    {
        if (busy) return;
        var dialog = CreateRouteDialog("连接历史");
        var entries = saved
            .Where(host => hostId is null || host.Id == hostId)
            .SelectMany(host => HistoryFor(host).Select(entry => (Host: host, Entry: entry)))
            .OrderByDescending(item => item.Entry.ConnectedAt)
            .Take(30);
        var list = new StackPanel { Spacing = 8 };
        foreach (var (host, entry) in entries)
        {
            var route = host.ConnectionRoutes?.FirstOrDefault(item => item.Id == entry.RouteId);
            var choice = new Button
            {
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Classes = { "client-secondary" },
                Content = new StackPanel
                {
                    Spacing = 4,
                    Children =
                    {
                        new TextBlock { Text = host.DisplayName, TextWrapping = TextWrapping.Wrap },
                        new TextBlock
                        {
                            Text = $"{entry.ConnectedAt.LocalDateTime:g} · {route?.Label ?? entry.Address}",
                            Classes = { "hint" }, TextWrapping = TextWrapping.Wrap
                        }
                    }
                }
            };
            choice.Click += async (_, _) =>
            {
                choice.IsEnabled = false;
                var index = saved.FindIndex(item => item.Id == host.Id);
                if (index < 0) return;
                if ((route != null || entry.RouteId is null) && saved[index].PreferredRouteId != route?.Id)
                {
                    try { await SaveRouteProfileAsync(saved[index] with { PreferredRouteId = route?.Id }); }
                    catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { return; }
                    catch (Exception error) when (error is IOException or UnauthorizedAccessException)
                    {
                        status.Text = "无法恢复连接线路：" + error.Message;
                        choice.IsEnabled = true;
                        return;
                    }
                }
                hosts.SelectedIndex = index;
                dialog.Close();
            };
            list.Children.Add(choice);
        }
        if (list.Children.Count == 0)
            list.Children.Add(new TextBlock { Classes = { "hint" }, Text = "还没有连接记录。" });
        dialog.Content = RouteDialogBody(dialog.Title!, list, CloseRouteDialog(dialog));
        _ = ShowMatteDialogAsync(dialog);
    }

    private static IEnumerable<HostConnectionHistory> HistoryFor(HostProfile host)
    {
        if (host.ConnectionHistory is { Length: > 0 } history) return history;
        return host.LastConnectedAt is { } previous ? [new(previous, host.Address)] : [];
    }

    private static string? TryParseHistoricalAddress(string address)
    {
        try { return HostEndpoint.Parse(address).MoonlightTarget; }
        catch (FormatException) { return null; }
    }

    private async Task ShowMacRoutesAsync()
    {
        var host = SelectedHost();
        var routes = (host.ConnectionRoutes ?? []).ToList();
        Guid? preferred = host.PreferredRouteId;
        var dialog = CreateRouteDialog("连接线路管理");
        var routeRows = new StackPanel { Spacing = 7 };
        var label = new TextBox { Watermark = "线路名称", MaxLength = 80 };
        var address = new TextBox { Watermark = "主机地址或完整邀请链接", MaxLength = 2048 };
        var tunnel = new CheckBox { Content = "优先使用 P2P 直连" };
        var feedback = new TextBlock { Classes = { "hint" }, TextWrapping = TextWrapping.Wrap };
        var add = ClientButton("添加线路", () =>
        {
            try
            {
                var route = CreateAdditionalMacRoute(host, routes, address.Text, label.Text, tunnel.IsChecked == true);
                routes.Add(route);
                preferred = route.Id;
                label.Clear();
                address.Clear();
                tunnel.IsChecked = false;
                feedback.Text = "";
                RenderRoutes();
            }
            catch (ArgumentException error) { feedback.Text = error.Message; }
            catch (FormatException error) { feedback.Text = error.Message; }
        });
        var save = new Button { Content = "保存线路", Classes = { "connect" }, IsDefault = true };
        var close = CloseRouteDialog(dialog);
        var editor = new StackPanel { Spacing = 7, Children = { label, address, tunnel, add } };
        var body = new StackPanel { Spacing = 12, Children = { routeRows, ClientCard("添加连接线路", editor), feedback } };
        void RenderRoutes()
        {
            routeRows.Children.Clear();
            var defaultRoute = new RadioButton
            {
                Content = "默认线路 · " + (host.InviteLink == null ? host.Address : "主机邀请"),
                GroupName = "MacConnectionRoutes", IsChecked = !routes.Any(item => item.Id == preferred)
            };
            defaultRoute.IsCheckedChanged += (_, _) => { if (defaultRoute.IsChecked == true) preferred = null; };
            routeRows.Children.Add(defaultRoute);
            foreach (var route in routes)
            {
                var choice = new RadioButton
                {
                    Content = new StackPanel
                    {
                        Children =
                        {
                            new TextBlock { Text = route.Label, TextWrapping = TextWrapping.Wrap },
                            new TextBlock
                            {
                                Text = DescribeRoute(route.Address), Classes = { "hint" }, TextWrapping = TextWrapping.Wrap
                            }
                        }
                    },
                    GroupName = "MacConnectionRoutes", IsChecked = preferred == route.Id
                };
                choice.IsCheckedChanged += (_, _) => { if (choice.IsChecked == true) preferred = route.Id; };
                var removeRoute = ClientButton("移除", () =>
                {
                    routes.Remove(route);
                    if (preferred == route.Id) preferred = null;
                    RenderRoutes();
                });
                var renameRoute = new Button { Content = "重命名", Classes = { "client-secondary" } };
                renameRoute.Click += async (_, _) =>
                {
                    var nextName = await ShowMacRouteRenameAsync(dialog, route.Label);
                    if (nextName == null) return;
                    int index = routes.FindIndex(item => item.Id == route.Id);
                    if (index < 0) return;
                    routes[index] = routes[index] with { Label = nextName };
                    RenderRoutes();
                };

                var actions = Flow(renameRoute, removeRoute);
                DockPanel.SetDock(actions, Dock.Right);
                routeRows.Children.Add(new DockPanel { Children = { actions, choice } });
            }
        }
        RenderRoutes();
        save.Click += async (_, _) =>
        {
            body.IsEnabled = save.IsEnabled = close.IsEnabled = false;
            try
            {
                await SaveRouteProfileAsync(host with { ConnectionRoutes = routes.ToArray(), PreferredRouteId = preferred });
                status.Text = $"已保存「{host.DisplayName}」的连接线路。";
                dialog.Close();
            }
            catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            {
                feedback.Text = "保存失败：" + error.Message;
            }
            finally { body.IsEnabled = save.IsEnabled = close.IsEnabled = true; }
        };
        dialog.Content = RouteDialogBody(dialog.Title!, body, Flow(save, close));
        await ShowMatteDialogAsync(dialog);
    }

    private static HostConnectionRoute CreateAdditionalMacRoute(HostProfile host, IReadOnlyCollection<HostConnectionRoute> routes,
        string? address, string? label, bool useP2p)
    {
        var raw = address?.Trim() ?? "";
        if (raw.Length > 2048 || label is { Length: > 80 }) throw new ArgumentException("线路地址或名称过长。");
        var invite = HostInvite.Parse(raw);
        if (invite == null) HostEndpoint.Parse(raw);
        else if (HostInvite.Parse(host.InviteLink ?? "") is { } known && known.HostId != invite.HostId)
            throw new ArgumentException("邀请中的主机标识与已保存设备不符。");
        var target = invite?.Link ?? raw;
        if (useP2p && (invite is null || invite.IsDirectOnly))
            throw new ArgumentException("P2P 线路需要支持打洞的完整邀请链接。");
        if (routes.Count >= 12) throw new ArgumentException("每台电脑最多保存 12 条附加线路。");
        if (routes.Any(route => string.Equals(route.Address, target, StringComparison.OrdinalIgnoreCase) && route.UseP2p == useP2p))
            throw new ArgumentException("已存在这条线路。");
        var display = string.IsNullOrWhiteSpace(label) ? DescribeRoute(target) : label.Trim();
        return new(Guid.NewGuid(), display, target, useP2p);
    }

    private static Task<string?> ShowMacRouteRenameAsync(Window owner, string currentName)
    {
        var dialog = CreateRouteDialog("重命名线路");
        var name = new TextBox { Text = currentName, Watermark = "新线路名称", MaxLength = 80 };
        var save = new Button
        {
            Content = "确认重命名", Classes = { "connect" }, IsDefault = true, IsEnabled = !string.IsNullOrWhiteSpace(name.Text)
        };
        name.TextChanged += (_, _) => save.IsEnabled = !string.IsNullOrWhiteSpace(name.Text);
        save.Click += (_, _) =>
        {
            if (name.Text?.Trim() is { Length: > 0 } label) dialog.Close(label);
        };
        dialog.Opened += (_, _) => name.Focus();
        dialog.Content = RouteDialogBody(dialog.Title!, Label("线路名称", name), Flow(save, CloseRouteDialog(dialog)));
        return dialog.ShowDialog<string?>(owner);
    }

    private async Task SaveRouteProfileAsync(HostProfile updated)
    {
        await repository.MutateAsync(previous => previous.Select(host => host.Id == updated.Id ? host with
        {
            ConnectionRoutes = updated.ConnectionRoutes,
            PreferredRouteId = updated.PreferredRouteId
        } : host).ToArray(), lifetime.Token);
        int index = saved.FindIndex(host => host.Id == updated.Id);
        if (index >= 0)
            saved[index] = saved[index] with
            {
                ConnectionRoutes = updated.ConnectionRoutes,
                PreferredRouteId = updated.PreferredRouteId
            };
        refreshMatteHome?.Invoke();
    }

    private async Task SaveDefaultMacAddressAsync(HostProfile selected, string? address)
    {
        if (selected.InviteLink != null) throw new ArgumentException("邀请连接的默认地址由主机发布，请添加新的备用线路。");
        string nextAddress = HostEndpoint.Parse(address ?? "", EffectiveDefaultPort).MoonlightTarget;
        if (nextAddress == selected.Address) return;
        await repository.MutateAsync(previous =>
        {
            if (previous.Any(host => host.Id != selected.Id && host.InviteLink == null &&
                string.Equals(host.Address, nextAddress, StringComparison.OrdinalIgnoreCase)))
                throw new ArgumentException("该地址已经添加，请从列表选择主机。");
            var current = previous.FirstOrDefault(host => host.Id == selected.Id);
            if (current is null || current.InviteLink != null)
                throw new InvalidOperationException("该设备已变更，请重新选择设备。");
            return previous.Select(host => host.Id == selected.Id ? host with { Address = nextAddress } : host).ToArray();
        }, lifetime.Token);
        var index = saved.FindIndex(host => host.Id == selected.Id);
        if (index >= 0) saved[index] = saved[index] with { Address = nextAddress };
        pendingPermit = null;
        refreshMatteHome?.Invoke();
    }

    private async Task SaveWakeMacAsync(HostProfile selected, string? rawMac)
    {
        var mac = MacNetworkWake.NormalizeAddress(rawMac);
        if (!string.IsNullOrWhiteSpace(rawMac) && mac == null)
            throw new ArgumentException("请输入网卡的六字节 MAC 地址（例如 AA:BB:CC:DD:EE:00）。");
        await repository.MutateAsync(previous =>
            previous.Select(host => host.Id == selected.Id ? host with { MacAddress = mac } : host).ToArray(),
            lifetime.Token);
        int index = saved.FindIndex(host => host.Id == selected.Id);
        if (index >= 0) saved[index] = saved[index] with { MacAddress = mac };
        if (wakeAddress != null && wakeHost == selected.Id) wakeAddress.Text = mac;
        status.Text = mac == null ? "已清除保存的 MAC 地址。" : $"已保存唤醒 MAC 地址 {mac}。";
        refreshMatteHome?.Invoke();
    }

    private async Task ReadWebWakeMacAsync(HostProfile selected)
    {
        var endpoint = HostEndpoint.Parse(selected.Address);
        if (IsTunnelEndpoint(endpoint.Host))
            throw new InvalidOperationException("请在同一局域网用主机的直连地址读取，或手动填写网卡的 MAC 地址。");
        try
        {
            using var control = await GameStreamSessionControl.ConnectAsync(endpoint, lifetime.Token);
            string? mac = MacNetworkWake.NormalizeAddress(await control.ReadWakeAddressAsync(lifetime.Token));
            if (closed) return;
            if (mac == null)
                throw new InvalidOperationException("主机未返回有效的 MAC 地址。可从主机的网络设置中复制后手动保存。");
            await SaveWakeMacAsync(selected, mac);
        }
        catch (Exception error) when (error is IOException or HttpRequestException or TimeoutException)
        {
            throw new IOException($"无法读取 MAC 地址。{error.Message}", error);
        }
    }

    private static string DescribeRoute(string address) => HostInvite.Parse(address) is null ? address : "PiuLink 主机邀请";

    private async Task OpenMacSshAsync()
    {
        var host = SelectedHost();
        var selectedRoute = host.ConnectionRoutes?.FirstOrDefault(route => route.Id == host.PreferredRouteId);
        var target = selectedRoute is { } route && HostInvite.Parse(route.Address) is null
            ? HostEndpoint.Parse(route.Address) : HostEndpoint.Parse(host.Address);
        bool inviteRoute = selectedRoute is { } preferredRoute
            ? HostInvite.Parse(preferredRoute.Address) is not null : host.InviteLink is not null;

        var dialog = CreateRouteDialog($"{host.DisplayName} · SSH 终端");
        var hostField = new TextBox { Text = IsTunnelEndpoint(target.Host) && inviteRoute ? null : target.Host, MaxLength = 253 };
        var user = new TextBox { MaxLength = 64 };
        var port = new TextBox { Text = "22", MaxLength = 5 };
        var feedback = new TextBlock { Classes = { "hint" }, TextWrapping = TextWrapping.Wrap };
        if (!inviteRoute)
        {
            status.Text = "正在读取主机的 SSH 配置…";
            try
            {
                var profile = await new HostSshInfoClient().GetAsync(target, lifetime.Token);
                user.Text = profile.Username;
                port.Text = profile.Port.ToString(System.Globalization.CultureInfo.InvariantCulture);
            }
            catch (Exception error) when (error is IOException or HttpRequestException or TimeoutException or OperationCanceledException)
            {
                if (lifetime.IsCancellationRequested) return;
                feedback.Text = "无法自动获取 SSH 配置，可输入主机的 SSH 用户名和端口。";
            }
            status.Text = MacClientIdleStatus();
        }
        else
        {
            feedback.Text = "邀请隧道不转发 SSH。请输入这台电脑可直接访问的 SSH 地址。";
        }

        var launch = new Button { Content = "打开终端", Classes = { "connect" }, IsDefault = true };
        launch.Click += async (_, _) =>
        {
            var hostname = hostField.Text?.Trim().Trim('[', ']') ?? "";
            var username = user.Text?.Trim() ?? "";
            bool validHost = Uri.CheckHostName(hostname) is not UriHostNameType.Unknown ||
                IPAddress.TryParse(hostname, out _);
            if (!validHost || hostname.StartsWith('-') || username.Length == 0 || username.StartsWith('-') ||
                username.Any(character => !char.IsAsciiLetterOrDigit(character) && character is not ('_' or '.' or '-')) ||
                !ushort.TryParse(port.Text, out var number) || number == 0)
            {
                feedback.Text = "请输入有效的 SSH 地址、用户名和端口。";
                return;
            }
            launch.IsEnabled = false;
            try
            {
                var uri = new UriBuilder("ssh", hostname, number) { UserName = username }.Uri;
                if (!await Launcher.LaunchUriAsync(uri))
                {
                    feedback.Text = "未找到可打开 SSH 链接的终端应用。";
                    return;
                }
                dialog.Close();
            }
            catch (Exception error) when (error is IOException or InvalidOperationException or UriFormatException)
            {
                feedback.Text = "无法打开终端：" + error.Message;
            }
            finally { launch.IsEnabled = true; }
        };
        var settings = new StackPanel
        {
            Spacing = 8,
            Children = { Label("SSH 地址", hostField), Label("用户名", user), Label("端口", port), feedback }
        };
        dialog.Content = RouteDialogBody(dialog.Title!, settings, Flow(launch, CloseRouteDialog(dialog)));
        await ShowMatteDialogAsync(dialog);
    }

    private static Window CreateRouteDialog(string title) => new()
    {
        Title = title, Width = 490, MaxHeight = 650, SizeToContent = SizeToContent.Height,
        CanResize = false, WindowStartupLocation = WindowStartupLocation.CenterOwner,
        Classes = { "matte-dialog" }
    };

    private static Button CloseRouteDialog(Window dialog)
    {
        var close = ClientButton("取消", dialog.Close);
        close.IsCancel = true;
        return close;
    }

    private static Control RouteDialogBody(string title, Control content, Control footer) => new ScrollViewer
    {
        Content = new Border
        {
            Classes = { "matte-dialog" },
            Child = new StackPanel
            {
                Spacing = 14,
                Children = { new TextBlock { Text = title, Classes = { "dialog-title" } }, content, footer }
            }
        }
    };
}
