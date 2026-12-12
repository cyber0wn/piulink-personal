using System.Text.Json;
using Avalonia.Controls;
using Avalonia.Interactivity;
using Avalonia.Input.Platform;
using Avalonia.Platform.Storage;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private readonly bool useMatteWeb;
    private MacMatteWebHost? webMatte;
    private string webModal = "";
    private string webSettingsScope = "client";
    private string webSettingsTab = "stream";
    private string webHostTab = "security";
    private object? webMenu;
    private string webFormError = "";
    private string? webInputAddress;
    private int webInputRevision;
    private IReadOnlyList<DiscoveredHost> webDiscovered = [];
    private (HostProfile Host, HostConnectionHistory Entry)[] webHistory = [];
    private Button? macWebUpdateButton;
    private object? webPrompt;
    private TaskCompletionSource<(string? Password, bool Once)?>? webPromptResult;
    private bool webPromptOwnerAllowed;
    private Guid? webVerifiedAppHostId;
    private string? webAppsError;
    private object? webHostTrusted;
    private object? webHostSettings;
    private string webLogsText = "";
    private bool CanShowWebMattePrompt => webMatte is { IsVisible: true, IsOperational: true };

    private bool CanUseWebApps(HostProfile? host) =>
        webModal == "apps" && host is { AppAuthorizationRequired: false } && host.Id == webVerifiedAppHostId;

    private MacMatteWebHost CreateWebMatte()
    {
        var web = new MacMatteWebHost();
        web.CommandReceived += command => _ = HandleWebMatteAsync(command);
        web.StateChanged += () =>
        {
            if (!web.NeedsRetry) return;
            webPromptResult?.TrySetResult(null);
            OpenWebModal("");
        };
        status.PropertyChanged += (_, change) =>
        {
            if (change.Property == TextBlock.TextProperty) RefreshWebMatte();
        };
        liveStreamModeButton.PropertyChanged += (_, change) =>
        {
            if (change.Property == IsVisibleProperty || change.Property == IsEnabledProperty) RefreshWebMatte();
        };
        return web;
    }

    internal void CaptureMatteWorkspace(string destination) => webMatte?.Capture(destination);
    internal Task MatteWorkspaceReady => webMatte?.Ready ?? Task.FromException(new InvalidOperationException("Matte WebKit workspace unavailable."));
    internal void InvokeMatteWorkspaceAction(string action) => webMatte?.Invoke(action);

    private void RefreshWebMatte()
    {
        if (webMatte == null) return;
        var host = hosts.SelectedIndex >= 0 && hosts.SelectedIndex < saved.Count ? saved[hosts.SelectedIndex] : null;
        string? Text(ComboBox control) => OptionValue(control.SelectedItem);
        object Device(HostProfile h) => new
        {
            h.Id, Name = h.DisplayName, h.Remark, h.Address, h.PreferredRouteId, Recent = h.LastConnectedAt.HasValue,
            AuthorizationRequired = h.AppAuthorizationRequired, Invite = h.InviteLink != null,
            CanDisconnectP2p = MacHostInvites(h).Any(IsP2pInvite),
            MacAddress = h.MacAddress ?? ""
        };
        var currentStatus = status.Text ?? "";
        webMatte.Update(new
        {
            Selected = host == null ? null : Device(host),
            Devices = saved.Select(Device).ToArray(),
            Busy = busy,
            Connecting = macStartup != null,
            Status = currentStatus,
            Error = currentStatus.StartsWith("未完成：", StringComparison.Ordinal) ? currentStatus[4..] : "",
            Toast = !busy && webModal.Length == 0 &&
                (currentStatus.StartsWith("已保存", StringComparison.Ordinal) ||
                 currentStatus.StartsWith("已移除", StringComparison.Ordinal) ||
                 currentStatus.StartsWith("已发现", StringComparison.Ordinal) ||
                 currentStatus.StartsWith("已导出", StringComparison.Ordinal) ||
                 currentStatus.StartsWith("更新", StringComparison.Ordinal))
                ? currentStatus : "",
            Modal = webModal,
            Menu = webMenu,
            SettingsScope = webSettingsScope,
            SettingsTab = webSettingsTab,
            HostTab = webHostTab,
            FormError = webFormError,
            InputAddress = webInputAddress,
            InputRevision = webInputRevision,
            Discovered = webDiscovered.Select(d => new { d.Name, d.Address }).ToArray(),
            History = webHistory.Select(row => new
            {
                Name = row.Host.DisplayName,
                Available = row.Entry.RouteId is null || row.Host.ConnectionRoutes?.Any(route => route.Id == row.Entry.RouteId) == true,
                Detail = $"{row.Entry.ConnectedAt.LocalDateTime:g} · " +
                         (row.Host.ConnectionRoutes?.FirstOrDefault(route => route.Id == row.Entry.RouteId)?.Label ?? row.Entry.Address)
            }).ToArray(),
            Prompt = webPrompt,
            Routes = (host?.ConnectionRoutes ?? []).Select(route => new
            {
                route.Id, route.Label, Detail = DescribeRoute(route.Address),
                Active = route.Id == host?.PreferredRouteId, Invite = PiuLink.Rendezvous.HostInvite.Parse(route.Address) != null
            }).ToArray(),
            Displays = hostDisplay.Items.OfType<DisplayChoice>().Select(display => new
            {
                display.Id, display.Label, Selected = Equals(hostDisplay.SelectedItem, display)
            }).ToArray(),
            AppsVerified = CanUseWebApps(host),
            AppsError = webAppsError,
            Apps = (CanUseWebApps(host) ? apps.Items.OfType<string>() : []).Select(app => new
            {
                Name = app, Recent = host?.RecentApplications?.Contains(app, StringComparer.Ordinal) == true,
                Favorite = host?.FavoriteApplications?.Contains(app, StringComparer.Ordinal) == true
            }).ToArray(),
            Version = typeof(MainWindow).Assembly.GetName().Version?.ToString(3),
            AppStore = IsAppStoreBuild,
            Theme = NormalizeMacTheme(appearance.Theme),
            Transparent = !Classes.Contains("matte-solid"),
            ReducedMotion = appearance.ReducedMotion,
            IsMac = OperatingSystem.IsMacOS(),
            MachineName = System.Net.Dns.GetHostName(),
            DefaultPort = HostEndpoint.DefaultSunshineHttpPort,
            CustomPort = ConfiguredCustomPort(),
            DiagnosticsSummary = PiuLink.Diagnostics.DiagnosticUpload.CollectDeviceSummary(),
            LogsText = webLogsText,
            Updates = new
            {
                HasOffered = HasOfferedUpdate,
                OfferedVersion = OfferedUpdateVersion,
                PreviousInstaller = PreviousInstallerName,
            },
            LiveStream = GetLiveStreamSnapshot(),
            HostSummary = readWebHostSummary?.Invoke(),
            HostTrusted = webHostTrusted,
            HostSettings = webHostSettings,
            Stream = new
            {
                Resolution = Text(resolution), Fps = Text(fps), Bitrate = Text(bitrate), BitrateMode = Text(bitrateMode),
                HostGamepad = Text(hostGamepad), HostMicrophone = Text(hostMicrophone),
                Codec = Text(codec), DisplayMode = Text(displayMode), AudioMode = Text(audioMode),
                Hdr = hdr.IsChecked == true, Yuv444 = yuv444.IsChecked == true,
                DesktopMouse = desktopMouse.IsChecked == true, Vsync = vsync.IsChecked == true,
                FramePacing = framePacing.IsChecked == true, AudioOnHost = audioOnHost.IsChecked == true,
                MuteOnBlur = muteOnBlur.IsChecked == true, MultipleGamepads = multipleGamepads.IsChecked == true,
                MacClipboard = macClipboard.IsChecked == true, SharedRust = sharedRustReceiver.IsChecked == true,
                DisplayId = (hostDisplay.SelectedItem as DisplayChoice)?.Id ?? "",
                EnginePath = engine.Text ?? "",
            },
        });
    }

    private void OpenWebModal(string name, string tab = "stream", string scope = "client", string hostTab = "security")
    {
        webModal = name;
        webSettingsScope = scope;
        webSettingsTab = tab;
        webHostTab = hostTab;
        webMenu = null;
        webFormError = "";
        webInputAddress = null;
        RefreshWebMatte();
    }

    private async Task RefreshWebAppsAsync()
    {
        webVerifiedAppHostId = null;
        webAppsError = null;
        OpenWebModal("apps");
        await Run(RefreshApps, "host");
        if (!CanUseWebApps(SelectedHost())) webAppsError = status.Text;
    }

    private async Task RefreshWebHostTrustedAsync()
    {
        if (readMacHostTrustedSnapshot != null)
            webHostTrusted = await readMacHostTrustedSnapshot();
        RefreshWebMatte();
    }

    private async Task RefreshWebHostSettingsAsync()
    {
        if (readMacHostSettingsSnapshot != null)
            webHostSettings = await readMacHostSettingsSnapshot();
        RefreshWebMatte();
    }

    private async Task HandleWebMatteAsync(JsonElement command)
    {
        if (closed || command.ValueKind != JsonValueKind.Object) return;
        string? Text(string key) => command.TryGetProperty(key, out var value) && value.ValueKind == JsonValueKind.String
            ? value.GetString() : null;
        int Index(string key, int count) => int.TryParse(Text(key), out var id) && (uint)id < count ? id : -1;
        var action = Text("action");
        if (webPromptResult is { } prompt)
        {
            switch (action)
            {
                case "answer-confirm" when webModal == "confirm": prompt.TrySetResult((null, true)); return;
                case "answer-once" when webModal == "authorization" && webPromptOwnerAllowed: prompt.TrySetResult((null, true)); return;
                case "answer-password" when webModal == "authorization" && Text("password") is { Length: > 0 and <= 128 } password:
                    prompt.TrySetResult((password, false)); return;
                case "close" or "answer-cancel" or "cancel-startup": prompt.TrySetResult(null); return;
            }
            if (action is not ("quit" or "minimize" or "maximize")) return;
        }
        if (action == "cancel-startup")
        {
            macStartup?.Cancel();
            return;
        }

        if (action == "close")
        {
            if (webMenu != null) { webMenu = null; RefreshWebMatte(); }
            else OpenWebModal("");
            return;
        }
        if (busy && action is not ("about" or "minimize" or "maximize" or "quit" or
            "disconnect-stream" or "live-drawer" or "live-stream-mode" or "live-command" or
            "settings" or "host-settings" or "settings-scope" or "host-settings-action" or
            "host-disconnect-session" or "host-approval-allow" or "host-approval-trust" or "host-approval-ignore"))
            return;
        try
        {
            switch (action)
            {
                case "minimize": WindowState = WindowState.Minimized; return;
                case "maximize": WindowState = WindowState == WindowState.Maximized ? WindowState.Normal : WindowState.Maximized; return;
                case "quit": Close(); return;
                case "about": OpenWebModal("about"); return;
                case "new": OpenWebModal("new"); return;
                case "settings":
                    OpenWebModal("settings", Text("tab") ?? "stream", Text("scope") ?? "client", Text("hostTab") ?? "security");
                    if (webSettingsScope == "host") await RefreshWebHostSettingsAsync();
                    return;
                case "host-settings":
                    OpenWebModal("settings", "stream", "host", Text("tab") ?? "security");
                    await RefreshWebHostSettingsAsync();
                    return;
                case "settings-scope":
                    webSettingsScope = !IsAppStoreBuild && Text("scope") == "host" ? "host" : "client";
                    if (webSettingsScope == "host") await RefreshWebHostSettingsAsync();
                    else RefreshWebMatte();
                    return;
                case "host-settings-action":
                    if (IsAppStoreBuild) return;
                    if (runMacHostSettingsAction != null && Text("cmd") is { Length: > 0 } hostCmd)
                    {
                        bool? hostFlag = command.TryGetProperty("flag", out var hf) && hf.ValueKind is JsonValueKind.True or JsonValueKind.False
                            ? hf.GetBoolean()
                            : null;
                        await runMacHostSettingsAction(hostCmd, Text("value"), hostFlag);
                        await RefreshWebHostSettingsAsync();
                    }
                    return;
                case "open-updates":
                    if (!IsAppStoreBuild) OpenWebModal("settings", "updates");
                    return;
                case "host":
                case "host-console":
                    if (IsAppStoreBuild) return;
                    OpenWebModal("settings", "security", "host");
                    await RefreshWebHostSettingsAsync();
                    return;
                case "host-toggle":
                case "host-toggle-service":
                    if (IsAppStoreBuild) return;
                    if (toggleMacHostState != null)
                    {
                        bool running = readWebHostSummary?.Invoke() is { } summary &&
                            summary.GetType().GetProperty("Running")?.GetValue(summary) is true;
                        bool nextState = command.TryGetProperty("enabled", out var nextFlag) &&
                            nextFlag.ValueKind is JsonValueKind.True or JsonValueKind.False
                            ? nextFlag.GetBoolean()
                            : !running;
                        if (nextState != running) await toggleMacHostState(nextState);
                    }
                    return;
                case "host-invite-enable":
                    if (runMacHostInviteAction != null) await runMacHostInviteAction("enable");
                    return;
                case "host-invite-view":
                    OpenWebModal("host-invite");
                    return;
                case "host-invite-rotate":
                    if (runMacHostInviteAction != null) await runMacHostInviteAction("rotate");
                    return;
                case "host-invite-disable":
                    if (runMacHostInviteAction != null) await runMacHostInviteAction("disable");
                    if (webModal == "host-invite") OpenWebModal("");
                    return;
                case "host-invite-copy":
                    if (runMacHostInviteAction != null) await runMacHostInviteAction("copy");
                    return;
                case "save-custom-port":
                    bool enabled = command.TryGetProperty("enabled", out var enabledFlag) &&
                        enabledFlag.ValueKind == JsonValueKind.True;
                    if (!enabled)
                    {
                        webFormError = "";
                        SaveConfiguredCustomPort(null);
                        status.Text = $"已恢复默认发现端口 {HostEndpoint.DefaultSunshineHttpPort}。";
                    }
                    else if (int.TryParse(Text("port")?.Trim(), out var parsedPort) &&
                             parsedPort is >= LanHostDiscoveryService.MinCustomPort and <= LanHostDiscoveryService.MaxCustomPort)
                    {
                        webFormError = "";
                        SaveConfiguredCustomPort(parsedPort);
                        status.Text = $"已保存自定义默认端口 {parsedPort}。";
                    }
                    else
                    {
                        webFormError = $"请输入 {LanHostDiscoveryService.MinCustomPort} 至 {LanHostDiscoveryService.MaxCustomPort} 之间的有效端口。";
                    }
                    return;
                case "native-settings":
                    OpenWebModal("");
                    macClientRoutes["画面与输入"].IsChecked = true;
                    return;
                case "link":
                    int link = Index("index", CommunityLinks.Length);
                    if (link >= 0) await Launcher.LaunchUriAsync(new Uri(CommunityLinks[link].Url));
                    return;
                case "select":
                    SelectWebHost(Text("id"));
                    OpenWebModal("");
                    return;
                case "menu":
                    if (Text("id") is { } id) SelectWebHost(id);
                    if (hosts.SelectedIndex >= 0)
                    {
                        webMenu = new { X = Coordinate(command, "x"), Y = Coordinate(command, "y") };
                        RefreshWebMatte();
                    }
                    return;
                case "save-new":
                    await RunWebFormAsync(async () =>
                    {
                        await AddHost(Text("address"), Text("name"), false, lifetime.Token);
                        OpenWebModal("");
                    });
                    return;
                case "discover":
                    webDiscovered = [];
                    OpenWebModal("discovered");
                    await Run(async () =>
                    {
                        webDiscovered = await FindDiscoveredHostsAsync();
                        RefreshWebMatte();
                    });
                    return;
                case "save-found":
                    int found = Index("index", webDiscovered.Count);
                    if (found >= 0)
                    {
                        var discovered = webDiscovered[found];
                        await RunWebFormAsync(async () =>
                        {
                            await SaveDiscoveredHostsAsync([discovered]);
                            var savedHost = saved.FindIndex(host => string.Equals(host.Address, discovered.Address, StringComparison.OrdinalIgnoreCase));
                            if (savedHost >= 0) hosts.SelectedIndex = savedHost;
                            OpenWebModal("");
                        });
                    }
                    return;
                case "paste":
                    var clipboardText = await Clipboard!.TryGetTextAsync();
                    if (!string.IsNullOrWhiteSpace(clipboardText))
                    {
                        webInputAddress = clipboardText.Trim();
                        webInputRevision++;
                        RefreshWebMatte();
                    }
                    return;
                case "qr":
                    var files = await StorageProvider.OpenFilePickerAsync(new FilePickerOpenOptions
                    {
                        Title = "选择邀请二维码图片", AllowMultiple = false, FileTypeFilter = [FilePickerFileTypes.ImageAll],
                    });
                    if (files.FirstOrDefault()?.TryGetLocalPath() is { } file)
                    {
                        try { webInputAddress = await ReadMacInviteQrAsync(file, lifetime.Token); webInputRevision++; }
                        finally { foreach (var chosen in files) chosen.Dispose(); }
                        RefreshWebMatte();
                    }
                    return;
                case "history":
                    Guid? historyHostId = Guid.TryParse(Text("id"), out var parsedHistoryHostId) ? parsedHistoryHostId : null;
                    webHistory = saved
                        .Where(host => historyHostId is null || host.Id == historyHostId)
                        .SelectMany(host => HistoryFor(host).Select(entry => (Host: host, Entry: entry)))
                        .OrderByDescending(item => item.Entry.ConnectedAt).Take(30).ToArray();
                    OpenWebModal("history");
                    return;
                case "use-history":
                    int historyIndex = Index("index", webHistory.Length);
                    if (historyIndex >= 0)
                    {
                        var row = webHistory[historyIndex];
                        var chosen = saved.FirstOrDefault(item => item.Id == row.Host.Id);
                        if (chosen == null) return;
                        if (row.Entry.RouteId is { } route && chosen.ConnectionRoutes?.Any(item => item.Id == route) != true)
                        {
                            webFormError = "这条历史线路已删除。请选择其他线路。";
                            break;
                        }
                        SelectWebHost(chosen.Id.ToString());
                        OpenWebModal("");
                        var historicalHost = chosen with { PreferredRouteId = row.Entry.RouteId };
                        if (row.Entry.RouteId is null && chosen.InviteLink is null &&
                            TryParseHistoricalAddress(row.Entry.Address) is { } historicalAddress)
                            historicalHost = historicalHost with { Address = historicalAddress };
                        await Run(() => StartMacConnectionAsync("Desktop", historicalHost), "stream");
                    }
                    return;
                case "appearance":
                    if (Text("key") == "theme")
                    {
                        var nextTheme = NormalizeMacTheme(Text("value"));
                        var updated = appearance with { Theme = nextTheme };
                        if (updated != appearance) SaveMacAppearance(updated);
                    }
                    else if (command.TryGetProperty("value", out var flag) && flag.ValueKind is JsonValueKind.True or JsonValueKind.False)
                    {
                        var updated = Text("key") switch
                        {
                            "transparent" => appearance with { Transparent = flag.GetBoolean() },
                            "reducedMotion" => appearance with { ReducedMotion = flag.GetBoolean() },
                            _ => appearance,
                        };
                        if (updated != appearance) SaveMacAppearance(updated);
                    }
                    return;
                case "save-settings":
                    if (hosts.SelectedIndex >= 0 && command.TryGetProperty("draft", out var draft) && draft.ValueKind == JsonValueKind.Object)
                    {
                        await Run(async () =>
                        {
                            ApplyWebStreamSettings(draft);
                            await SaveStreamSettings();
                        });
                    }
                    return;
                case "logs":
                    await Run(ShowLogs);
                    return;
                case "refresh-logs":
                    webLogsText = LocalLog.ReadAll();
                    if (string.IsNullOrWhiteSpace(webLogsText)) webLogsText = "暂无客户端日志。";
                    RefreshWebMatte();
                    return;
                case "copy-logs":
                    var logText = string.IsNullOrWhiteSpace(webLogsText) ? LocalLog.ReadAll() : webLogsText;
                    if (Clipboard != null) await Clipboard.SetTextAsync(logText);
                    status.Text = "已复制日志。";
                    return;
                case "open-log-dir":
                    Directory.CreateDirectory(LocalLog.DirectoryPath);
                    await Launcher.LaunchUriAsync(new Uri("file://" + LocalLog.DirectoryPath));
                    return;
                case "clear-logs":
                    LocalLog.Clear();
                    webLogsText = "日志已清空。";
                    status.Text = "日志已清空。";
                    RefreshWebMatte();
                    return;
                case "diagnostics":
                    await ShowDiagnosticUpload(this);
                    return;
                case "export-skill":
                    await ExportDiagnoseSkillAsync();
                    return;
                case "updates":
                    if (!IsAppStoreBuild) macWebUpdateButton?.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
                    return;
                case "choose-update-base":
                    if (!IsAppStoreBuild) await ChooseUpdateBaseAsync();
                    return;
                case "key-mappings":
                    await OpenKeyMappingsAsync();
                    return;
                case "pick-engine":
                    await PickEnginePathAsync();
                    return;
                case "reset-engine":
                    engine.Text = DesktopPlatform.FindEngine();
                    status.Text = "已恢复默认接收器路径。";
                    return;
                case "refresh-displays":
                    if (hosts.SelectedIndex >= 0) await Run(RefreshDisplays, "host");
                    return;
                case "live-stream-mode":
                    await OpenActiveStreamModeAsync();
                    return;
                case "live-drawer":
                    OpenWebModal("live-stream");
                    _ = InvokeLiveStreamCommandAsync("refresh");
                    return;
                case "live-command":
                    if (Text("cmd") is { Length: > 0 } liveCmd)
                    {
                        int? IntOpt(string k) => command.TryGetProperty(k, out var p) && p.TryGetInt32(out var v) ? v : null;
                        await InvokeLiveStreamCommandAsync(liveCmd, Text("value"), IntOpt("width"), IntOpt("height"), IntOpt("fps"));
                    }
                    return;
                case "disconnect-stream":
                    DisconnectActiveClientStream();
                    return;
                case "host-disconnect-session":
                    if (disconnectMacHostSession != null) await disconnectMacHostSession();
                    return;
                case "host-approval-allow" or "host-approval-trust" or "host-approval-ignore":
                    if (handleMacHostApproval != null && Guid.TryParseExact(Text("id"), "D", out var approvalId))
                        await handleMacHostApproval(approvalId, action["host-approval-".Length..]);
                    return;
                case "host-access":
                    OpenWebModal("settings", "stream", "host", "security");
                    await RefreshWebHostSettingsAsync();
                    return;
                case "host-trusted-devices":
                    OpenWebModal("host-trusted");
                    await RefreshWebHostTrustedAsync();
                    return;
                case "host-trusted-refresh":
                    await RefreshWebHostTrustedAsync();
                    return;
                case "host-trusted-revoke":
                    if (revokeMacHostTrustedDevice != null && Text("id") is { Length: > 0 } trustedFp)
                    {
                        await revokeMacHostTrustedDevice(trustedFp);
                        await RefreshWebHostTrustedAsync();
                    }
                    return;
                case "host-paired-toggle":
                    if (toggleMacHostPairedDevice != null && Text("id") is { Length: > 0 } pairedId)
                    {
                        bool nextEnabled = command.TryGetProperty("enabled", out var en) && en.ValueKind == JsonValueKind.True;
                        await toggleMacHostPairedDevice(pairedId, nextEnabled);
                        await RefreshWebHostTrustedAsync();
                    }
                    return;
                case "host-paired-revoke":
                    if (revokeMacHostPairedDevice != null && Text("id") is { Length: > 0 } removePairedId)
                    {
                        await revokeMacHostPairedDevice(removePairedId);
                        await RefreshWebHostTrustedAsync();
                    }
                    return;
                case "host-paired-revoke-all":
                    if (revokeAllMacHostPairedDevices != null)
                    {
                        await revokeAllMacHostPairedDevices();
                        await RefreshWebHostTrustedAsync();
                    }
                    return;
                case "host-send-files":
                    if (openMacHostFiles != null) { OpenWebModal(""); openMacHostFiles(); }
                    return;
                case "host-displays":
                    OpenWebModal("settings", "display", "host");
                    await RefreshWebHostSettingsAsync();
                    return;
            }

            if (hosts.SelectedIndex < 0) return;
            switch (action)
            {
                case "connect":
                    OpenWebModal("");
                    await Run(() => StartMacConnectionAsync("Desktop"), "stream");
                    break;
                case "apps":
                case "refresh-apps":
                    await RefreshWebAppsAsync();
                    break;
                case "open-app":
                    if (CanUseWebApps(SelectedHost()) && Text("app") is { } launchApp && apps.Items.Contains(launchApp))
                    {
                        OpenWebModal("");
                        await Run(() => StartMacConnectionAsync(launchApp), "stream");
                    }
                    break;
                case "toggle-favorite":
                    if (CanUseWebApps(SelectedHost()) && Text("app") is { } favorite && apps.Items.Contains(favorite))
                        await Run(() => ToggleMacAppFavoriteAsync(SelectedHost().Id, favorite));
                    break;
                case "remark": OpenWebModal("remark"); break;
                case "save-remark":
                    await RunWebFormAsync(async () =>
                    {
                        await SaveMacRemarkAsync(SelectedHost(), Text("name"));
                        OpenWebModal("");
                    });
                    break;
                case "edit-address": OpenWebModal("edit-address"); break;
                case "save-address":
                    await RunWebFormAsync(async () =>
                    {
                        await SaveDefaultMacAddressAsync(SelectedHost(), Text("address"));
                        OpenWebModal("routes");
                    });
                    break;
                case "displays":
                    OpenWebModal("displays");
                    await Run(RefreshDisplays, "host");
                    break;
                case "select-display":
                    if (hostDisplay.Items.OfType<DisplayChoice>().FirstOrDefault(item => (item.Id ?? "") == Text("id")) is { } choice)
                    {
                        hostDisplay.SelectedItem = choice;
                        await Run(SaveStreamSettings);
                    }
                    break;
                case "routes" or "back-routes": OpenWebModal("routes"); break;
                case "rename-route": OpenWebModal("renaming"); break;
                case "route-add":
                    await RunWebFormAsync(async () =>
                    {
                        var host = SelectedHost();
                        var routes = (host.ConnectionRoutes ?? []).ToList();
                        bool preferP2p = command.TryGetProperty("tunnel", out var tunnel) && tunnel.ValueKind == JsonValueKind.True;
                        var route = CreateAdditionalMacRoute(host, routes, Text("address"), Text("name"), preferP2p);
                        routes.Add(route);
                        await SaveRouteProfileAsync(host with { ConnectionRoutes = routes.ToArray() });
                    });
                    break;
                case "route-select":
                    await RunWebFormAsync(async () =>
                    {
                        var host = SelectedHost();
                        Guid? routeId = Guid.TryParse(Text("id"), out var parsed) ? parsed : null;
                        if (routeId is null || host.ConnectionRoutes?.Any(route => route.Id == routeId) == true)
                            await SaveRouteProfileAsync(host with { PreferredRouteId = routeId });
                    });
                    break;
                case "route-rename":
                    await RunWebFormAsync(async () =>
                    {
                        var host = SelectedHost();
                        if (!Guid.TryParse(Text("id"), out var routeId) ||
                            !((host.ConnectionRoutes ?? []).Any(route => route.Id == routeId))) return;
                        if (Text("name")?.Trim() is not { Length: > 0 and <= 80 } name)
                            throw new ArgumentException("请输入 80 字以内的线路名称。");
                        await SaveRouteProfileAsync(host with { ConnectionRoutes = host.ConnectionRoutes!
                            .Select(route => route.Id == routeId ? route with { Label = name } : route).ToArray() });
                        OpenWebModal("routes");
                    });
                    break;
                case "delete-route":
                    await RunWebFormAsync(async () =>
                    {
                        var host = SelectedHost();
                        if (!Guid.TryParse(Text("id"), out var routeId) ||
                            ((host.ConnectionRoutes ?? []).FirstOrDefault(route => route.Id == routeId)) is not { } removed) return;
                        await SaveRouteProfileAsync(host with
                        {
                            ConnectionRoutes = host.ConnectionRoutes!.Where(route => route.Id != routeId).ToArray(),
                            PreferredRouteId = host.PreferredRouteId == routeId ? null : host.PreferredRouteId,
                        });
                        if (IsP2pInvite(removed.Address) && !saved.SelectMany(MacHostInvites).Contains(removed.Address, StringComparer.Ordinal))
                            await HostEndpoint.DisconnectInviteAsync(removed.Address);
                    });
                    break;
                case "wake": OpenWebModal(""); await Run(WakeSelectedHostAsync); break;
                case "save-wake-mac":
                    await RunWebFormAsync(async () => { await SaveWakeMacAsync(SelectedHost(), Text("mac")); });
                    break;
                case "read-wake-mac":
                    await RunWebFormAsync(async () => { await ReadWebWakeMacAsync(SelectedHost()); });
                    break;
                case "ssh": OpenWebModal(""); await Run(OpenMacSshAsync); break;
                case "transfer": OpenWebModal(""); await Run(() => OpenClientFileSender()); break;
                case "transfer-folder": OpenWebModal(""); await Run(() => OpenClientFileSender(directory: true)); break;
                case "disconnect-p2p": OpenWebModal(""); await Run(() => DisconnectMacHostTunnelsAsync(SelectedHost())); break;
                case "remove": OpenWebModal(""); await Run(RemoveHost); break;
            }
        }
        catch (OperationCanceledException) when (closed) { }
        catch (Exception error) when (error is IOException or ArgumentException or FormatException or InvalidOperationException or UnauthorizedAccessException)
        {
            webFormError = error.Message;
            status.Text = "未完成：" + error.Message;
        }
        finally { RefreshWebMatte(); }
    }

    private async Task<bool> AskWebConfirmationAsync(string title, string message, string confirm)
    {
        var answer = await AskWebPromptAsync("confirm", new { Title = title, Message = message, Confirm = confirm }, false);
        return answer != null;
    }

    private Task<(string? Password, bool Once)?> AskWebAuthorizationAsync(string fingerprint, string result, bool canRequestOwner)
    {
        string message = result switch
        {
            "PasswordRejected" => "连接密码不正确，请重试。",
            "ApprovalTimedOut" => "等待主机确认已超时。",
            "ApprovalInterrupted" => "未收到主机的授权回复。",
            _ => canRequestOwner ? "输入连接密码，或请求电脑主人在 Host 上确认本次连接。" : "请输入 Host 的连接密码。",
        };
        return AskWebPromptAsync("authorization",
            new { Host = SelectedHost().DisplayName, Fingerprint = fingerprint, Message = message, CanRequestOwner = canRequestOwner },
            canRequestOwner);
    }

    private async Task<(string? Password, bool Once)?> AskWebPromptAsync(string modal, object prompt, bool canRequestOwner)
    {
        string previous = webModal;
        webPrompt = prompt;
        webPromptOwnerAllowed = canRequestOwner;
        var result = new TaskCompletionSource<(string? Password, bool Once)?>(TaskCreationOptions.RunContinuationsAsynchronously);
        webPromptResult = result;
        OpenWebModal(modal);
        try { return await result.Task.WaitAsync(macStartup?.Token ?? lifetime.Token); }
        finally
        {
            webPromptResult = null;
            webPrompt = null;
            webPromptOwnerAllowed = false;
            OpenWebModal(webMatte?.NeedsRetry == true ? "" : previous);
        }
    }

    private async Task RunWebFormAsync(Func<Task> operate)
    {
        if (busy) return;
        busy = true;
        webFormError = "";
        UpdateControls();
        try { await operate(); }
        catch (OperationCanceledException) when (closed) { }
        catch (Exception error) when (error is IOException or ArgumentException or FormatException or InvalidOperationException or HttpRequestException or UnauthorizedAccessException)
        {
            webFormError = error.Message;
        }
        finally
        {
            busy = false;
            if (!closed) UpdateControls();
        }
    }

    private void SelectWebHost(string? id)
    {
        if (Guid.TryParse(id, out var parsed) && saved.FindIndex(host => host.Id == parsed) is var index && index >= 0)
            hosts.SelectedIndex = index;
    }

    private static double Coordinate(JsonElement data, string key) =>
        data.TryGetProperty(key, out var value) && value.TryGetDouble(out var coordinate) ? coordinate : 0;

    private void ApplyWebStreamSettings(JsonElement draft)
    {
        var profile = ReadStreamSettings(SelectedHost());
        string Value(string key, string current) => draft.TryGetProperty(key, out var value) &&
            value.ValueKind == JsonValueKind.String && value.GetString() is { } text && text.Length <= 64 ? text : current;
        int Integer(string key, int current) =>
            int.TryParse(Value(key, current.ToString()), out var number) ? number : current;
        bool Flag(string key, bool current) => draft.TryGetProperty(key, out var value) &&
            value.ValueKind is JsonValueKind.True or JsonValueKind.False ? value.GetBoolean() : current;
        var mode = Value("bitrateMode", profile.AutoBitrate ? profile.AutoBitratePreference : "fixed");
        var next = profile with
        {
            Resolution = Value("resolution", profile.Resolution),
            FramesPerSecond = Integer("fps", profile.FramesPerSecond),
            BitrateKbps = Integer("bitrate", profile.BitrateKbps),
            DisplayMode = Value("displayMode", profile.DisplayMode),
            VideoCodec = Value("codec", profile.VideoCodec),
            HostGamepad = Value("hostGamepad", profile.HostGamepad),
            HostMicrophone = Value("hostMicrophone", profile.HostMicrophone),
            AudioConfiguration = Value("audioMode", profile.AudioConfiguration),
            EnableHdr = Flag("hdr", profile.EnableHdr), EnableYuv444 = Flag("yuv444", profile.EnableYuv444),
            DesktopMouseMode = Flag("desktopMouse", profile.DesktopMouseMode), EnableVsync = Flag("vsync", profile.EnableVsync),
            FramePacing = Flag("framePacing", profile.FramePacing),
            PlayAudioOnHost = Flag("audioOnHost", profile.PlayAudioOnHost),
            MuteOnFocusLoss = Flag("muteOnBlur", profile.MuteOnFocusLoss),
            MultiController = Flag("multipleGamepads", profile.MultiController),
            MacClipboardOptIn = OperatingSystem.IsMacOS() ? Flag("macClipboard", profile.MacClipboardOptIn) : profile.MacClipboardOptIn,
            MacSharedRustReceiver = Flag("sharedRust", profile.MacSharedRustReceiver != false),
            AutoBitrate = mode != "fixed", AutoBitratePreference = mode == "fixed" ? profile.AutoBitratePreference : mode,
        };
        if (draft.TryGetProperty("displayId", out var displayIdProp) && displayIdProp.ValueKind == JsonValueKind.String)
            SelectHostDisplay(displayIdProp.GetString());
        if (draft.TryGetProperty("enginePath", out var engineProp) && engineProp.ValueKind == JsonValueKind.String &&
            engineProp.GetString() is { Length: <= 1024 } engineText)
            engine.Text = engineText.Trim();
        next.Validate();
        ApplyStreamSettings(next);
    }
}
