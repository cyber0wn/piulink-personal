using System.Net;
using System.Net.Sockets;
using System.Reflection;
using System.Text;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Media.Imaging;
using Avalonia.Threading;
using Avalonia.VisualTree;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Storage;
using PiuLink.Client.Core.Streaming;
using PiuLink.Mac;

internal static class Program
{
    [STAThread]
    public static int Main(string[] args)
    {
        if (args is ["--host-invite-qr-probe"])
        {
            MacHostInviteQrTests.Check();
            return 0;
        }
        if (args is ["--host-diagnostics-probe"])
        {
            using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(12));
            MacHostLocalProbeTests.CheckAsync(deadline.Token).GetAwaiter().GetResult();
            return 0;
        }
        if (args is ["--host-login-startup-probe"])
        {
            MacHostLoginStartupTests.CheckAsync().GetAwaiter().GetResult();
            return 0;
        }
        if (args is ["--host-route-recovery-probe"])
        {
            MacPairedRouteRecoveryTests.CheckAsync().GetAwaiter().GetResult();
            return 0;
        }
        bool checkLinuxInvites = args is ["--check-linux-invites", _];
        bool compactCapture = args is ["--capture-matte-simple", _];
        bool captureMatte = compactCapture || args is ["--capture-matte", _];
        bool checkMatteFlows = args is ["--check-matte-flows", _];
        AppBuilder.Configure<App>().UsePlatformDetect().SetupWithoutStarting();
        var directory = Path.GetFullPath((captureMatte || checkMatteFlows || checkLinuxInvites ? args[1] : args.FirstOrDefault()) ?? Path.Combine(Path.GetTempPath(), "piulink-desktop-" + Guid.NewGuid()));
        Directory.CreateDirectory(directory);
        using var stop = new CancellationTokenSource(TimeSpan.FromSeconds(45));
        int result = 1;
        Dispatcher.UIThread.Post(async () =>
        {
            try
            {
                if (checkLinuxInvites) await LinuxInviteFlowTests.CheckAsync(directory, stop.Token);
                else if (captureMatte) await CaptureWebMatteAsync(directory, compactCapture, stop.Token);
                else if (checkMatteFlows) await MacWebMatteFlowTests.CheckAsync(directory, stop.Token);
                else await CheckAsync(directory, stop.Token);
                result = 0;
            }
            catch (Exception error) { Console.Error.WriteLine(error); }
            finally { stop.Cancel(); }
        });
        Dispatcher.UIThread.MainLoop(stop.Token);
        return result;
    }

    private static async Task CaptureWebMatteAsync(string directory, bool compactCapture, CancellationToken token)
    {
        var markup = MacMatteWebHost.LoadMarkup();
        int styleStart = markup.IndexOf("<style>", StringComparison.Ordinal) + "<style>\n".Length;
        int styleEnd = markup.IndexOf("</style>", styleStart, StringComparison.Ordinal) - 1;
        var cssSha = Convert.ToHexString(System.Security.Cryptography.SHA256.HashData(
            Encoding.UTF8.GetBytes(markup[styleStart..styleEnd]))).ToLowerInvariant();
        Console.WriteLine("Windows stylesheet SHA256: " + cssSha);
        Check(cssSha == "754d54f903a76e7e577be224a42a7ad067d8442e72ff32cf5db9a7d4e26d594b",
            "the Mac browser directly imports the canonical Windows stylesheet");
        File.WriteAllText(Path.Combine(directory, "mac-matte.html"), markup);
        var repository = new JsonHostRepository(Path.Combine(directory, "matte-hosts.json"));
        var now = DateTimeOffset.UtcNow;
        await repository.SaveAsync([
            new(Guid.NewGuid(), "示例主机 A", "192.0.2.1:48989", now, LastConnectedAt: now,
                StreamSettings: StreamProfile.Default with { Resolution = "1920x1080" }),
            new(Guid.NewGuid(), "示例主机 B", "192.0.2.2:48989", now),
            new(Guid.NewGuid(), "示例主机 C", "192.0.2.3:48989", now)
        ], token);
        async Task CaptureAsync(MainWindow window, string name)
        {
            await Task.Delay(380, token);
            var path = Path.Combine(directory, name + ".png");
            window.CaptureMatteWorkspace(path);
            await WaitAsync(() => File.Exists(path), token);
        }
        var current = new MainWindow(repository, useMatteWeb: true);
        current.Show();
        try
        {
            await current.MatteWorkspaceReady.WaitAsync(token);
            await CaptureAsync(current, "mac-home");
            current.InvokeMatteWorkspaceAction("new");
            await CaptureAsync(current, "mac-add");
            current.InvokeMatteWorkspaceAction("close");
            current.InvokeMatteWorkspaceAction("settings");
            await CaptureAsync(current, "mac-settings");
            if (!compactCapture)
            {
                current.InvokeMatteWorkspaceAction("settings-tab-community");
                await Task.Delay(140, token);
                current.InvokeMatteWorkspaceAction("about");
                await CaptureAsync(current, "mac-about");
                current.InvokeMatteWorkspaceAction("close");
                current.InvokeMatteWorkspaceAction("menu");
                await CaptureAsync(current, "mac-actions");
                current.InvokeMatteWorkspaceAction("routes");
                await CaptureAsync(current, "mac-routes");
                current.InvokeMatteWorkspaceAction("close");
                current.InvokeMatteWorkspaceAction("connect");
                await CaptureAsync(current, "mac-confirm");
                current.InvokeMatteWorkspaceAction("answer-cancel");
            }
        }
        finally { current.Close(); }
        var empty = new MainWindow(new JsonHostRepository(Path.Combine(directory, "empty-matte-hosts.json")), useMatteWeb: true);
        empty.Show();
        try
        {
            await empty.MatteWorkspaceReady.WaitAsync(token);
            await CaptureAsync(empty, "mac-empty");
        }
        finally { empty.Close(); }
        Check(true, "live macOS WebKit rendered the canonical home and dialogs through the application bridge");
    }

    private static async Task CheckAsync(string directory, CancellationToken token)
    {
        MacHostInviteQrTests.Check();
        await MacHostLoginStartupTests.CheckAsync();
        await MacHostLocalProbeTests.CheckAsync(token);
        await MacPairedRouteRecoveryTests.CheckAsync();
        Check(MacHostRuntime.DescribeExit(80).Contains("48989") &&
              MacHostRuntime.DescribeExit(81).Contains("48984") &&
              MacHostRuntime.DescribeExit(81, 45691).Contains("45686") &&
              MacHostRuntime.DescribeExit(82).Contains("48011") &&
              MacHostRuntime.DescribeExit(1).Contains("查看主机日志"),
            "Mac Host explains each required port conflict and reports other failures generically");
        Check(MainWindow.IsPairingRejected(new HttpRequestException(HttpRequestError.SecureConnectionError)) &&
            MainWindow.IsPairingRejected(new HttpRequestException(null, null, HttpStatusCode.Forbidden)) &&
            !MainWindow.IsPairingRejected(new HttpRequestException(HttpRequestError.ConnectionError)),
            "a reachable Host rejecting the stored pairing offers authorization, while connection failures stay distinct");
        string portProfile = Path.Combine(directory, "isolated-port-profile");
        Directory.CreateDirectory(portProfile);
        string config = Path.Combine(portProfile, "sunshine.conf");
        await File.WriteAllTextAsync(config, "unrelated = keep\n", token);
        using (var portRuntime = new MacHostRuntime(portProfile))
        {
            Check(portRuntime.HttpPort == 48989, "an empty Mac Host port configuration uses the new base");
            await portRuntime.SaveHttpPortAsync(45691, token);
            Check(portRuntime.HttpPort == 45691 && MacHostPortConfig.Read(portProfile) == 45691 &&
                (await File.ReadAllTextAsync(config, token)).Contains("unrelated = keep", StringComparison.Ordinal),
                "Mac custom port persists and preserves other settings");
            await portRuntime.SaveHttpPortAsync(null, token);
            Check(portRuntime.HttpPort == 48989 && !File.ReadLines(config).Any(line => line.StartsWith("port", StringComparison.Ordinal)),
                "resetting the Mac port removes the override");
        }
        string firstRunProfile = Path.Combine(directory, "fresh-port-profile");
        MacHostPortConfig.Write(firstRunProfile, 45692);
        if (!OperatingSystem.IsWindows())
            Check(File.GetUnixFileMode(firstRunProfile) == (UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute),
                "saving a port before the first Mac Host launch creates a private profile");
        var repository = new JsonHostRepository(Path.Combine(directory, "hosts.json"));
        var first = new HostProfile(Guid.NewGuid(), "示例主机 A", "192.0.2.1:47989", DateTimeOffset.UtcNow,
            LastConnectedAt: DateTimeOffset.UtcNow,
            RecentApplications: ["Desktop"], DisplayId: "previous-screen",
            StreamSettings: StreamProfile.Default with { DisplayMode = "borderless", VideoCodec = "AV1", EnableHdr = true, EnableYuv444 = true },
            MacAddress: "02:11:22:AA:BB:CC");
        var second = new HostProfile(Guid.NewGuid(), "示例主机 B", "192.0.2.2:48989", DateTimeOffset.UtcNow.AddDays(-1));
        await repository.SaveAsync([first, second], token);
        var window = (MainWindow)Activator.CreateInstance(typeof(MainWindow),
            BindingFlags.Instance | BindingFlags.NonPublic, null, [repository], null)!;
        try
        {
            window.Show();
            T Field<T>(string name) => (T)typeof(MainWindow).GetField(name, BindingFlags.NonPublic | BindingFlags.Instance)!.GetValue(window)!;
            T Control<T>(string label) where T : ContentControl =>
                window.GetVisualDescendants().OfType<T>().Single(item => Equals(item.Content, label));
            string RouteLabel(string label) => OperatingSystem.IsMacOS() ? label switch
            {
                "远程控制" => "连接",
                "串流设置" => "画面与输入",
                "帮助与更新" => "应用设置",
                _ => label
            } : label;
            void Route(string label) => window.GetVisualDescendants().OfType<RadioButton>()
                .Single(item => Equals(item.Content, RouteLabel(label)) && item.GroupName is "MacWorkspace" or "Workspace")
                .IsChecked = true;
            Border ClientFooter() => ((Grid)window.Content!).Children.OfType<Border>().Single(border => border.Classes.Contains("status"));
            Border HostQr() => window.GetVisualDescendants().OfType<Border>().Single(border => border.Name == "HostInviteQrCard");
            Point Position(Control element) => element.TranslatePoint(default, window) ??
                throw new InvalidOperationException("Expected a control in the visible workspace.");
            (Border Computer, Border Library) ClientCards() => (
                window.GetVisualDescendants().OfType<Border>().Single(card => card.Classes.Contains("client-target")),
                window.GetVisualDescendants().OfType<Border>().Single(card => card.Classes.Contains("client-library")));
            Border LocalHostCard() => window.GetVisualDescendants().OfType<Border>()
                .Single(card => card.Classes.Contains("client-local-host"));
            void SaveWorkspaceImage(string name)
            {
                using var image = new RenderTargetBitmap(PixelSize.FromSize(window.ClientSize, 1), new Vector(96, 96));
                image.Render(window);
                image.Save(Path.Combine(directory, name + ".png"));
            }
            await WaitAsync(() => Field<Button>("connect").IsEffectivelyEnabled, token);
            Check(Field<ComboBox>("hosts").SelectedIndex == 0, "recent computer and app restore");
            if (OperatingSystem.IsMacOS())
            {
                var secret = new SecureEntryTextBox { PasswordChar = '●', Text = "test-fixture-input" };
                var peer = Avalonia.Automation.Peers.ControlAutomationPeer.CreatePeerForElement(secret);
                var value = (Avalonia.Automation.Provider.IValueProvider)peer;
                Check(value.Value is null && secret.Text == "test-fixture-input",
                    "password controls preserve input without publishing it through accessibility");
                var yuv444 = Field<CheckBox>("yuv444");
                Check(yuv444.IsChecked == true, "Mac restores the selected host's 4:4:4 preference");
                Field<ComboBox>("hosts").SelectedIndex = 1;
                Check(yuv444.IsChecked == false, "4:4:4 defaults to off for another host");
                Field<ComboBox>("hosts").SelectedIndex = 0;
                yuv444.IsChecked = false;
                var streamSettings = typeof(MainWindow).GetMethod("ReadStreamSettings", BindingFlags.Instance | BindingFlags.NonPublic)!;
                Check(streamSettings.Invoke(window, [first]) is StreamProfile { EnableYuv444: false, VideoCodec: "AV1" },
                    "the next Mac stream keeps its selected codec and 4:4:4 preference");
                yuv444.IsChecked = true;
                Field<ComboBox>("hosts").SelectedIndex = 1;
                Control<Button>("连接历史").RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                await WaitAsync(() => window.OwnedWindows.Count == 1, token);
                var history = window.OwnedWindows.Single();
                var lastComputer = history.GetVisualDescendants().OfType<Button>().Single(button =>
                    button.Content is StackPanel entry &&
                    entry.Children.OfType<TextBlock>().Any(text => text.Text == first.Name));
                lastComputer.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                Check(Field<ComboBox>("hosts").SelectedIndex == 0 && !history.IsVisible,
                    "Mac connection history switches to the chosen computer");
                var discoveredId = Guid.NewGuid();
                var ipv6 = new DiscoveredHost("Advertised computer", "[fe80::2%7]:41715") { HostId = discoveredId };
                var ipv4 = new DiscoveredHost("Advertised computer", "192.0.2.2:41715") { HostId = discoveredId };
                var legacy = new DiscoveredHost("Legacy computer", "192.0.2.3");
                Check(MainWindow.MergeDiscoveredHosts([ipv6, ipv4, legacy, legacy], new HashSet<string>())
                    .SequenceEqual([ipv4, legacy]), "discovery deduplicates host identity and prefers a reachable IPv4 route");
                Check(MainWindow.MergeDiscoveredHosts([ipv4, ipv6], new HashSet<string> { ipv6.Address })
                    .SequenceEqual([ipv6]), "discovery keeps the saved address of the same Host");
                Check(MacNetworkWake.NormalizeAddress(" 02-11-22-aa-bb-cc ") == "02:11:22:AA:BB:CC" &&
                    MacNetworkWake.NormalizeAddress("FF:FF:FF:FF:FF:FF") is null &&
                    MacNetworkWake.NormalizeAddress("00:00:00:00:00:00") is null &&
                    MacNetworkWake.ParseActiveSetting("Currently in use:\n   womp    1\r\n") == true &&
                    MacNetworkWake.ParseActiveSetting("womp 0\n") == false &&
                    MacNetworkWake.ParseActiveSetting("not_womp 1") is null,
                    "Mac Wake-on-LAN recognition rejects unusable MAC addresses and understands current pmset state");
                Route("我的设备");
                await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                Check(Control<Button>("发送唤醒包").IsEnabled, "a saved MAC enables Wake-on-LAN for its own host");
                Field<ComboBox>("hosts").SelectedIndex = 1;
                Check(!Control<Button>("发送唤醒包").IsEnabled && string.IsNullOrEmpty(Field<TextBox>("wakeAddress").Text),
                    "switching hosts never inherits the previous Wake-on-LAN MAC");
                Field<ComboBox>("hosts").SelectedIndex = 0;
                Route("连接");
                await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                var run = typeof(MainWindow).GetMethod("Run", BindingFlags.NonPublic | BindingFlags.Instance)!;
                var routeError = new HttpRequestException("Simulated local route failure",
                    new SocketException((int)SocketError.HostUnreachable));
                var operation = (Task)run.Invoke(window, [(Func<Task>)(() => Task.FromException(routeError)), null])!;
                await WaitAsync(() => window.OwnedWindows.Count == 1, token);
                var unreachable = window.OwnedWindows.Single();
                Check(unreachable.GetVisualDescendants().OfType<Button>().Any(button => Equals(button.Content, "打开本地网络设置")),
                    "Mac route failure offers access to local network settings");
                unreachable.Close();
                await operation;
                var waitForStreamExit = new TaskCompletionSource();
                var liveAction = Field<Button>("liveStreamModeButton");
                var activeOperation = (Task)run.Invoke(window, [(Func<Task>)(() => waitForStreamExit.Task), null])!;
                try
                {
                    liveAction.IsVisible = true;
                    Check(liveAction.IsEffectivelyEnabled && !Field<Button>("connect").IsEffectivelyEnabled,
                        "live stream controls stay enabled while the connection action is busy");
                }
                finally
                {
                    liveAction.IsVisible = false;
                    waitForStreamExit.SetResult();
                    await activeOperation;
                }
                using (var source = new StreamReader(new MemoryStream()))
                using (var companion = new HostCompanionClient())
                using (var control = (GameStreamSessionControl)Activator.CreateInstance(typeof(GameStreamSessionControl),
                    BindingFlags.Instance | BindingFlags.NonPublic, null,
                    [HostEndpoint.Parse(first.Address), "test-host", null, new HttpClient(new UnidentifiedCaptureResponse()), 48011], null)!)
                using (var unidentifiedSession = (IDisposable)Activator.CreateInstance(
                    typeof(MainWindow).GetNestedType("LiveModeSession", BindingFlags.NonPublic)!,
                    [window, first.Id, companion, control, Guid.NewGuid().ToString("D"), source])!)
                {
                    var adjust = (Task)unidentifiedSession.GetType().GetMethod("OpenAsync")!.Invoke(unidentifiedSession, null)!;
                    await WaitAsync(() => window.OwnedWindows.Count == 1, token);
                    var displayDialog = window.OwnedWindows.Single();
                    await WaitAsync(() => displayDialog.GetVisualDescendants().OfType<TextBlock>().Any(
                        text => text.Text?.Contains("主机未报告当前采集的屏幕", StringComparison.Ordinal) == true), token);
                    Check(!displayDialog.GetVisualDescendants().OfType<Button>().Any(button => button.IsEffectivelyVisible &&
                        button.Content is "切换到超级屏幕" or "创建虚拟屏幕" or "切换串流到此屏幕"),
                        "Mac explains an unidentified capture in the live dialog without offering display mutations");
                    displayDialog.Close();
                    await adjust;
                }
                Check(window.GetVisualDescendants().OfType<TextBlock>().Any(text =>
                          text.Classes.Contains("client-target-name") && text.Text == first.Name) &&
                      window.GetVisualDescendants().OfType<SelectableTextBlock>().Any(text =>
                          text.Classes.Contains("client-target-address") && text.Text == first.Address),
                    "Mac landing displays the selected computer and address");
                Check(window.GetVisualDescendants().OfType<TextBlock>().Any(text =>
                        text.Classes.Contains("client-status-text") && text.Text == Field<TextBlock>("status").Text),
                    "Mac landing displays the live connection status");
                var (computer, library) = ClientCards();
                var local = LocalHostCard();
                Check(Position(local).Y > Position(computer).Y && !library.IsEffectivelyVisible &&
                      Position(local).X == Position(computer).X && Math.Abs(local.Bounds.Width - computer.Bounds.Width) < 1,
                    "the wide Mac home leads with one device, keeps the local Host entry below it, and opens apps on demand");
                var remoteApps = Field<ComboBox>("apps");
                remoteApps.ItemsSource = new[] { "Desktop", "Steam" };
                remoteApps.SelectedItem = "Desktop";
                Route("我的设备");
                Route("连接");
                await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                SaveWorkspaceImage("desktop-client-connection-wide");
                var aboutButton = window.GetVisualDescendants().OfType<Button>().Single(item =>
                    item.IsEffectivelyVisible && Avalonia.Automation.AutomationProperties.GetName(item) == "关于 PiuLink · 开源与交流");
                aboutButton.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                await WaitAsync(() => window.OwnedWindows.Count == 1, token);
                var aboutDialog = window.OwnedWindows.Single();
                Check(aboutDialog.Title == "关于 PiuLink" && window.Content is Control { Effect: Avalonia.Media.BlurEffect } &&
                      aboutDialog.GetVisualDescendants().OfType<Button>().Any(button => Equals(button.Content, "提交 GitHub Issue")),
                    "Mac brand opens the frosted About dialog with community links");
                using (var image = new RenderTargetBitmap(PixelSize.FromSize(aboutDialog.ClientSize, 1), new Vector(96, 96)))
                {
                    image.Render(aboutDialog);
                    image.Save(Path.Combine(directory, "desktop-about.png"));
                }
                aboutDialog.Close();
                await WaitAsync(() => window.Content is Control { Effect: null }, token);
                Control<Button>("连接桌面").RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                await WaitAsync(() => window.OwnedWindows.Count == 1, token);
                var desktopConfirm = window.OwnedWindows.Single();
                Check(desktopConfirm.Title == "核对本次连接" &&
                      window.GetVisualDescendants().OfType<Button>().Any(button =>
                          Equals(button.Content, "取消连接") && button.IsEffectivelyVisible),
                    "Mac desktop startup exposes cancellation and keeps the peer confirmation");
                desktopConfirm.Close();
                await WaitAsync(() => window.OwnedWindows.Count == 0 &&
                    !window.GetVisualDescendants().OfType<Button>().Any(button =>
                        Equals(button.Content, "取消连接") && button.IsEffectivelyVisible), token);
                var routes = typeof(MainWindow).GetMethod("ShowMacRoutesAsync", System.Reflection.BindingFlags.Instance | System.Reflection.BindingFlags.NonPublic)!;
                var routeTask = (Task)routes.Invoke(window, null)!;
                await WaitAsync(() => window.OwnedWindows.Count == 1, token);
                var routeDialog = window.OwnedWindows.Single();
                routeDialog.GetVisualDescendants().OfType<TextBox>().Single(field => field.Watermark == "线路名称").Text = "备用局域网";
                routeDialog.GetVisualDescendants().OfType<TextBox>().Single(field => field.Watermark == "主机地址或完整邀请链接").Text = "192.0.2.19:48989";
                routeDialog.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "添加线路"))
                    .RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                routeDialog.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "重命名"))
                    .RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                await WaitAsync(() => routeDialog.OwnedWindows.Count == 1, token);
                var renameDialog = routeDialog.OwnedWindows.Single();
                renameDialog.GetVisualDescendants().OfType<TextBox>().Single().Text = "工作室直连";
                renameDialog.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "确认重命名"))
                    .RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                await WaitAsync(() => routeDialog.OwnedWindows.Count == 0 &&
                    routeDialog.GetVisualDescendants().OfType<TextBlock>().Any(text => text.Text == "工作室直连"), token);
                routeDialog.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "保存线路"))
                    .RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                await routeTask;
                var persistedRoute = (await repository.LoadAsync(token)).Single(item => item.Id == first.Id);
                Check(persistedRoute.ConnectionRoutes is [var route] && route.Address == "192.0.2.19:48989" &&
                      route.Label == "工作室直连" && persistedRoute.PreferredRouteId == route.Id && persistedRoute.Address == first.Address,
                    "the Mac route editor renames and saves a preferred endpoint without changing the address or pin");
                Control<Button>("打开应用列表").RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                var search = window.GetVisualDescendants().OfType<TextBox>()
                    .Single(field => field.Watermark == "搜索应用");
                var appList = window.GetVisualDescendants().OfType<ListBox>()
                    .Single(list => list.Classes.Contains("client-app-list"));
                appList.SelectedItem = "Steam";
                Check(Equals(remoteApps.SelectedItem, "Steam"), "the visible Mac app list selects the app used for streaming");
                var favorite = window.GetVisualDescendants().OfType<Button>().Single(button =>
                    Avalonia.Automation.AutomationProperties.GetAutomationId(button) == "ToggleFavoriteApp");
                favorite.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                await WaitAsync(() => Equals(favorite.Content, "取消收藏") && favorite.IsEffectivelyEnabled, token);
                var storedFavorites = await repository.LoadAsync(token);
                Check(storedFavorites.Single(item => item.Id == first.Id).FavoriteApplications is ["Steam"] &&
                      storedFavorites.Single(item => item.Id == second.Id).FavoriteApplications is null,
                    "Mac app favorites persist for the selected computer only");
                Control<RadioButton>("收藏").IsChecked = true;
                Check(appList.Items.OfType<string>().SequenceEqual(["Steam"]),
                    "the Mac favorites filter lists the current computer's favorites");
                favorite.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                await WaitAsync(() => appList.Items.Count == 0 && !favorite.IsEnabled, token);
                Check((await repository.LoadAsync(token)).Single(item => item.Id == first.Id).FavoriteApplications is { Length: 0 },
                    "removing a Mac favorite updates saved data and clears the active filter");
                Control<RadioButton>("全部").IsChecked = true;
                appList.SelectedItem = "Desktop";
                search.Text = "steam";
                await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                Check(appList.Items.OfType<string>().SequenceEqual(["Steam"]) && Equals(remoteApps.SelectedItem, "Steam"),
                    "Mac app search filters the remote list and synchronizes the launch selection");
                search.Text = "";
                Control<RadioButton>("最近").IsChecked = true;
                Check(appList.Items.OfType<string>().SequenceEqual(["Desktop"]) && Equals(remoteApps.SelectedItem, "Desktop"),
                    "Mac recent apps use the selected computer's saved app history");
                Control<RadioButton>("全部").IsChecked = true;
                Field<ComboBox>("hosts").SelectedIndex = 1;
                Check(Control<Button>("授权并连接").Classes.Contains("client-primary") && !Field<Button>("connect").IsVisible,
                    "Mac landing prioritizes authorization when no app is selected");
                Field<ComboBox>("hosts").SelectedIndex = 0;
                Route("我的设备");
                async Task ChangeRemarkAsync(string value)
                {
                    Control<Button>("编辑备注").RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                    await WaitAsync(() => window.OwnedWindows.Count != 0, token);
                    var dialog = window.OwnedWindows.Single();
                    dialog.GetVisualDescendants().OfType<TextBox>().Single().Text = value;
                    dialog.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "保存备注"))
                        .RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                    string expected = value.Length == 0 ? "已恢复设备原名称。" : "已保存设备备注。";
                    await WaitAsync(() => window.OwnedWindows.Count == 0 &&
                        Field<TextBlock>("status").Text == expected, token);
                }
                await ChangeRemarkAsync(" 工作电脑 ");
                var remarked = (await repository.LoadAsync(token)).Single(host => host.Id == first.Id);
                Check(remarked.Name == first.Name && remarked.Remark == "工作电脑" &&
                    remarked.DisplayName == "工作电脑" && remarked.Id == first.Id,
                    "Mac device remarks trim and persist a local label without replacing the original identity");
                await ChangeRemarkAsync("");
                var reset = (await repository.LoadAsync(token)).Single(host => host.Id == first.Id);
                Check(reset.Remark is null && reset.DisplayName == first.Name,
                    "clearing the Mac device remark restores the original host name");
                Route("连接");
                await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                Control<Button>("管理本机被控").RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                var compactEntry = window.GetVisualDescendants().OfType<Button>().Single(button => Avalonia.Automation.AutomationProperties.GetName(button) == "高级控制台与诊断");
                Check(compactEntry.IsEffectivelyVisible, "Mac Host initially presents the upstream compact stage");
                compactEntry.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                var hostSections = window.GetVisualDescendants().OfType<RadioButton>()
                    .Where(button => button.GroupName == "MacHostSections").ToArray();
                string? HostSectionName(RadioButton button) => Avalonia.Automation.AutomationProperties.GetName(button);
                void HostSection(string name)
                {
                    hostSections.Single(button => HostSectionName(button) == name).IsChecked = true;
                    Dispatcher.UIThread.RunJobs(DispatcherPriority.Background);
                }
                Check(hostSections.Select(HostSectionName).SequenceEqual(["连接", "屏幕", "设备", "网络", "偏好设置"]),
                    "Mac Host uses the upstream five-section sidebar");
                Check(!ClientFooter().IsVisible && Control<Button>("启动主机").IsEffectivelyVisible &&
                      Control<Button>("连接密码与授权").IsEffectivelyVisible,
                    "Mac Host opens to its connection hero with access settings");
                var guardian = Control<CheckBox>("自动清理残留会话");
                Check(guardian.IsEffectivelyVisible && !guardian.IsEffectivelyEnabled && guardian.IsChecked == true,
                    "Mac Host shows the guardian default and waits for an actual Host status before editing");
                Check(Position(HostQr()).X > Position(Control<Button>("启动主机")).X &&
                      Control<Button>("返回连接").IsEffectivelyVisible,
                    "the wide Host places the invitation alongside the controls and the return action in the sidebar");
                SaveWorkspaceImage("desktop-host-connection-wide");
                Check(!Control<Button>("扫码配对").IsEnabled && !Control<Button>("复制连接邀请").IsEnabled,
                    "Mac Host invitation shortcuts require a running host");
                var inviteDetails = window.GetVisualDescendants().OfType<Expander>().Single(item => Equals(item.Header, "邀请设置"));
                var collapsedQrPosition = Position(HostQr());
                inviteDetails.IsExpanded = true;
                await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                Check(!Control<Button>("生成直连邀请").IsEnabled && !Control<Button>("重试读取").IsEffectivelyVisible &&
                      !window.GetVisualDescendants().OfType<Button>()
                          .Any(button => Equals(button.Content, "关闭邀请") && button.IsEffectivelyVisible),
                    "Mac advanced invitation actions require a running host");
                Check(Position(HostQr()) == collapsedQrPosition,
                    "Expanding invitation settings does not move the QR card");
                var externalInvite = Control<CheckBox>("使用外部 P2P");
                Check(externalInvite.IsChecked == false && !externalInvite.IsEnabled,
                    "Mac external P2P invitation requires explicit opt-in and a verified running Host");
                var consoleStage = window.GetVisualDescendants().OfType<Grid>().Single(item => item.Name == "HostConsoleStage");
                var disconnectConsole = consoleStage.GetVisualDescendants().OfType<Button>()
                    .Single(item => Equals(item.Content, "断开串流"));
                Check(!disconnectConsole.IsEnabled && !disconnectConsole.IsEffectivelyVisible &&
                      !Control<Button>("清除可恢复会话").IsEffectivelyVisible,
                    "the session banner remains hidden without active or retained session state");
                foreach (var (section, representative) in new (string, string)[]
                {
                    ("连接", "启动主机"), ("屏幕", "刷新屏幕"), ("设备", "刷新发布列表"),
                    ("网络", "刷新收件设备"), ("偏好设置", "打开主机日志")
                })
                {
                    HostSection(section);
                    Check(Control<Button>(representative).IsEffectivelyVisible,
                        $"the {section} section shows its Host controls");
                }
                Check(Control<Button>("辅助功能设置").IsEnabled,
                    "Mac exposes system input authorization settings from Host preferences");
                HostSection("设备");
                Check(Control<CheckBox>("允许客户端回传麦克风").IsChecked == false &&
                      window.GetVisualDescendants().OfType<ComboBox>().Any(combo =>
                          combo.PlaceholderText == "选择虚拟音频设备" && combo.SelectedItem is null && !combo.IsEnabled),
                    "Mac Host microphone return is off and does not select a device by default");
                Check(!Control<Button>("请求辅助功能权限").IsEnabled &&
                      window.GetVisualDescendants().OfType<TextBlock>().Any(text => text.Text == "尚未确认远程键盘和鼠标权限。"),
                    "Mac Host leaves input status unknown and disables its permission request when the helpers are missing");
                Check(!window.GetVisualDescendants().OfType<StackPanel>().Single(panel => panel.Name == "HostStartupPermissions").IsVisible,
                    "Mac Host does not offer system permission actions when the helpers are missing");
                Check(!window.GetVisualDescendants().OfType<CheckBox>().Any(box => Equals(box.Content, "启用设备授权")) &&
                      !Control<Button>("保存授权设置").IsEnabled && !Control<Button>("刷新授权状态").IsEnabled &&
                      window.GetVisualDescendants().OfType<TextBlock>().Any(text => text.Text == "启动主机后可管理设备授权。"),
                    "Mac Host device access is always enabled and only editable for a verified running Host");
                Check(!Control<Button>("刷新发布列表").IsEnabled && !Control<Button>("发布应用").IsEnabled &&
                      !Control<Button>("取消发布").IsEnabled,
                    "Mac published-app management requires a running Host");
                Check(!Control<Button>("刷新设备").IsEnabled && !Control<Button>("撤销全部配对").IsEnabled,
                    "paired-device management requires a running host");
                HostSection("网络");
                Check(!Control<Button>("选择文件并发送").IsEnabled && !Control<Button>("刷新收件设备").IsEnabled &&
                      !Control<Button>("停止发送").IsVisible,
                    "Mac Host file sending remains unavailable until a running Host verifies a file recipient");
                HostSection("屏幕");
                var live = MainWindow.DescribeHostMenu(new MainWindow.HostMenuState(true, false, true,
                    new MacHostSession(Guid.NewGuid(), "127.0.0.1", 1920, 1080, 60, "streaming"),
                    false, true, true, true));
                Check(live.Status.Contains("1920 × 1080") && live.ShowDisconnect && live.DisconnectEnabled &&
                      live.HostAction == "停止主机", "Mac menu bar reports the verified live Host session");
                var pending = new MainWindow.HostMenuState(true, false, true, null,
                    false, true, false, true, Guid.NewGuid());
                Check(MainWindow.DescribeHostMenu(pending).Status == "有远程连接请求" &&
                      MainWindow.DescribeHostMenu(pending with { PendingApproval = null }).Status == "等待客户端连接" &&
                      MainWindow.DescribeHostMenu(pending with { Running = false }).Status == "主机已停止",
                    "Mac menu bar reports only pending approvals from a running Host");
                var retained = pending with { PendingApproval = null, RetainedSession = Guid.NewGuid(), CanRelease = true };
                var retainedMenu = MainWindow.DescribeHostMenu(retained);
                Check(retainedMenu.Status == "有可恢复会话" && retainedMenu.ShowDisconnect &&
                      retainedMenu.DisconnectLabel == "清除可恢复会话…" && retainedMenu.DisconnectEnabled &&
                      !MainWindow.DescribeHostMenu(retained with { Changing = true }).DisconnectEnabled,
                    "Mac menu bar exposes retained session cleanup separately from active stream disconnect");
                Check(!Control<Button>("切换串流屏幕").IsEffectivelyVisible && !Control<Button>("切换串流屏幕").IsEnabled,
                    "Mac Host only offers the live display switch for a verified active stream");
                Check(!Control<Button>("创建虚拟屏幕").IsEnabled && !Control<Button>("移除虚拟屏幕").IsEnabled &&
                      !Control<Button>("刷新虚拟屏幕").IsEnabled,
                    "Mac virtual displays require a running and verified Host preview and do not start automatically");
                Check(MainWindow.HostVirtualDisplayUnavailableMessage("desktop_locked").Contains("解锁") &&
                      MainWindow.HostVirtualDisplayUnavailableMessage("desktop_unavailable").Contains("登录") &&
                      MainWindow.HostVirtualDisplayUnavailableMessage("virtual_display_unsupported").Contains("无法创建"),
                    "Mac virtual display diagnostics distinguish a locked screen from unsupported preview");
                var virtualResolution = window.GetVisualDescendants().OfType<ComboBox>()
                    .Single(box => box.Items.Any(item => item?.ToString() == "2732 × 2048"));
                var virtualRefresh = window.GetVisualDescendants().OfType<ComboBox>()
                    .Single(box => box.Items.Any(item => item?.ToString() == "120 Hz"));
                Check(virtualResolution.ItemCount == 23 && virtualResolution.SelectedItem?.ToString() == "1920 × 1080" &&
                      virtualRefresh.Items.Select(item => item?.ToString()).SequenceEqual(["30 Hz", "60 Hz", "90 Hz", "120 Hz"]) &&
                      virtualRefresh.SelectedItem?.ToString() == "60 Hz" && !virtualResolution.IsEnabled && !virtualRefresh.IsEnabled,
                    "Mac virtual display presets include compatible Windows modes and retain the 1080p60 default");
                Check(window.GetVisualDescendants().OfType<ComboBox>().Any(combo =>
                        combo.SelectedItem?.ToString() == "主屏幕（自动）"),
                    "Mac capture screen defaults to the automatic main display");
                HostSection("连接");
                inviteDetails.IsExpanded = false;
            }
            else
            {
                Check(window.GetVisualDescendants().OfType<RadioButton>().Any(item => Equals(item.Content, "本机被控")),
                    "the unified Linux host route appears in the shared Linux UI");
                Check(window.GetVisualDescendants().OfType<Button>().Any(item => Equals(item.Content, "设置 ▾")),
                    "the dual settings split menu appears in the shared Linux home header");
            }
            foreach (var (route, heading) in new[] { ("我的设备", "我的设备"), ("串流设置", "画面、声音与输入"),
                         ("帮助与更新", "帮助与更新"), ("远程控制", "远程控制") })
            {
                Route(route);
                await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                var expected = OperatingSystem.IsMacOS() ? route == "远程控制" ? "设备" : RouteLabel(route) : heading;
                Check(window.GetVisualDescendants().OfType<TextBlock>().Any(text => text.Classes.Contains("page-title") && text.Text == expected),
                    "navigation displays " + expected);
            }
            Route("我的设备");
            Field<ComboBox>("managedHosts").SelectedIndex = 1;
            Check(Field<ComboBox>("hosts").SelectedIndex == 1 && !Field<Button>("disconnectInvite").IsEnabled,
                "management selection synchronizes and disables P2P disconnect for a direct host");
            Route("串流设置");
            if (OperatingSystem.IsMacOS())
            {
                Field<ComboBox>("bitrateMode").SelectedIndex = 2;
                Control<Button>("90").RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                var clipboard = Control<CheckBox>("串流时双向同步文字剪贴板");
                Check(clipboard.IsChecked == false, "Mac clipboard sharing defaults off for previously saved settings");
                clipboard.IsChecked = true;
                window.GetVisualDescendants().OfType<Expander>()
                    .Single(control => Equals(control.Header, "高级接收器设置")).IsExpanded = true;
                var rust = Field<CheckBox>("sharedRustReceiver");
                Check(rust.IsChecked == true, "Mac shared Rust receiver defaults on for previously saved settings without a preference");
                rust.IsChecked = false;
            }
            var codec = Field<ComboBox>("codec");
            codec.SelectedItem = codec.Items.Single(item => item?.ToString() == "HEVC");
            Field<CheckBox>("muteOnBlur").IsChecked = true;
            Field<Button>("saveSettings").RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
            await WaitAsync(() => Field<TextBlock>("status").Text?.Contains("已保存") == true, token);
            var saved = await repository.LoadAsync(token);
            Check(saved.Single(host => host.Id == second.Id).StreamSettings is { VideoCodec: "HEVC", MuteOnFocusLoss: true } &&
                  saved.Single(host => host.Id == first.Id).StreamSettings is { DisplayMode: "borderless", EnableHdr: true },
                "explicit save persists only the selected host");
            Route("我的设备");
            Field<ComboBox>("managedHosts").SelectedIndex = 0;
            Route("串流设置");
            Check(Field<ComboBox>("displayMode").SelectedItem?.ToString() == "无边框窗口" && Field<CheckBox>("hdr").IsChecked == true,
                "switching hosts restores their independent settings");
            if (OperatingSystem.IsMacOS())
                Check(Control<CheckBox>("串流时双向同步文字剪贴板").IsChecked == false &&
                      saved.Single(host => host.Id == second.Id).StreamSettings?.MacClipboardOptIn == true,
                    "Mac clipboard opt-in is stored only for the selected Host");
            if (OperatingSystem.IsMacOS())
                Check(Field<CheckBox>("sharedRustReceiver").IsChecked == true &&
                      saved.Single(host => host.Id == second.Id).StreamSettings?.MacSharedRustReceiver == false,
                    "Mac shared Rust receiver opt-out is stored only for the selected host");
            if (OperatingSystem.IsMacOS())
                Check(saved.Single(host => host.Id == second.Id).StreamSettings is
                    { FramesPerSecond: 90, AutoBitrate: true, AutoBitratePreference: "stable" },
                    "Mac frame-rate preset and bitrate mode are applied to the selected host");
            var displayPicker = Field<ComboBox>("hostDisplay");
            Check(!displayPicker.IsEnabled && displayPicker.SelectedItem?.ToString() == "上次保存的屏幕",
                "stored explicit screen remains selected until host inventory is available");
            var setDisplayChoices = typeof(MainWindow).GetMethod("SetDisplayChoices", BindingFlags.NonPublic | BindingFlags.Instance)!;
            typeof(MainWindow).GetField("displayInventory", BindingFlags.NonPublic | BindingFlags.Instance)!.SetValue(window,
                new PiuLink.Client.Core.Networking.HostDisplayInventory(false,
                    [new(0, "current-screen", "测试屏幕", true, false, 1920, 1080, false)], [], []));
            setDisplayChoices.Invoke(window, ["previous-screen"]);
            Check(displayPicker.IsEnabled && displayPicker.SelectedItem?.ToString() == "上次保存的屏幕已断开",
                "missing explicit screen remains visible instead of silently switching");
            displayPicker.SelectedIndex = 1;
            Field<Button>("saveSettings").RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
            await WaitAsync(() => Field<Button>("saveSettings").IsEffectivelyEnabled, token);
            Check((await repository.LoadAsync(token)).Single(host => host.Id == first.Id).DisplayId == "current-screen",
                "choosing a display saves its stable identifier");
            Route("我的设备");
            Field<Button>("remove").RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
            await WaitAsync(() => window.OwnedWindows.Count != 0, token);
            var dialog = window.OwnedWindows.Single();
            var cancel = dialog.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "取消"));
            Check(cancel.IsDefault && cancel.IsCancel, "removal confirmation defaults to Cancel");
            cancel.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
            await WaitAsync(() => Field<Button>("remove").IsEffectivelyEnabled, token);
            Check((await repository.LoadAsync(token)).Count == 2, "cancel keeps both saved computers");
            var add = Control<Button>("添加主机");
            Field<TextBox>("address").Text = "192.0.2.3:45691";
            Field<TextBox>("name").Text = "示例主机 C";
            add.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
            await WaitAsync(() => Field<TextBlock>("status").Text?.Contains("主机已保存") == true, token);
            Check((await repository.LoadAsync(token)).Any(host => host.Address == "192.0.2.3:45691"), "add button saves an explicit address");
            Field<Button>("remove").RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
            await WaitAsync(() => window.OwnedWindows.Count != 0, token);
            window.OwnedWindows.Single().GetVisualDescendants().OfType<Button>()
                .Single(button => Equals(button.Content, "移除记录"))
                .RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
            await WaitAsync(() => Field<TextBlock>("status").Text?.Contains("已移除") == true, token);
            Check((await repository.LoadAsync(token)).Count == 2, "confirm removes only the selected fixture");
            Field<ComboBox>("managedHosts").SelectedIndex = 0;

            window.Width = 640;
            Route("远程控制");
            await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
            var size = window.ClientSize;
            Check(size.Width >= 640 && (OperatingSystem.IsMacOS() ? Control<Button>("连接桌面") : Field<Button>("connect")).Bounds.Width >= 80, "compact workspace keeps the primary action usable");
            if (OperatingSystem.IsMacOS())
                Check(Field<TextBlock>("status").Text == "已选择应用，可以启动串流。",
                    "returning to the Mac landing replaces stale device-management status");
            var sections = new List<(string Route, string Image)> { ("远程控制", "desktop-workspace"),
                ("我的设备", "desktop-devices"), ("串流设置", "desktop-settings"), ("帮助与更新", "desktop-support") };
            if (OperatingSystem.IsMacOS()) sections.Add(("本机被控", "desktop-host"));
            foreach (var (section, imageName) in sections)
            {
                Route(section);
                await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                var grid = (Grid)window.Content!;
                if (OperatingSystem.IsMacOS() && section == "我的设备")
                    Check(ClientFooter().IsVisible, "Client device management retains its status footer");
                var viewport = grid.Children.OfType<ScrollViewer>().Single();
                if (section == "本机被控")
                {
                    var compact = window.GetVisualDescendants().OfType<Button>().Single(button => Avalonia.Automation.AutomationProperties.GetName(button) == "高级控制台与诊断");
                    if (compact.IsEffectivelyVisible)
                    {
                        compact.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
                        await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                    }
                    Check(!viewport.IsVisible && Control<Button>("返回连接").IsEffectivelyVisible,
                        "the native Host workspace receives the full viewport and exposes the client switch");
                    Check(Position(HostQr()).Y > Position(Control<Button>("连接密码与授权")).Y,
                        "the narrow Host stacks the invitation below the controls");
                }
                else
                    Check(viewport.Bounds.Right <= size.Width + 1 && viewport.Extent.Width <= viewport.Viewport.Width + 1,
                        section + " fits the compact content column");
                if (OperatingSystem.IsMacOS() && section == "远程控制")
                {
                    viewport.Offset = default;
                    await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                    var (computer, library) = ClientCards();
                    var local = LocalHostCard();
                    Check(Position(computer).Y < Position(local).Y && Position(computer).X == Position(local).X &&
                          (!library.IsEffectivelyVisible || Position(local).Y < Position(library).Y),
                        "the narrow Mac home keeps the main device above the local Host entry and optional app library");
                }
                SaveWorkspaceImage(imageName);
            }
            if (OperatingSystem.IsMacOS())
            {
                Route("远程控制");
                var selected = Field<ComboBox>("hosts");
                var applications = Field<ComboBox>("apps");
                var discovered = new DiscoveredHost("新发现的电脑", "192.0.2.77:48989");
                selected.SelectedIndex = 1;
                applications.ItemsSource = new[] { "Desktop", "Steam" };
                applications.SelectedItem = "Steam";
                Check(await window.SaveDiscoveredHostsAsync([discovered]) == 1 &&
                      (await repository.LoadAsync(token)).Any(item => item.Address == discovered.Address),
                    "the Mac discovery path appends new computers to storage");
                Check(selected.SelectedIndex == 1 && Field<ComboBox>("managedHosts").SelectedIndex == 1 &&
                      Equals(applications.SelectedItem, "Steam") && applications.Items.Count == 2,
                    "Mac LAN discovery preserves the selected computer and loaded apps");
                await CheckEmptyMacLandingAsync(directory, token);
                await CheckMacAppListAuthorizationAsync(directory, token);
                Check(MainWindow.ShouldHideMacWindow(true, WindowCloseReason.WindowClosing, false) &&
                      !MainWindow.ShouldHideMacWindow(false, WindowCloseReason.WindowClosing, false) &&
                      !MainWindow.ShouldHideMacWindow(true, WindowCloseReason.WindowClosing, true) &&
                      !MainWindow.ShouldHideMacWindow(true, WindowCloseReason.ApplicationShutdown, false) &&
                      !MainWindow.ShouldHideMacWindow(true, WindowCloseReason.OSShutdown, false),
                    "Mac hides only native window-close requests when a menu bar item can reopen it");
                var closeFromNative = typeof(Window).GetMethod("HandleClosing",
                    BindingFlags.Instance | BindingFlags.NonPublic | BindingFlags.Public)!;
                Check(Field<bool>("macMenuBarReady") &&
                      Equals(closeFromNative.Invoke(window, [WindowCloseReason.WindowClosing]), true) &&
                      !window.IsVisible && !Field<CancellationTokenSource>("lifetime").IsCancellationRequested,
                    "Mac window close leaves the menu bar and host lifetime active");
                window.RevealMacWindow();
                Check(window.IsVisible && selected.SelectedIndex == 1,
                    "reopening PiuLink preserves the selected device");
            }
        }
        finally { window.Close(); }
    }

    private sealed class UnidentifiedCaptureResponse : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            if (request.Method != HttpMethod.Post || request.RequestUri?.AbsolutePath != "/v1/displays/session")
                throw new InvalidOperationException("Expected a display session read.");
            string outputId = new('a', 64);
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK)
            {
                Content = new StringContent($$$"""
                    {"outputs":[{"key":"{{{outputId}}}","active":true,"virtual":false,"capture":false}],
                     "encodedVideo":{"width":1280,"height":720,"fps":60}}
                    """)
            });
        }
    }

    private static async Task CheckMacAppListAuthorizationAsync(string directory, CancellationToken token)
    {
        using var host = new TcpListener(IPAddress.Loopback, 0);
        host.Start();
        int port = ((IPEndPoint)host.LocalEndpoint).Port;
        var repository = new JsonHostRepository(Path.Combine(directory, "authorization-hosts.json"));
        var profile = new HostProfile(Guid.NewGuid(), "授权测试主机", $"127.0.0.1:{port}", DateTimeOffset.UtcNow,
            RecentApplications: ["Desktop"]);
        var other = new HostProfile(Guid.NewGuid(), "其他主机", "192.0.2.50", profile.CreatedAt.AddDays(-1),
            RecentApplications: ["Other Desktop"]);
        await repository.SaveAsync([profile, other], token);
        var advertise = Task.Run(async () =>
        {
            using var peer = await host.AcceptTcpClientAsync(token);
            await using var stream = peer.GetStream();
            using var reader = new StreamReader(stream, leaveOpen: true);
            string? request = await reader.ReadLineAsync(token);
            while (await reader.ReadLineAsync(token) is { Length: > 0 }) { }
            if (request?.StartsWith("GET /serverinfo ", StringComparison.Ordinal) != true)
                throw new IOException("Expected a read-only host advertisement probe.");
            string body = $"<root><uniqueid>{Guid.NewGuid():D}</uniqueid><PiuLinkDeviceAccess>1</PiuLinkDeviceAccess></root>";
            byte[] reply = Encoding.ASCII.GetBytes($"HTTP/1.1 200 OK\r\nContent-Length: {body.Length}\r\nConnection: close\r\n\r\n{body}");
            await stream.WriteAsync(reply, token);
        }, token);
        var window = (MainWindow)Activator.CreateInstance(typeof(MainWindow),
            BindingFlags.Instance | BindingFlags.NonPublic, null, [repository], null)!;
        try
        {
            window.Show();
            await WaitAsync(() => window.GetVisualDescendants().OfType<Button>().Any(button =>
                Equals(button.Content, "刷新应用") && button.IsEffectivelyEnabled), token);
            var refresh = window.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "刷新应用"));
            T Field<T>(string name) => (T)typeof(MainWindow)
                .GetField(name, BindingFlags.NonPublic | BindingFlags.Instance)!.GetValue(window)!;
            Check(Field<Button>("connect").IsEnabled && Equals(Field<ComboBox>("apps").SelectedItem, "Desktop"),
                "the protected host starts with its last-used app available");
            refresh.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
            await WaitAsync(() => window.OwnedWindows.Count == 1, token);
            var dialog = window.OwnedWindows.Single();
            Check(dialog.Title == "需要主机授权", "refreshing an unpaired protected host requests local confirmation first");
            dialog.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "取消"))
                .RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
            await WaitAsync(() => refresh.IsEffectivelyEnabled, token);
            await advertise;
            Check(!host.Pending(), "canceling the local prompt sends no additional request");
            Check(!Field<Button>("connect").IsEnabled && Field<ComboBox>("apps").SelectedItem is null,
                "a protected host awaiting authorization no longer offers a stale app or connection");
            Field<ComboBox>("hosts").SelectedIndex = 1;
            Check(Equals(Field<ComboBox>("apps").SelectedItem, "Other Desktop"),
                "another host keeps its remembered app");
            Field<ComboBox>("hosts").SelectedIndex = 0;
            Check(Field<ComboBox>("apps").SelectedItem is null && !Field<Button>("connect").IsEnabled,
                "switching back does not restore the rejected host's stale list");
            var stored = (await repository.LoadAsync(token)).Single(item => item.Id == profile.Id);
            Check(stored.RecentApplications?.SequenceEqual(["Desktop"]) == true,
                "authorization rejection preserves saved app history");
            Check(stored.AppAuthorizationRequired, "authorization rejection is saved for the next launch");
        }
        finally { window.Close(); }

        var reopened = (MainWindow)Activator.CreateInstance(typeof(MainWindow),
            BindingFlags.Instance | BindingFlags.NonPublic, null, [repository], null)!;
        try
        {
            reopened.Show();
            await WaitAsync(() => reopened.GetVisualDescendants().OfType<Button>().Any(button =>
                Equals(button.Content, "刷新应用") && button.IsEffectivelyEnabled), token);
            var connect = reopened.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "开始串流"));
            Check(!connect.IsEnabled, "relaunch keeps a host with rejected authorization from starting a cached app");
        }
        finally { reopened.Close(); }
    }

    private static async Task CheckEmptyMacLandingAsync(string directory, CancellationToken token)
    {
        var repository = new JsonHostRepository(Path.Combine(directory, "empty-hosts.json"));
        var window = (MainWindow)Activator.CreateInstance(typeof(MainWindow),
            BindingFlags.Instance | BindingFlags.NonPublic, null, [repository], null)!;
        try
        {
            window.Show();
            var add = window.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "添加电脑"));
            await WaitAsync(() => add.IsEffectivelyEnabled, token);
            Check(window.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "查找局域网设备")).IsEffectivelyVisible &&
                  !window.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "添加设备")).IsEffectivelyVisible,
                "the empty Mac landing shows discovery and a single add action");
            using (var image = new RenderTargetBitmap(PixelSize.FromSize(window.ClientSize, 1), new Vector(96, 96)))
            {
                image.Render(window);
                image.Save(Path.Combine(directory, "desktop-empty.png"));
            }
            add.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
            await WaitAsync(() => window.OwnedWindows.Count == 1, token);
            var dialog = window.OwnedWindows.Single();
            Check(dialog.Title == "新建连接" && dialog.GetVisualDescendants().OfType<TextBox>().Any(field =>
                        field.Watermark == "Host 邀请链接、IP 或 Tailscale 地址"),
                "empty Mac landing opens the new connection dialog");
            using (var image = new RenderTargetBitmap(PixelSize.FromSize(dialog.ClientSize, 1), new Vector(96, 96)))
            {
                image.Render(dialog);
                image.Save(Path.Combine(directory, "desktop-new-connection.png"));
            }
        }
        finally { window.Close(); }
    }

    private static async Task WaitAsync(Func<bool> ready, CancellationToken token)
    {
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(token);
        timeout.CancelAfter(TimeSpan.FromSeconds(6));
        while (!ready()) await Task.Delay(20, timeout.Token);
    }

    private static void Check(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
        Console.WriteLine("PASS " + message);
    }
}
