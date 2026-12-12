using System.Runtime.InteropServices;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Media;
using Avalonia.Media.Imaging;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private bool macMenuBarReady;

    internal readonly record struct HostMenuState(
        bool Running, bool Changing, bool SessionKnown, MacHostSession? Session,
        bool CanStart, bool CanStop, bool CanDisconnect, bool CanOpenInvites, Guid? PendingApproval = null,
        Guid? RetainedSession = null, bool CanRelease = false, bool LoginAvailable = false,
        bool LoginEnabled = false, bool CanChangeLogin = false);

    internal readonly record struct HostMenuPresentation(
        string Status, string HostAction, bool HostActionEnabled,
        bool ShowDisconnect, string DisconnectLabel, bool DisconnectEnabled, bool InvitationsEnabled);

    private sealed record HostMenuActions(
        Action Show, Func<Task> Start, Func<Task> Stop, Func<Task> Disconnect, Func<Task> Release,
        Action OpenInvites, Func<Task> CopyInvite, Action OpenFiles, Action OpenScreens,
        Action OpenPreferences, Action OpenLogs, Action<bool> SetLogin, Action<string> ReportError);

    internal static HostMenuPresentation DescribeHostMenu(HostMenuState state)
    {
        string status = state switch
        {
            { Changing: true } => "正在更新主机状态…",
            { Running: false } => "主机已停止",
            { PendingApproval: not null } => "有远程连接请求",
            { Session: { Phase: "streaming" } session } =>
                $"正在串流 · {session.Width} × {session.Height} · {session.Fps} fps",
            { Session: not null } => "正在启动串流",
            { RetainedSession: not null } => "有可恢复会话",
            { SessionKnown: true } => "等待客户端连接",
            _ => "正在获取会话状态…",
        };
        bool active = state.Running && state.Session is not null;
        bool retained = state.Running && !active && state.RetainedSession.HasValue;
        return new HostMenuPresentation(
            status, state.Running ? "停止主机" : "启动主机",
            !state.Changing && (state.Running ? state.CanStop : state.CanStart),
            active || retained, retained ? "清除可恢复会话…" : "断开串流…",
            !state.Changing && (active && state.CanDisconnect || retained && state.CanRelease),
            state.Running && !state.Changing && state.CanOpenInvites);
    }

    private HostMenuBar? CreateHostMenuBar(HostMenuActions actions)
    {
        if (!OperatingSystem.IsMacOS()) return null;
        var menu = new HostMenuBar(this, actions);
        Opened += async (_, _) =>
        {
            try { macMenuBarReady = menu.Attach(); }
            catch (Exception error)
            {
                menu.Dispose();
                await LocalLog.WriteAsync($"Host menu bar setup failed: {error.GetType().Name}");
            }
        };
        Closed += (_, _) => menu.Dispose();
        return menu;
    }

    internal void RevealMacWindow()
    {
        if (closed) return;
        if (!IsVisible) Show();
        if (WindowState == WindowState.Minimized) WindowState = WindowState.Normal;
        Activate();
    }

    internal static bool ShouldHideMacWindow(bool hasMenuBar, WindowCloseReason reason, bool programmatic) =>
        hasMenuBar && !programmatic && reason is WindowCloseReason.WindowClosing or WindowCloseReason.Undefined;

    protected override void OnClosing(WindowClosingEventArgs e)
    {
        base.OnClosing(e);
        if (e.Cancel || !ShouldHideMacWindow(macMenuBarReady, e.CloseReason, e.IsProgrammatic)) return;
        e.Cancel = true;
        Hide();
    }

    private sealed class HostMenuBar : IDisposable
    {
        private readonly MainWindow owner;
        private readonly HostMenuActions actions;

        private readonly NativeMenuItem status = new() { IsEnabled = false };
        private readonly NativeMenuItem show = new() { Header = "打开 PiuLink" };
        private readonly NativeMenuItem showHost = new();
        private readonly NativeMenuItem hostAction = new();
        private readonly NativeMenuItem disconnect = new() { Header = "断开串流" };
        private readonly NativeMenuItem invitations = new() { Header = "连接邀请…" };
        private readonly NativeMenuItem copyInvite = new() { Header = "复制连接邀请" };
        private readonly NativeMenuItem files = new() { Header = "发送文件…" };
        private readonly NativeMenuItem screens = new() { Header = "管理屏幕…" };
        private readonly NativeMenuItem preferences = new() { Header = "偏好设置…" };
        private readonly NativeMenuItem logs = new() { Header = "主机日志…" };
        private readonly NativeMenuItem login = new() { Header = "登录后打开 PiuLink", ToggleType = NativeMenuItemToggleType.CheckBox };
        private readonly NativeMenuItem exit = new() { Header = "退出 PiuLink" };

        private TrayIcon? icon;
        private TrayIcons? icons;
        private HostMenuState state;
        private bool actionPending;
        private bool disposed;
        private nint dockAttention;

        internal HostMenuBar(MainWindow owner, HostMenuActions actions)
        {
            this.owner = owner;
            this.actions = actions;
        }

        internal bool Attach()
        {
            if (disposed || Application.Current is not { } application) return false;
            if (icon is not null) return true;

            show.Click += (_, _) => owner.RevealMacWindow();
            showHost.Click += (_, _) => RevealHost();
            hostAction.Click += async (_, _) => await RunActionAsync(ChangeHostAsync);
            disconnect.Click += async (_, _) => await RunActionAsync(DisconnectAsync);
            void Open(NativeMenuItem item, Action action) => item.Click += (_, _) =>
            {
                if (!item.IsEnabled || disposed) return;
                RevealHost();
                action();
            };
            Open(invitations, actions.OpenInvites);
            Open(files, actions.OpenFiles);
            Open(screens, actions.OpenScreens);
            Open(preferences, actions.OpenPreferences);
            Open(logs, actions.OpenLogs);
            Open(login, () => { actions.SetLogin(!state.LoginEnabled); Apply(); });
            copyInvite.Click += async (_, _) =>
            {
                if (!copyInvite.IsEnabled) return;
                await RunActionAsync(async () =>
                {
                    RevealHost();
                    actions.OpenInvites();
                    await actions.CopyInvite();
                });
            };
            exit.Click += async (_, _) => await RunActionAsync(async () =>
            {
                if (!state.Running || await ConfirmStopAsync("退出 PiuLink")) owner.Close();
            });

            var menu = new NativeMenu();
            menu.Items.Add(status);
            menu.Items.Add(new NativeMenuItemSeparator());
            menu.Items.Add(show);
            menu.Items.Add(showHost);
            menu.Items.Add(hostAction);
            menu.Items.Add(disconnect);
            menu.Items.Add(invitations);
            menu.Items.Add(copyInvite);
            menu.Items.Add(new NativeMenuItemSeparator());
            menu.Items.Add(files);
            menu.Items.Add(screens);
            menu.Items.Add(preferences);
            menu.Items.Add(logs);
            menu.Items.Add(login);
            menu.Items.Add(new NativeMenuItemSeparator());
            menu.Items.Add(exit);

            icon = new TrayIcon { IsVisible = false };
            if (icon.NativeMenuExporter is null)
                throw new InvalidOperationException("macOS did not provide a native status item.");
            MacOSProperties.SetIsTemplateIcon(icon, false);
            icon.Icon = CreateIcon();
            icon.Menu = menu;
            icons = TrayIcon.GetIcons(application);
            if (icons is null)
            {
                icons = [];
                TrayIcon.SetIcons(application, icons);
            }
            icons.Add(icon);
            Apply();
            icon.IsVisible = true;
            return true;
        }

        internal void Update(HostMenuState snapshot)
        {
            if (disposed || snapshot == state) return;
            if (snapshot.PendingApproval != state.PendingApproval)
            {
                CancelDockAttention();
                if (snapshot.PendingApproval.HasValue && !owner.IsActive)
                    dockAttention = SendAppKitInteger(AppKitApplication(), sel_registerName("requestUserAttention:"), NSInformationalRequest);
            }
            state = snapshot;
            Apply();
        }

        private void Apply()
        {
            if (icon is null) return;
            var presentation = DescribeHostMenu(state);
            status.Header = $"PiuLink · {presentation.Status}";
            showHost.Header = state.Running && state.PendingApproval.HasValue ? "查看连接请求…" : "本机被控…";
            icon.ToolTipText = $"PiuLink · {presentation.Status}";
            hostAction.Header = presentation.HostAction;
            hostAction.IsEnabled = !actionPending && presentation.HostActionEnabled;
            disconnect.IsVisible = presentation.ShowDisconnect;
            disconnect.Header = presentation.DisconnectLabel;
            disconnect.IsEnabled = !actionPending && presentation.DisconnectEnabled;
            invitations.IsEnabled = copyInvite.IsEnabled = !actionPending && presentation.InvitationsEnabled;
            files.IsEnabled = screens.IsEnabled = preferences.IsEnabled = logs.IsEnabled = !actionPending;
            login.IsVisible = state.LoginAvailable;
            login.IsChecked = state.LoginEnabled;
            login.IsEnabled = !actionPending && state.CanChangeLogin;
            exit.IsEnabled = !actionPending && !state.Changing && (!state.Running || state.CanStop);
        }

        private void RevealHost()
        {
            if (disposed) return;
            owner.RevealMacWindow();
            actions.Show();
        }

        private async Task ChangeHostAsync()
        {
            if (!DescribeHostMenu(state).HostActionEnabled) return;
            if (!state.Running)
            {
                await actions.Start();
                return;
            }
            if (await ConfirmStopAsync("停止主机")) await actions.Stop();
        }

        private async Task<bool> ConfirmStopAsync(string action)
        {
            if (state.SessionKnown && state.Session is null) return true;
            Guid? sessionId = state.Session?.Id;
            RevealHost();
            bool approved = await owner.ConfirmHostActionAsync(action, "此操作会停止主机并断开当前串流。", action);
            return approved && !disposed && state.Running && state.CanStop &&
                (state.Session is null || state.Session.Id == sessionId);
        }

        private async Task DisconnectAsync()
        {
            if (!DescribeHostMenu(state).DisconnectEnabled) return;
            RevealHost();
            if (state.Session is not null) await actions.Disconnect();
            else await actions.Release();
        }

        private async Task RunActionAsync(Func<Task> action)
        {
            if (disposed || actionPending) return;
            actionPending = true;
            Apply();
            try
            {
                await action();
            }
            catch (OperationCanceledException) when (owner.lifetime.IsCancellationRequested) { }
            catch (Exception error)
            {
                await LocalLog.WriteAsync($"Host menu bar action failed: {error.GetType().Name}");
                if (!disposed)
                {
                    RevealHost();
                    actions.ReportError("菜单栏操作未完成。请检查主机状态。");
                }
            }
            finally
            {
                actionPending = false;
                Apply();
            }
        }

        private static WindowIcon CreateIcon()
        {
            using var logoStream = typeof(MainWindow).Assembly.GetManifestResourceStream("PiuLink.Mac.AppIcon")
                ?? throw new InvalidOperationException("The PiuLink app icon is missing.");
            using var logo = Bitmap.DecodeToWidth(logoStream, 36, BitmapInterpolationMode.HighQuality);
            using var bitmap = new RenderTargetBitmap(new PixelSize(36, 36), new Vector(192, 192));
            using (var drawing = bitmap.CreateDrawingContext())
            {
                var bounds = new Rect(bitmap.Size);
                using var roundedCorners = drawing.PushClip(new RoundedRect(bounds, 4));
                drawing.DrawImage(logo, bounds);
            }
            using var png = new MemoryStream();
            bitmap.Save(png);
            png.Position = 0;
            return new WindowIcon(png);
        }

        public void Dispose()
        {
            disposed = true;
            CancelDockAttention();
            if (icon is null) return;
            if (icons?.Remove(icon) != true) icon.Dispose();
            icon = null;
            icons = null;
        }

        private void CancelDockAttention()
        {
            if (dockAttention == 0) return;
            SendAppKitVoid(AppKitApplication(), sel_registerName("cancelUserAttentionRequest:"), dockAttention);
            dockAttention = 0;
        }

        private static nint AppKitApplication() =>
            SendAppKitObject(objc_getClass("NSApplication"), sel_registerName("sharedApplication"));

        private const string ObjC = "/usr/lib/libobjc.A.dylib";
        private const int NSInformationalRequest = 10;
        [DllImport(ObjC)] private static extern nint objc_getClass(string name);
        [DllImport(ObjC)] private static extern nint sel_registerName(string name);
        [DllImport(ObjC, EntryPoint = "objc_msgSend")]
        private static extern nint SendAppKitObject(nint receiver, nint selector);
        [DllImport(ObjC, EntryPoint = "objc_msgSend")]
        private static extern nint SendAppKitInteger(nint receiver, nint selector, nint value);
        [DllImport(ObjC, EntryPoint = "objc_msgSend")]
        private static extern void SendAppKitVoid(nint receiver, nint selector, nint value);
    }
}
