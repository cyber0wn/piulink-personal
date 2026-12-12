using System.Windows;
using System.Windows.Input;
using PiuLink.Desktop;
using PiuLink.Host.Services;
using Brush = System.Windows.Media.Brush;
using Forms = System.Windows.Forms;
using Point = System.Windows.Point;

namespace PiuLink.Host;

public partial class TrayFlyoutWindow : Window
{
    private readonly MainWindow _host;
    private bool _allowClose;
    internal DateTime LastDeactivatedUtc { get; private set; } = DateTime.MinValue;

    public TrayFlyoutWindow(MainWindow host)
    {
        _host = host;
        InitializeComponent();
        FluidWindowMotion.Attach(this, RootCard, new Point(0.85, 1.0));
        var version = typeof(MainWindow).Assembly.GetName().Version?.ToString(3) ?? "0.0.0";
        TrayVersionText.Text = $"PiuLink Host · v{version}";

        Deactivated += (_, _) =>
        {
            if (!_allowClose && IsVisible)
            {
                LastDeactivatedUtc = DateTime.UtcNow;
                Hide();
            }
        };
        PreviewKeyDown += (_, e) =>
        {
            if (e.Key == Key.Escape)
            {
                e.Handled = true;
                Hide();
            }
        };
        Closing += (_, e) =>
        {
            if (!_allowClose)
            {
                e.Cancel = true;
                Hide();
            }
        };
    }

    public void ForceClose()
    {
        _allowClose = true;
        Close();
    }

    public void ShowNearTray()
    {
        var wasHidden = !IsVisible;
        RefreshFromHost();
        if (wasHidden)
        {
            Left = -10000;
            Top = -10000;
            Show();
        }

        UpdateLayout();
        PositionNearCursor();
        if (wasHidden)
        {
            FluidWindowMotion.Replay(this, RootCard);
        }
        Activate();
    }

    public void RefreshFromHost()
    {
        var (title, ready, streaming, subStatus, inviteActive) = _host.GetTraySummary();
        TrayTitleText.Text = title;
        TraySubStatusText.Text = subStatus;
        TrayStatusDot.Background = (Brush)FindResource(streaming || ready ? "SuccessBrush" : "WarningBrush");
        TrayLiveStreamCard.Visibility = streaming ? Visibility.Visible : Visibility.Collapsed;
        TrayInviteLabel.Text = inviteActive ? "复制连接邀请" : "开启并复制连接邀请";

        TrayAutoStartCheckBox.IsChecked = StartupService.IsEnabled;
        TraySilentStartCheckBox.IsChecked = HostPreferences.StartSilently;
        TraySilentStartCheckBox.IsEnabled = TrayAutoStartCheckBox.IsChecked == true;
    }

    private void PositionNearCursor()
    {
        var cursorPx = Forms.Control.MousePosition;
        var screen = Forms.Screen.FromPoint(cursorPx);
        var workPx = screen.WorkingArea;

        double scaleX = 1.0, scaleY = 1.0;
        if (PresentationSource.FromVisual(this)?.CompositionTarget is { } target)
        {
            scaleX = target.TransformToDevice.M11;
            scaleY = target.TransformToDevice.M22;
        }

        var cursorX = cursorPx.X / scaleX;
        var cursorY = cursorPx.Y / scaleY;
        var workLeft = workPx.Left / scaleX;
        var workTop = workPx.Top / scaleY;
        var workRight = workPx.Right / scaleX;
        var workBottom = workPx.Bottom / scaleY;

        var width = ActualWidth > 10 ? ActualWidth : Width;
        var height = ActualHeight > 10 ? ActualHeight : 340;

        var targetLeft = Math.Clamp(cursorX - width / 2.0, workLeft + 8, Math.Max(workLeft + 8, workRight - width - 8));
        var targetTop = cursorY > (workTop + workBottom) / 2.0
            ? Math.Max(workTop + 8, Math.Min(cursorY - height - 6, workBottom - height - 8))
            : Math.Min(workBottom - height - 8, Math.Max(workTop + 8, cursorY + 8));

        Left = targetLeft;
        Top = targetTop;
    }

    private void OpenMain_Click(object sender, RoutedEventArgs e)
    {
        Hide();
        _host.ShowFromTray();
    }

    private async void DisconnectStream_Click(object sender, RoutedEventArgs e)
    {
        Hide();
        try { await _host.DisconnectActiveOrRetainedSessionAsync(confirmWhenStreaming: true); } catch { }
    }

    private async void CopyInvite_Click(object sender, RoutedEventArgs e)
    {
        Hide();
        try { await _host.CopyOrStartInviteFromTrayAsync(); } catch { }
    }

    private void SendFiles_Click(object sender, RoutedEventArgs e)
    {
        Hide();
        _host.SendFilesToPhone();
    }

    private void RepairDesktop_Click(object sender, RoutedEventArgs e)
    {
        Hide();
        _host.ShowHostWindowFromTray();
        _host.DisplaysNavButton.IsChecked = true;
    }

    private void OpenLogs_Click(object sender, RoutedEventArgs e)
    {
        Hide();
        _host.ShowHostWindowFromTray();
        _host.DiagnosticsNavButton.IsChecked = true;
    }

    private void OpenPreferences_Click(object sender, RoutedEventArgs e)
    {
        Hide();
        _host.ShowHostWindowFromTray();
        _host.DiagnosticsNavButton.IsChecked = true;
    }

    private void TrayAutoStart_Click(object sender, RoutedEventArgs e)
    {
        _host.SetAutoStartFromTray(TrayAutoStartCheckBox.IsChecked == true);
        RefreshFromHost();
    }

    private void TraySilentStart_Click(object sender, RoutedEventArgs e)
    {
        _host.SetStartSilentlyFromTray(TraySilentStartCheckBox.IsChecked == true);
        RefreshFromHost();
    }

    private void ExitHost_Click(object sender, RoutedEventArgs e)
    {
        _allowClose = true;
        Hide();
        _host.RequestExit();
    }
}
