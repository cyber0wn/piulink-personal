using System.Windows;
using PiuLink.Host.Core.Diagnostics;
using PiuLink.Host.Localization;
using PiuLink.Host.Services;

namespace PiuLink.Host;

public partial class App : System.Windows.Application
{
    private SingleInstanceService? _instance;
    private LocalAccessServer? _localAccess;

    protected override async void OnStartup(StartupEventArgs e)
    {
#if PIULINK_STORE
        ShutdownMode = ShutdownMode.OnExplicitShutdown;
        bool licenseStatus = e.Args.Contains("--store-license-status", StringComparer.OrdinalIgnoreCase);
        bool hasLicense = await StoreDistribution.HasLicenseAsync();
        if (!hasLicense || licenseStatus)
        {
            if (!hasLicense && !licenseStatus && !e.Args.Contains("--prelogin-bridge", StringComparer.OrdinalIgnoreCase))
                System.Windows.MessageBox.Show("请使用拥有此应用的 Microsoft Store 帐户安装并打开 PiuLink。", "PiuLink");
            Shutdown(hasLicense ? 0 : 3);
            return;
        }
#endif
        if (e.Args.Contains("--exit", StringComparer.OrdinalIgnoreCase))
        {
            ShutdownMode = ShutdownMode.OnExplicitShutdown;
            try
            {
                using var existing = new SingleInstanceService();
                if (!existing.IsPrimary)
                    await existing.ActivateExistingAsync(command: 6, 0);
            }
            catch { }
            Shutdown(0);
            return;
        }
        if (e.Args.Contains("--repair-desktop")) {
            ShutdownMode = ShutdownMode.OnExplicitShutdown;
            try { await DisplayRecoveryJournal.RepairDesktopAsync(); Shutdown(0); }
            catch (Exception error) { using var log = new LocalLog(); await log.WriteAsync(error.Message); Shutdown(1); }
            return;
        }
        if (e.Args.Length == 2 && e.Args[0] is "--save-setup-audio" or "--restore-setup-audio" && Guid.TryParse(e.Args[1], out var transaction)) {
            try { MicrophoneSetupDefaults.InUserSession(e.Args[0] == "--restore-setup-audio", transaction); Shutdown(0); }
            catch (Exception) { Shutdown(1); }
            return;
        }
        Guid product = default;
        if (e.Args.Length == 2 && Guid.TryParse(e.Args[1], out product) &&
            e.Args[0] is "--msi-install-display" or "--msi-rollback-display" or "--msi-commit-display")
        {
            ShutdownMode = ShutdownMode.OnExplicitShutdown;
            try
            {
                switch (e.Args[0])
                {
                    case "--msi-install-display": VirtualDisplaySetup.Install(product); break;
                    case "--msi-rollback-display": VirtualDisplaySetup.Rollback(product); break;
                    case "--msi-commit-display": VirtualDisplaySetup.Finish(product); break;
                }
                Shutdown(0);
            }
            catch (Exception error)
            {
                using var log = new LocalLog();
                await log.WriteAsync("Virtual display installation failed: " + error.Message);
                Shutdown(1);
            }
            return;
        }
        if ((e.Args.Length == 1 && e.Args[0] == "--install-virtual-microphone") ||
            (e.Args.Length == 2 && Guid.TryParse(e.Args[1], out product) &&
                e.Args[0] is "--msi-install-microphone" or "--msi-rollback-microphone" or "--msi-commit-microphone")) {
            ShutdownMode = ShutdownMode.OnExplicitShutdown;
            try {
                var action = e.Args[0];
                if (e.Args.Length == 2) VirtualDisplaySetup.SetupSetNonInteractiveMode(true);
                if (action == "--msi-commit-microphone") VirtualMicrophoneDevice.FinishSetup(product);
                else if (action == "--msi-rollback-microphone") VirtualMicrophoneDevice.RollbackSetup(product);
                else {
                    if (action == "--msi-install-microphone") VirtualMicrophoneDevice.BeginSetup(product);
                    await MicrophoneSetupDefaults.InstallAsync(async () => {
                        if (!VirtualMicrophoneDevice.Install()) throw new System.IO.IOException("Bundled microphone driver package is missing.");
                        // Session 0 has no user's audio graph. PnP binding is already verified above.
                        if (System.Diagnostics.Process.GetCurrentProcess().SessionId == 0) {
                            if (VirtualMicrophoneDevice.WaitForEndpoints()) return;
                        } else for (int attempt = 0; attempt < 60; attempt++) {
                            if (RemoteMicrophoneOutput.HasDedicatedPair()) return;
                            await Task.Delay(250);
                        }
                        throw new System.IO.IOException("Windows did not enumerate the microphone endpoints.");
                    });
                }
                Shutdown(0); return;
            } catch (Exception error) {
                using var log = new LocalLog();
                await log.WriteAsync("Virtual microphone installation failed: " + error.Message);
            }
            Shutdown(1); return;
        }
        if (e.Args.Contains("--display-recovery-agent")) {
            ShutdownMode = ShutdownMode.OnExplicitShutdown;
            await DisplayRecoveryJournal.RunGuardianAsync();
            Shutdown(); return;
        }
        if (e.Args.Contains("--prelogin-bridge", StringComparer.OrdinalIgnoreCase)) {
            ShutdownMode = ShutdownMode.OnExplicitShutdown;
            try { if (!StoreDistribution.IsStore) await PreloginInviteBridge.RunAsync(CancellationToken.None); }
            catch { }
            Shutdown(0); return;
        }
        var uiPreview = string.Equals(Environment.GetEnvironmentVariable("PIULINK_UI_PREVIEW"), "1", StringComparison.Ordinal);
        if (uiPreview)
        {
            System.Windows.Media.RenderOptions.ProcessRenderMode =
                System.Windows.Interop.RenderMode.SoftwareOnly;
            PiuLink.Desktop.WindowChrome.Register();
            LocalizationService.Instance.SetLanguage(HostPreferences.Language);
            base.OnStartup(e);
            var previewWindow = new MainWindow();
            MainWindow = previewWindow;
            ShutdownMode = ShutdownMode.OnMainWindowClose;
            if (string.Equals(Environment.GetEnvironmentVariable("PIULINK_UI_PREVIEW_STAGE"), "console", StringComparison.OrdinalIgnoreCase))
            {
                previewWindow.SetConsoleMode(true);
            }
            previewWindow.ShowInTaskbar = true;
            previewWindow.Show();
            previewWindow.Activate();
            return;
        }

        var signIn = e.Args.Contains("--sign-in", StringComparer.OrdinalIgnoreCase);
        var silent = e.Args.Contains("--silent", StringComparer.OrdinalIgnoreCase);
        if (signIn)
        {
            ShutdownMode = ShutdownMode.OnExplicitShutdown;
            await StartupService.WaitForShellAsync();
            if (!StartupService.IsEnabled) { Shutdown(); return; }
            silent = HostPreferences.StartSilently;
        }
        PiuLink.Diagnostics.DiagnosticUpload.Initialize(System.IO.Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "ATIPiu Labs", "PiuLink Host", "logs"), "windows-host");
        if (DisplayRecoveryJournal.Pending) DisplayRecoveryJournal.EnsureGuardian();
        // The Host deliberately changes the active Windows display topology while an
        // exclusive virtual desktop is in use.  WPF's hardware composition target can
        // remain black after that Direct3D device/display transition even though the
        // window and dispatcher are still healthy.  This UI is a lightweight control
        // panel, so software composition is the safer choice and avoids a stale black
        // client area without affecting the separately rendered Sunshine stream.
        System.Windows.Media.RenderOptions.ProcessRenderMode =
            System.Windows.Interop.RenderMode.SoftwareOnly;

        ShutdownMode = ShutdownMode.OnExplicitShutdown;
        PiuLink.Sharing.SharedTextFile.PruneExpired();
        Guid sharedText = default;
        var sendingText = e.Args.Length == 2 && e.Args[0] == "--send-shared-text" && Guid.TryParseExact(e.Args[1], "N", out sharedText);
        var sending = sendingText || e.Args.Length > 1 && e.Args[0] == "--send";
        string? sendTicket = null;
        if (sending)
        {
            try { sendTicket = FileSendEntry.Enqueue(sendingText ? [] : e.Args.Skip(1).ToArray(), sendingText ? sharedText : null); }
            catch { if (sendingText) PiuLink.Sharing.SharedTextFile.Delete(sharedText); throw; }
        }
        byte launchCommand = sending ? (byte)3 : e.Args.Contains("--access") ? (byte)4 : e.Args.Contains("--settings") ? (byte)5 : (byte)1;
        try
        {
            _instance = new SingleInstanceService();
            if (!_instance.IsPrimary)
            {
                // A second sign-in trigger must not bring a window to the foreground.
                if (!signIn && !silent && !await _instance.ActivateExistingAsync(launchCommand, 0))
                {
                    FileSendEntry.Cancel(sendTicket, sendingText ? sharedText : null);
                    System.Windows.MessageBox.Show("PiuLink 已在运行，但暂时无法唤回窗口。请从系统托盘打开；如果它运行在其他 Windows 会话，请切回该会话。", "PiuLink");
                }
                Shutdown();
                return;
            }
            _instance.Listen((command, appId) => Dispatcher.BeginInvoke(new Action(() => {
                if (command == 6 && MainWindow is PiuLink.Host.MainWindow upgradeHost)
                {
                    upgradeHost.RequestUpgradeExit();
                    return;
                }
                if (command == 5 && MainWindow is PiuLink.Host.MainWindow settings)
                {
                    if (!settings.OpenIntegrated("Service")) settings.ShowHostWindowFromTray();
                    return;
                }
                if (command == 4 && MainWindow is PiuLink.Host.MainWindow access) { access.ShowAccessCenter(); return; }
                ActivateExistingWindow();
                if (command == 3 && MainWindow is PiuLink.Host.MainWindow senderWindow)
                {
                    senderWindow.SendQueuedFiles();
                }
            })));
        }
        catch (UnauthorizedAccessException)
        {
            FileSendEntry.Cancel(sendTicket, sendingText ? sharedText : null);
            if (!signIn && !silent)
                System.Windows.MessageBox.Show("PiuLink 已在其他权限或 Windows 用户会话中运行，请返回原会话打开。", "PiuLink");
            Shutdown();
            return;
        }
        PiuLink.Desktop.UpdateRestart.Register("--silent");
        StartupService.EnsureSynced();
        PiuLink.Desktop.WindowChrome.Register();
        LocalizationService.Instance.SetLanguage(HostPreferences.Language);
        base.OnStartup(e);

        var window = new MainWindow();
        MainWindow = window;
        SessionEnding += (_, _) => window.RequestUpgradeExit();
        _localAccess = new LocalAccessServer(window);
        ShutdownMode = ShutdownMode.OnMainWindowClose;
        // Run the existing Loaded handlers without exposing the background control window.
        window.ShowActivated = false;
        window.ShowInTaskbar = false;
        window.Opacity = 0;
        window.Show();
        window.HideOnStartup();
        window.Opacity = 1;
        window.ShowActivated = true;
        FileSendEntry.RemoveLegacyRegistration();

        if (sending) {
            window.ShowFromTray();
            window.SendQueuedFiles();
        } else if (!silent) {
            if (launchCommand == 4) window.ShowAccessCenter();
            else if (launchCommand == 5) { if (!window.OpenIntegrated("Service")) window.ShowHostWindowFromTray(); }
            else if (!window.OpenIntegrated("Home")) window.ShowHostWindowFromTray();
        }
    }

    private void ActivateExistingWindow()
    {
        if (MainWindow is PiuLink.Host.MainWindow host)
            host.ShowFromTray();
        else if (MainWindow is { } window)
        {
            window.Show();
            if (window.WindowState == WindowState.Minimized) window.WindowState = WindowState.Normal;
            window.Activate();
        }
    }

    protected override void OnExit(ExitEventArgs e)
    {
        _localAccess?.Dispose();
        _instance?.Dispose();
        base.OnExit(e);
        Environment.Exit(e.ApplicationExitCode);
    }

}
