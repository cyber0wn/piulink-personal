using System.Net;
using System.Net.Sockets;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using Avalonia.Controls;
using Avalonia.Styling;
using Avalonia.VisualTree;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Storage;
using PiuLink.Mac;

internal sealed class MacWebMatteFlowTests(MacMatteWebHost web, CancellationToken token)
{
    private const string ActiveSheet = "#p-overlay:not([hidden]) ";
    private const string ActiveMenu = "#p-context:not([hidden]) ";
    private const string StaleApp = "Private Cached Test App";

    internal static async Task CheckAsync(string directory, CancellationToken token)
    {
        if (!OperatingSystem.IsMacOS()) throw new PlatformNotSupportedException("WebKit flow tests need macOS.");
        string receiver = Path.Combine(directory, "pair-fixture");
        File.WriteAllText(receiver, "#!/bin/sh\nexec /bin/sleep 60\n");
        File.SetUnixFileMode(receiver, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        using var server = new TcpListener(IPAddress.Loopback, 0);
        server.Start();
        int port = ((IPEndPoint)server.LocalEndpoint).Port;
        var repository = new JsonHostRepository(Path.Combine(directory, "flow-hosts.json"));
        var profile = new HostProfile(Guid.NewGuid(), "授权测试电脑", $"127.0.0.1:{port}", DateTimeOffset.UtcNow,
            RecentApplications: [StaleApp]);
        await repository.SaveAsync([profile], token);
        var advertise = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        Task reply = ReplyToAdvertisementAsync(server, advertise.Task, token);

        var window = new MainWindow(repository, useMatteWeb: true);
        ((TextBox)typeof(MainWindow).GetField("engine", BindingFlags.Instance | BindingFlags.NonPublic)!.GetValue(window)!).Text = receiver;
        window.Show();
        try
        {
            await window.MatteWorkspaceReady.WaitAsync(token);
            var page = new MacWebMatteFlowTests(window.GetVisualDescendants().OfType<MacMatteWebHost>().Single(), token);
            await page.CheckAppAccessAsync(advertise);
            await reply;
            var protectedHost = (await repository.LoadAsync(token)).Single();
            Assert(protectedHost.AppAuthorizationRequired && protectedHost.RecentApplications?.SequenceEqual([StaleApp]) == true &&
                   !server.Pending(), "declining authorization retains app history privately and makes no additional host request");

            var added = await page.CheckDeviceAsync(repository);
            await page.CheckSettingsAsync(repository, added.Id);
            await page.CheckRoutesAsync(repository, added.Id);
            await page.CheckParityControlsAsync(window, repository, added.Id);
            await page.CheckLiveStreamModalAsync(window);
            await page.CheckHostServiceCardAsync();
            await page.CheckUnifiedHostSettingsModalAsync(window);

            await page.Click("#p-connect-main");
            await page.WaitFor($"!!document.querySelector({Js(ActiveSheet + "[data-action=answer-confirm]")})", "connection confirmation");
            await page.Action("answer-cancel", ActiveSheet);
            await page.WaitFor("document.querySelector('#p-overlay').hidden && !state.connecting && !state.busy", "cancel desktop connection");
            Assert(!server.Pending(), "desktop confirmation cancellation exits startup without reaching the host");
            await page.CheckRendererRecoveryAsync(window);
        }
        finally { window.Close(); }
        await CheckHistoryAsync(directory, token);
    }

    private async Task CheckRendererRecoveryAsync(MainWindow window)
    {
        var nativeViewport = window.GetVisualDescendants().OfType<ScrollViewer>().Single(item => item.Name == "MacClientNativeViewport");
        var retry = window.GetVisualDescendants().OfType<Button>().Single(button => Equals(button.Content, "重试玻璃界面"));

        await Action("settings");
        await WaitFor("state.modal === 'settings'", "open settings before the renderer interruption");
        var recovered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        bool sawInterruption = false;
        void Observe()
        {
            if (!web.IsOperational) sawInterruption = true;
            else if (sawInterruption) recovered.TrySetResult();
        }
        web.StateChanged += Observe;
        try
        {
            var view = NativeView();
            var bridge = GetObject(view, Selector("bridge"));
            NotifyTermination(bridge, Selector("webViewWebContentProcessDidTerminate:"), view);
            await recovered.Task.WaitAsync(TimeSpan.FromSeconds(10), token);
        }
        finally { web.StateChanged -= Observe; }
        await WaitFor("state.modal === 'settings' && !!document.querySelector('#p-modal select[data-setting=fps]')",
            "restore the current page after the WebKit delegate reports termination");
        Assert(!nativeViewport.IsEffectivelyVisible, "one WebKit termination reloads the Glass workspace and restores the open sheet");

        await Action("close", ActiveSheet);
        await Click("#p-connect-main");
        await WaitFor("state.modal === 'confirm'", "wait for a pending WebKit confirmation");
        var failedView = NativeView();
        var failedBridge = GetObject(failedView, Selector("bridge"));
        var navigation = GetObject(failedBridge, Selector("navigation"));
        Assert(navigation != IntPtr.Zero, "failure fixture targets the actual tracked WebKit navigation");
        NotifyNavigationFailure(failedBridge, Selector("webView:didFailNavigation:withError:"), failedView, navigation, IntPtr.Zero);
        using var fallbackDeadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        fallbackDeadline.CancelAfter(TimeSpan.FromSeconds(6));
        while (!web.NeedsRetry || !nativeViewport.IsEffectivelyVisible || !retry.IsEffectivelyVisible)
            await Task.Delay(30, fallbackDeadline.Token);
        Assert(!web.IsEffectivelyVisible, "a second renderer failure reveals the native workspace and manual retry");

        retry.RaiseEvent(new Avalonia.Interactivity.RoutedEventArgs(Button.ClickEvent));
        using var retryDeadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        retryDeadline.CancelAfter(TimeSpan.FromSeconds(10));
        while (!web.IsOperational) await Task.Delay(30, retryDeadline.Token);
        await WaitFor("state.modal === '' && !state.busy && !state.connecting && !!document.querySelector('#p-connect-main')",
            "manual retry reopens Glass home without a stale connection confirmation");
        Assert(!nativeViewport.IsEffectivelyVisible, "manual Glass retry restores controls and releases the interrupted prompt");

        recovered = new(TaskCreationOptions.RunContinuationsAsynchronously);
        sawInterruption = false;
        web.StateChanged += Observe;
        try
        {
            var view = NativeView();
            var bridge = GetObject(view, Selector("bridge"));
            var provisional = Selector("webView:didFailProvisionalNavigation:withError:");
            NotifyNavigationFailure(bridge, provisional, view, IntPtr.Zero, IntPtr.Zero);
            await WaitFor("!!document.querySelector('#p-connect-main')", "ignore failure callbacks for unrelated navigation");
            Assert(!sawInterruption, "an unrelated provisional navigation callback cannot interrupt the workspace");
            NotifyNavigationFailure(bridge, provisional, view, GetObject(bridge, Selector("navigation")), IntPtr.Zero);
            await recovered.Task.WaitAsync(TimeSpan.FromSeconds(10), token);
        }
        finally { web.StateChanged -= Observe; }
        await WaitFor("!!document.querySelector('#p-connect-main')", "reload after tracked provisional navigation failure");
        Assert(!nativeViewport.IsEffectivelyVisible, "manual retry replenishes automatic recovery for the new document");
    }

    private async Task CheckAppAccessAsync(TaskCompletionSource advertise)
    {
        await Action("menu");
        await Action("apps", ActiveMenu);
        await WaitFor("state.modal === 'apps' && state.busy", "open app list and wait for host verification");
        Assert(await Holds($"state.apps.length === 0 && !document.body.innerText.includes({Js(StaleApp)})"),
            "WebKit hides cached app names while checking authorization");
        advertise.TrySetResult();
        await WaitFor("state.modal === 'confirm' && state.prompt.title === '需要主机授权'", "prompt for protected host authorization");
        await Action("answer-cancel", ActiveSheet);
        await WaitFor($"state.modal === 'apps' && state.selected.authorizationRequired && !state.busy && !!document.querySelector({Js(ActiveSheet + "[data-action=connect]")})",
            "declining authorization returns to a recoverable app list");
        Assert(await Holds($"state.apps.length === 0 && !document.body.innerText.includes({Js(StaleApp)}) && !document.querySelector({Js(ActiveSheet + "[data-action=open-app]")})"),
            "WebKit shows re-authorize and refresh without exposing stale apps");
        await Action("connect", ActiveSheet);
        await WaitFor("state.modal === 'confirm'", "recovery connect opens connection confirmation");
        await Action("answer-cancel", ActiveSheet);
        await WaitFor("document.querySelector('#p-overlay').hidden && !state.busy", "cancel recovery connection before host contact");
        Assert(true, "WebKit supports re-authorization recovery and cancellation from app-list recovery");
    }

    private async Task<HostProfile> CheckDeviceAsync(JsonHostRepository repository)
    {
        await Action("new");
        await Fill("#p-new-name", "示例工作站");
        await Fill("#p-new-addr", "192.0.2.20:48989");
        await Submit("#p-new-form");
        await WaitFor("document.querySelector('#p-overlay').hidden && state.selected?.name === '示例工作站'", "save and select a new device");
        var added = (await repository.LoadAsync(token)).Single(host => host.Name == "示例工作站");
        Assert(added.Address == "192.0.2.20:48989", "new connection persists the selected device");
        await Action("new");
        await Fill("#p-new-addr", added.Address);
        await Submit("#p-new-form");
        await WaitFor("document.querySelector('#p-modal [role=alert]')?.textContent.includes('已经添加')", "reject a duplicate connection");
        await Action("close", ActiveSheet);
        await Action("select");
        await WaitFor("state.selected?.name === '授权测试电脑'", "select other device on home");
        await Action("select");
        await WaitFor("state.selected?.name === '示例工作站'", "switch back to new device");
        await Action("menu");
        await Action("remark", ActiveMenu);
        await Fill("#p-remark-value", "工作站备注");
        await Submit("#p-remark-form");
        await WaitFor("state.selected?.name === '工作站备注' && document.querySelector('#p-overlay').hidden", "save a device remark");
        await Action("menu");
        await Action("remove", ActiveMenu);
        await Action("answer-cancel", ActiveSheet);
        await WaitFor("document.querySelector('#p-overlay').hidden && !state.busy", "cancel device removal");
        var stored = (await repository.LoadAsync(token)).Single(host => host.Id == added.Id);
        Assert(stored.Remark == "工作站备注", "device switching, remark persistence and removal cancellation work through WebKit");
        return stored;
    }

    private async Task CheckSettingsAsync(JsonHostRepository repository, Guid id)
    {
        Evaluate("document.querySelector('[data-act=settings]').focus()");
        await Action("settings");
        await WaitFor("document.querySelector('#p-home').inert && document.querySelector('#p-modal').contains(document.activeElement)", "focus moves into settings");
        Evaluate("[...document.querySelectorAll('#p-modal button:not(:disabled)')].at(-1).focus()");
        Key("Tab");
        await WaitFor("document.activeElement.getAttribute('aria-label') === '关闭面板'", "Tab wraps within the modal");
        await Fill("select[data-setting=fps]", "90", "change");
        await Action("save-settings", ActiveSheet);
        await WaitFor("!state.busy && state.stream.fps === '90'", "apply the stream frame rate");
        var saved = (await repository.LoadAsync(token)).Single(host => host.Id == id);
        Assert(saved.StreamSettings?.FramesPerSecond == 90, "WebKit saves stream settings for the selected device");
        await Click("[data-action=settings-tab][data-tab=appearance]");
        await Click("input[data-setting=transparent]");
        await WaitFor("document.querySelector('#piulink-demo').classList.contains('p-solid')", "toggle glass appearance");
        await Action("close", ActiveSheet);
        await WaitFor("!document.querySelector('#p-home').inert && document.activeElement.dataset.act === 'settings'", "restore focus to the opener");
        Assert(true, "WebKit confines keyboard focus to a dialog and restores focus on exit");
    }

    private async Task CheckRoutesAsync(JsonHostRepository repository, Guid id)
    {
        await Action("menu");
        await Action("routes", ActiveMenu);
        await Action("edit-address", ActiveSheet);
        await Fill("#p-default-address", "192.0.2.23:47989");
        await Submit("#p-address-form");
        await WaitFor("state.modal === 'routes' && state.selected.address === '192.0.2.23:47989'", "edit the saved default address");
        Assert((await repository.LoadAsync(token)).Single(host => host.Id == id).Address == "192.0.2.23:47989",
            "WebKit updates the default address on disk");
        await Fill("#p-route-addr", "192.0.2.21:48989");
        await Fill("#p-route-label", "备用线路");
        await Click("#p-route-tunnel");
        await Submit("#p-route-form");
        await WaitFor("document.querySelector('#p-modal [role=alert]')?.textContent.includes('P2P') && document.querySelector('#p-route-tunnel').checked",
            "a failed route save preserves P2P and shows validation");
        await Click("#p-route-tunnel");
        await Submit("#p-route-form");
        await Action("rename-route", ActiveSheet);
        await Fill("#p-route-rename-value", "");
        await Submit("#p-route-rename");
        await WaitFor("document.querySelector('#p-modal [role=alert]')?.textContent.includes('线路名称')", "a failed rename shows validation");
        await Fill("#p-route-rename-value", "改名线路");
        await Submit("#p-route-rename");
        await WaitFor("state.modal === 'routes' && state.routes[0]?.label === '改名线路'", "rename a saved route");
        await Action("route-select", ActiveSheet);
        await WaitFor("state.routes[0]?.active && !state.busy", "select an explicit preferred route");
        var saved = (await repository.LoadAsync(token)).Single(host => host.Id == id);
        Assert(saved.ConnectionRoutes?.Single().Id == saved.PreferredRouteId, "WebKit saves, renames, and selects a connection route");
        await Fill("#p-route-label", "未保存的线路");
        await Action("close", ActiveSheet);
        await Action("menu");
        await Action("routes", ActiveMenu);
        await WaitFor("state.modal === 'routes' && document.querySelector('#p-route-label').value === ''", "closed route sheet discards its unfinished draft");
        await Action("close", ActiveSheet);
        await WaitFor("document.querySelector('#p-overlay').hidden", "close routes modal before live-stream test");
    }

    private async Task CheckParityControlsAsync(MainWindow window, JsonHostRepository repository, Guid id)
    {
        string? screenshotDir = Environment.GetEnvironmentVariable("PIULINK_SCREENSHOT_DIR");
        async Task CaptureAsync(string name)
        {
            if (string.IsNullOrWhiteSpace(screenshotDir)) return;
            Directory.CreateDirectory(screenshotDir);
            await Task.Delay(350, token);
            string path = Path.Combine(screenshotDir, name + ".png");
            window.CaptureMatteWorkspace(path);
        }

        // 1. Home Footer, Header Settings Popover & Host Quick-Card parity
        await WaitFor("!!document.querySelector('#p-footer')?.textContent.includes('客户端与被控端一体化工作台 · 默认端口') && !!document.querySelector('#p-footer [data-action=export-skill]')",
            "footer shows Windows-parity title and export-skill action");
        await WaitFor("document.querySelectorAll('.p-settings-popover .p-settings-pop-item').length === 2 && !!document.querySelector('.p-settings-popover [data-action=settings]') && !!document.querySelector('.p-settings-popover [data-action=host-settings]')",
            "header settings popover exposes 2 Windows-parity entries (client settings and host settings)");
        await WaitFor("!!document.querySelector('aside.p-host-home-card') && !document.querySelector('.p-quick-tools-section') && !document.querySelector('[data-action=host-console]') && !document.querySelector('[data-action=host-displays]') && (!state.hostSummary?.available || (!!document.querySelector('#p-host-settings-btn') && !!document.querySelector('#p-host-invite-switch')))",
            "host quick-card shows lean MatteHomeStage controls without separate host page links");
        await CaptureAsync("mac-matte-home");
        Assert(true, "WebKit home renders Windows-parity footer, 2-item settings popover, and lean Host Quick-Card");

        // 2. Stream Settings parity
        await Action("settings");
        await WaitFor("state.modal === 'settings'", "open settings for parity checks");
        await Click("[data-action=settings-tab][data-tab=stream]");
        await WaitFor("!!document.querySelector('select[data-setting=audioMode]') && !!document.querySelector('input[data-setting=framePacing]') && !!document.querySelector('input[data-setting=audioOnHost]') && !!document.querySelector('input[data-setting=muteOnBlur]') && !!document.querySelector('input[data-setting=multipleGamepads]') && !!document.querySelector('input[data-setting=macClipboard]') && !!document.querySelector('select[data-setting=displayId]') && !!document.querySelector('[data-action=key-mappings]') && !!document.querySelector('#p-engine-path')",
            "stream settings tab exposes all Windows-parity controls");
        await Fill("select[data-setting=audioMode]", "5.1-surround", "change");
        await Click(ActiveSheet + "input[data-setting=framePacing]");
        await Click(ActiveSheet + "input[data-setting=macClipboard]");
        await CaptureAsync("mac-matte-settings-stream");
        await Action("save-settings", ActiveSheet);
        await WaitFor("!state.busy && state.stream.audioMode === '5.1-surround' && state.stream.framePacing === true && state.stream.macClipboard === true",
            "persist new stream settings");
        var savedStream = (await repository.LoadAsync(token)).Single(host => host.Id == id).StreamSettings!;
        Assert(savedStream.AudioConfiguration == "5.1-surround" && savedStream.FramePacing && savedStream.MacClipboardOptIn,
            "WebKit persists audioMode, framePacing, and macClipboard settings");

        // 3. Diagnostics & Appearance Theme Sync parity
        await Click("[data-action=settings-tab][data-tab=diagnostics]");
        await WaitFor("!!document.querySelector('[data-action=refresh-logs]') && !!document.querySelector('[data-action=copy-logs]') && !!document.querySelector('[data-action=open-log-dir]') && !!document.querySelector('[data-action=clear-logs]') && !!document.querySelector('[data-action=diagnostics]') && !!document.querySelector('[data-action=export-skill]') && !!document.querySelector('.p-log-box')",
            "diagnostics tab exposes logs toolbar, log viewer, upload, and skill export");
        await Click("[data-action=settings-tab][data-tab=appearance]");
        await Click("[data-action=set-theme][data-tab=dark]");
        await WaitFor("document.querySelector('#piulink-demo').dataset.piuTheme === 'dark'", "switch WebMatte theme to dark");
        Assert(window.RequestedThemeVariant == ThemeVariant.Dark, "Avalonia window RequestedThemeVariant syncs to Dark");
        await Action("close", ActiveSheet);
        await CaptureAsync("mac-matte-home-dark");

        // Restore light theme for subsequent tests
        await Action("settings");
        await WaitFor("state.modal === 'settings'", "reopen settings to restore light theme");
        await Click("[data-action=settings-tab][data-tab=appearance]");
        await Click("[data-action=set-theme][data-tab=light]");
        await WaitFor("document.querySelector('#piulink-demo').dataset.piuTheme === 'light'", "restore WebMatte theme to light");
        Assert(window.RequestedThemeVariant == ThemeVariant.Light, "Avalonia window RequestedThemeVariant syncs back to Light");
        await Action("close", ActiveSheet);

        // 4. Device & WoL + File Send parity
        await Action("menu");
        await Action("routes", ActiveMenu);
        await WaitFor("state.modal === 'routes' && !!document.querySelector('#p-wake-mac') && !!document.querySelector('[data-action=save-wake-mac]') && !!document.querySelector('[data-action=read-wake-mac]') && !!document.querySelector('[data-action=transfer]') && !!document.querySelector('[data-action=transfer-folder]')",
            "routes modal exposes WoL MAC controls and file/folder transfer");
        await Fill("#p-wake-mac", "AA:BB:CC:DD:EE:FF");
        await CaptureAsync("mac-matte-routes-wol");
        await Action("save-wake-mac", ActiveSheet);
        await WaitFor("state.selected?.macAddress === 'AA:BB:CC:DD:EE:FF' && !state.busy", "save WoL MAC address");
        var savedMac = (await repository.LoadAsync(token)).Single(host => host.Id == id).MacAddress;
        Assert(savedMac == "AA:BB:CC:DD:EE:FF", "WebKit persists Wake-on-LAN MAC address on disk");
        await Action("close", ActiveSheet);
        await WaitFor("document.querySelector('#p-overlay').hidden", "close routes modal before live-stream test");
    }

    private async Task CheckLiveStreamModalAsync(MainWindow window)
    {
        string? screenshotDir = Environment.GetEnvironmentVariable("PIULINK_SCREENSHOT_DIR");
        async Task CaptureAsync(string name)
        {
            if (string.IsNullOrWhiteSpace(screenshotDir)) return;
            Directory.CreateDirectory(screenshotDir);
            await Task.Delay(350, token);
            window.CaptureMatteWorkspace(Path.Combine(screenshotDir, name + ".png"));
        }

        const string livePayload = """
            {
                active: true,
                available: true,
                busy: false,
                autoBitrate: true,
                bitrateKbps: 20000,
                ceilingKbps: 80000,
                bitratePresetsMbps: [2, 5, 8, 10, 15, 20, 35, 50],
                bitrateStatus: '主机已确认',
                displayDetail: '当前输出：主显示器 (1920x1080 @ 60 Hz)',
                resolutions: ['1280x720', '1920x1080', '2560x1440', '3840x2160'],
                fpsOptions: [30, 60, 90, 120, 144, 165],
                currentW: 1920,
                currentH: 1080,
                currentFps: 60,
                outputs: [
                    { key: 'disp-1', name: '主显示器', virtual: false, capture: true, active: true, captureAllowed: true },
                    { key: 'disp-2', name: '虚拟屏 1', virtual: true, capture: false, active: true, captureAllowed: true, removeAllowed: true }
                ],
                canCreateVirtualDisplay: true,
                windowsSuperScreen: false,
                muted: false,
                micState: 'off',
                localCursor: false,
                hud: false,
                compact: false,
                fullscreen: false,
                telemetry: { fps: 60, renderedFps: 60, receivedMbps: 18.5, lossPercent: 0, rttMs: 4 }
            }
            """;

        Evaluate($"window.PiuLinkRender({{ ...state, liveStream: {livePayload} }});");

        await WaitFor("!!document.querySelector('[data-action=live-drawer]') && !!document.querySelector('[data-action=live-stream-mode]') && !!document.querySelector('[data-action=disconnect-stream]') && document.body.innerText.includes('串流进行中')",
            "active stream banner shows telemetry and live controls");
        await CaptureAsync("mac-matte-home-streaming");
        Assert(true, "WebKit home renders active stream banner with live telemetry and controls");

        Evaluate($"window.PiuLinkRender({{ ...state, modal: 'live-stream', liveStream: {livePayload} }});");
        await WaitFor("state.modal === 'live-stream'", "open live-stream control modal");
        await WaitFor("!!document.querySelector('[data-action=live-cmd][data-cmd=set-auto-bitrate]') && !!document.querySelector('[data-action=live-cmd][data-cmd=set-bitrate]')",
            "live-stream modal exposes bitrate controls");
        await WaitFor("!!document.querySelector('#p-live-res') && !!document.querySelector('#p-live-fps') && !!document.querySelector('[data-action=live-apply-mode]') && !!document.querySelector('[data-action=live-cmd][data-cmd=capture-output]') && !!document.querySelector('[data-action=live-cmd][data-cmd=create-virtual]') && !!document.querySelector('[data-action=live-cmd][data-cmd=toggle-super-screen]')",
            "live-stream modal exposes display and FPS controls");
        await WaitFor("!!document.querySelector('[data-action=live-cmd][data-cmd=toggle-mute]') && !!document.querySelector('[data-action=live-cmd][data-cmd=toggle-mic]') && !!document.querySelector('[data-action=live-cmd][data-cmd=toggle-cursor]') && !!document.querySelector('[data-action=live-cmd][data-cmd=toggle-hud]') && !!document.querySelector('[data-action=live-cmd][data-cmd=toggle-compact]') && !!document.querySelector('[data-action=live-cmd][data-cmd=toggle-fullscreen]')",
            "live-stream modal exposes mute, mic, cursor, HUD, compact, and fullscreen controls");
        await CaptureAsync("mac-matte-live-stream-modal");
        Assert(true, "WebKit live-stream modal exposes all in-stream bitrate, display, audio, mic, and window controls");

        Evaluate("window.PiuLinkRender({ ...state, modal: '', liveStream: { active: false, available: false } });");
        await WaitFor("document.querySelector('#p-overlay').hidden && !document.querySelector('[data-action=live-drawer]')",
            "restore home state after live-stream modal test");
    }

    private async Task CheckHostServiceCardAsync()
    {
        Evaluate("""
            window.__savedHostState = state.hostSummary;
            window.PiuLinkRender({
                ...state,
                hostSummary: {
                    available: true,
                    running: true,
                    canStart: true,
                    inviteActive: false,
                    machineName: 'TestMacHost'
                }
            });
        """);
        await WaitFor(
            "!!document.querySelector('#p-host-service-switch:checked') && " +
            "document.querySelector('aside.p-host-home-card').innerText.includes('被控服务运行中 · 局域网可连接') && " +
            "!!document.querySelector('#p-host-invite-switch:not(:checked):not(:disabled)') && " +
            "document.querySelector('aside.p-host-home-card').innerText.includes('开启邀请（仅 P2P 链接/二维码）')",
            "host quick-card shows running service switch and separate P2P invite switch");

        Evaluate("""
            window.PiuLinkRender({
                ...state,
                hostSummary: {
                    available: true,
                    running: false,
                    canStart: true,
                    inviteActive: false,
                    machineName: 'TestMacHost'
                }
            });
        """);
        await WaitFor(
            "!!document.querySelector('#p-host-service-switch:not(:checked)') && " +
            "document.querySelector('aside.p-host-home-card').innerText.includes('被控服务已停止 · 不可连接') && " +
            "!!document.querySelector('#p-host-invite-switch:disabled')",
            "host quick-card shows stopped service switch and disables P2P invite switch");
        Assert(true, "WebKit host quick-card separates 被控服务 switch from 开启邀请（仅 P2P 链接/二维码）");

        Evaluate("window.PiuLinkRender({ ...state, hostSummary: window.__savedHostState });");
        await WaitFor("!!document.querySelector('aside.p-host-home-card')", "restore host card state");
    }

    private async Task CheckUnifiedHostSettingsModalAsync(MainWindow window)
    {
        string? screenshotDir = Environment.GetEnvironmentVariable("PIULINK_SCREENSHOT_DIR");
        async Task CaptureAsync(string name)
        {
            if (string.IsNullOrWhiteSpace(screenshotDir)) return;
            Directory.CreateDirectory(screenshotDir);
            await Task.Delay(350, token);
            window.CaptureMatteWorkspace(Path.Combine(screenshotDir, name + ".png"));
        }

        await Action("settings");
        await WaitFor("state.modal === 'settings'", "open unified settings modal");
        await WaitFor("!!document.querySelector('.p-scope-switch [data-action=settings-scope][data-scope=client]') && !!document.querySelector('.p-scope-switch [data-action=settings-scope][data-scope=host]')",
            "settings modal shows unified p-scope-switch");
        await Click("[data-action=settings-scope][data-scope=host]");
        await WaitFor("document.querySelector('.p-host-status-grid')?.children.length === 8",
            "host settings scope renders 8-tile status grid");
        await WaitFor("!!document.querySelector('[data-action=host-tab][data-tab=security]') && !!document.querySelector('[data-action=host-tab][data-tab=display]') && !!document.querySelector('[data-action=host-tab][data-tab=network]') && !!document.querySelector('[data-action=host-tab][data-tab=files]')",
            "host settings scope renders all 4 tabs (security, display, network, files)");
        await CaptureAsync("mac-matte-host-settings");

        Assert(await Holds("!Object.hasOwn(state.hostSettings || {}, 'currentPassword')"), "ordinary host settings omit the current password");
        Evaluate("window.PiuLinkRender({...state,hostSettings:{...state.hostSettings,hasPassword:true}})");
        await WaitFor("!!document.querySelector('[data-cmd=view-current-password]')", "current password has a separate native viewing action");
        await Fill("#p-host-pwd-input", "FixtureNewDraft123");
        await Action("host-toggle-pwd", ActiveSheet);
        await WaitFor("document.querySelector('#p-host-pwd-input')?.type === 'text'", "only the new password draft was revealed");
        await Click("[data-action=host-tab][data-tab=display]");
        await WaitFor("hostPwdDraft === '' && !hostPwdRevealed", "leaving security clears the password draft and its visibility");
        await WaitFor("!!document.querySelector('[data-host-toggle=toggle-autostart]') && !!document.querySelector('[data-action=host-settings-cmd][data-cmd=create-vdd]')",
            "host display tab shows runtime toggles and virtual display controls");

        await Click("[data-action=host-tab][data-tab=network]");
        await WaitFor("!!document.querySelector('[data-host-toggle=toggle-public-direct]') && !!document.querySelector('[data-action=host-settings-cmd][data-cmd=toggle-openssh]')",
            "host network tab shows public direct and OpenSSH controls");

        await Click("[data-action=host-tab][data-tab=files]");
        await WaitFor("!!document.querySelector('[data-action=host-settings-cmd][data-cmd=send-files]') && !!document.querySelector('[data-action=host-settings-cmd][data-cmd=open-inbox]') && !!document.querySelector('[data-action=host-settings-cmd][data-cmd=open-logs]')",
            "host files tab shows file transfer, inbox, and logs controls");
        Assert(true, "WebKit unified Settings modal renders p-scope-switch, 8-tile status grid, and all 4 Host tabs");

        await Click("[data-action=settings-scope][data-scope=client]");
        await Action("close", ActiveSheet);
        await WaitFor("document.querySelector('#p-overlay').hidden", "close unified settings modal");
    }

    private static async Task CheckHistoryAsync(string directory, CancellationToken token)
    {
        var repository = new JsonHostRepository(Path.Combine(directory, "flow-history.json"));
        var now = DateTimeOffset.UtcNow;
        var pinned = new HostConnectionRoute(Guid.NewGuid(), "固定线路", "192.0.2.31:48989", false);
        var remaining = new HostConnectionRoute(Guid.NewGuid(), "历史线路", "192.0.2.32:48989", false);
        var history = new HostProfile(Guid.NewGuid(), "历史测试电脑", "192.0.2.30:48989", now,
            ConnectionRoutes: [pinned, remaining], PreferredRouteId: pinned.Id,
            ConnectionHistory: [new(now, remaining.Address, remaining.Id), new(now.AddMinutes(-1), "192.0.2.33:48989", Guid.NewGuid()),
                new(now.AddMinutes(-2), "192.0.2.34:48989")]);
        await repository.SaveAsync([history], token);
        var window = new MainWindow(repository, useMatteWeb: true);
        window.Show();
        try
        {
            await window.MatteWorkspaceReady.WaitAsync(token);
            var page = new MacWebMatteFlowTests(window.GetVisualDescendants().OfType<MacMatteWebHost>().Single(), token);
            await page.Action("new");
            await page.Action("history", ActiveSheet);
            await page.WaitFor("document.querySelector('[data-action=use-history][data-index=\"1\"]:disabled')?.textContent.includes('线路已删除')",
                "deleted history routes are disabled");
            await page.Action("use-history", ActiveSheet);
            await page.WaitFor("state.modal === 'confirm' && state.prompt.message.includes('192.0.2.32:48989')", "confirm the historical endpoint instead of the pinned route");
            await page.Action("answer-cancel", ActiveSheet);
            await page.WaitFor("!state.busy", "cancel the historical connection");
            await page.Action("new");
            await page.Action("history", ActiveSheet);
            await page.Click(ActiveSheet+"[data-action=use-history][data-index=\"2\"]");
            await page.WaitFor("state.modal === 'confirm' && state.prompt.message.includes('192.0.2.34:48989')", "confirm a recorded default address after it changes");
            await page.Action("answer-cancel", ActiveSheet);
            await page.WaitFor("!state.busy", "cancel the historical default route");
            Assert((await repository.LoadAsync(token)).Single().PreferredRouteId == pinned.Id,
                "cancelling a one-shot historical connection leaves the pinned route in place");
        }
        finally { window.Close(); }
    }

    private async Task Action(string name, string scope = "") => await Click(scope + $"[data-action={name}]");

    private async Task Click(string selector)
    {
        await WaitFor($"!![...document.querySelectorAll({Js(selector)})].find(node=>!node.disabled && node.getClientRects().length)", $"visible button {selector}");
        Evaluate($"[...document.querySelectorAll({Js(selector)})].find(node=>!node.disabled && node.getClientRects().length).click()");
    }

    private async Task Fill(string selector, string value, string eventName = "input")
    {
        await WaitFor($"!!document.querySelector({Js(ActiveSheet + selector)})", $"visible input {selector}");
        Evaluate($$"""{ const field = document.querySelector({{Js(ActiveSheet + selector)}}); field.value = {{Js(value)}}; field.dispatchEvent(new Event({{Js(eventName)}}, {bubbles:true})); }""");
    }

    private Task Submit(string selector) => selector.StartsWith('#')
        ? Click($"{ActiveSheet}{selector} button[type=submit], {ActiveSheet}button[type=submit][form={selector[1..]}]")
        : Click(ActiveSheet + selector + " button[type=submit]");

    private void Key(string key) => Evaluate($"document.activeElement.dispatchEvent(new KeyboardEvent('keydown', {{key:{Js(key)}, bubbles:true, cancelable:true}}))");

    private async Task WaitFor(string expression, string description)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(6));
        try
        {
            while (!await Holds(expression, deadline.Token)) await Task.Delay(30, deadline.Token);
        }
        catch (OperationCanceledException error) when (!token.IsCancellationRequested)
        {
            var phase = await Read("({mode:state.modal,busy:state.busy,status:state.status})", token);
            Console.Error.WriteLine($"WebKit sheet at timeout: {phase}");
            throw new TimeoutException(description, error);
        }
    }

    private Task<bool> Holds(string expression) => Holds(expression, token);

    private async Task<bool> Holds(string expression, CancellationToken deadline) =>
        (await Read($"Boolean({expression})", deadline)).GetBoolean();

    private async Task<JsonElement> Read(string expression, CancellationToken deadline)
    {
        string key = Guid.NewGuid().ToString("N");
        var reply = new TaskCompletionSource<JsonElement>(TaskCreationOptions.RunContinuationsAsynchronously);
        void Receive(JsonElement message)
        {
            if (message.GetProperty("action").GetString() == "qa-reply" && message.GetProperty("key").GetString() == key)
                reply.TrySetResult(message.GetProperty("value"));
        }
        web.CommandReceived += Receive;
        try
        {
            Evaluate($"msg('qa-reply', {{ key: {Js(key)}, value: {expression} }})");
            return await reply.Task.WaitAsync(deadline);
        }
        finally { web.CommandReceived -= Receive; }
    }

    private void Evaluate(string script)
    {
        var text = StringWithUtf8(GetClass("NSString"), Selector("stringWithUTF8String:"), script);
        EvaluateScript(NativeView(), Selector("evaluateJavaScript:completionHandler:"), text, IntPtr.Zero);
    }

    private IntPtr NativeView() => (IntPtr)typeof(MacMatteWebHost).GetField("view", BindingFlags.Instance | BindingFlags.NonPublic)!.GetValue(web)!;

    private static async Task ReplyToAdvertisementAsync(TcpListener server, Task advertise, CancellationToken token, bool deviceAccess = true)
    {
        using var peer = await server.AcceptTcpClientAsync(token);
        await using var stream = peer.GetStream();
        using var reader = new StreamReader(stream, leaveOpen: true);
        string? request = await reader.ReadLineAsync(token);
        while (await reader.ReadLineAsync(token) is { Length: > 0 }) { }
        if (request?.StartsWith("GET /serverinfo ", StringComparison.Ordinal) != true)
            throw new IOException("Only a read-only serverinfo request is expected.");
        await advertise.WaitAsync(token);
        string body = $"<root><uniqueid>{Guid.NewGuid():D}</uniqueid><PiuLinkDeviceAccess>{(deviceAccess ? 1 : 0)}</PiuLinkDeviceAccess></root>";
        byte[] response = Encoding.ASCII.GetBytes($"HTTP/1.1 200 OK\r\nContent-Length: {body.Length}\r\nConnection: close\r\n\r\n{body}");
        await stream.WriteAsync(response, token);
    }

    private static string Js(string value) => JsonSerializer.Serialize(value);

    private static void Assert(bool passed, string description)
    {
        if (!passed) throw new InvalidOperationException(description);
        Console.WriteLine("PASS " + description);
    }

    [DllImport("/usr/lib/libobjc.A.dylib", EntryPoint = "objc_getClass")]
    private static extern IntPtr GetClass(string name);

    [DllImport("/usr/lib/libobjc.A.dylib", EntryPoint = "sel_registerName")]
    private static extern IntPtr Selector(string name);

    [DllImport("/usr/lib/libobjc.A.dylib", EntryPoint = "objc_msgSend")]
    private static extern IntPtr StringWithUtf8(IntPtr receiver, IntPtr selector, [MarshalAs(UnmanagedType.LPUTF8Str)] string value);

    [DllImport("/usr/lib/libobjc.A.dylib", EntryPoint = "objc_msgSend")]
    private static extern void EvaluateScript(IntPtr receiver, IntPtr selector, IntPtr script, IntPtr completionHandler);

    [DllImport("/usr/lib/libobjc.A.dylib", EntryPoint = "objc_msgSend")]
    private static extern IntPtr GetObject(IntPtr receiver, IntPtr selector);

    [DllImport("/usr/lib/libobjc.A.dylib", EntryPoint = "objc_msgSend")]
    private static extern void NotifyTermination(IntPtr receiver, IntPtr selector, IntPtr webView);

    [DllImport("/usr/lib/libobjc.A.dylib", EntryPoint = "objc_msgSend")]
    private static extern void NotifyNavigationFailure(IntPtr receiver, IntPtr selector, IntPtr webView, IntPtr navigation, IntPtr error);
}
