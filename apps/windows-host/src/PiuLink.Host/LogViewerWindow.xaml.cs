using System.Diagnostics;
using System.IO;
using System.Windows;
using PiuLink.Desktop;
using PiuLink.Host.Localization;
using PiuLink.Host.Core.Diagnostics;

namespace PiuLink.Host;

public partial class LogViewerWindow : Window
{
    private readonly LocalLog _log;
    public LogViewerWindow(LocalLog log)
    {
        _log = log;
        InitializeComponent();
        FluidWindowMotion.Attach(this, RootCard);
        Refresh();
    }
    private void Refresh() { var text = _log.ReadAll(); LogText.Text = string.IsNullOrWhiteSpace(text) ? "No logs have been recorded yet." : text; }
    private void Refresh_Click(object sender, RoutedEventArgs e)
    {
        LogStatus.Visibility = Visibility.Collapsed;
        Refresh();
    }
    private async void Copy_Click(object sender, RoutedEventArgs e)
    {
        var result = await DesktopClipboard.CopyAsync(Window.GetWindow(LogText) ?? this, LogText.Text);
        if (result != CopyResult.Canceled)
            ShowStatus(LocalizationService.Instance.TranslateLiteral(
                result == CopyResult.Copied ? "Copied" : "Copy failed. Retry"));
    }
    private void Upload_Click(object sender, RoutedEventArgs e) =>
        PiuLink.Diagnostics.DiagnosticUploadDialog.ShowFor(Window.GetWindow(LogText) ?? this);

    private void OpenFolder_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            Directory.CreateDirectory(_log.DirectoryPath);
            Process.Start(new ProcessStartInfo(_log.DirectoryPath) { UseShellExecute = true });
        }
        catch (Exception error) { ShowStatus(error.Message); }
    }

    private async void Clear_Click(object sender, RoutedEventArgs e)
    {
        var locale = LocalizationService.Instance;
        if (DesktopDialog.Show(Window.GetWindow(LogText) ?? this,
            locale.TranslateLiteral("This permanently deletes the Host logs stored on this PC."),
            locale.TranslateLiteral("Clear Host logs?"), MessageBoxButton.OKCancel, MessageBoxImage.Warning,
            MessageBoxResult.Cancel, primaryLabel: locale.TranslateLiteral("Clear logs")) != MessageBoxResult.OK) return;
        try
        {
            _log.Clear();
            await _log.WriteAsync("Logs cleared by user.");
            Refresh();
            ShowStatus(locale.TranslateLiteral("Logs cleared by user."));
        }
        catch (Exception error) { ShowStatus(error.Message); }
    }

    private void ShowStatus(string message)
    {
        LogStatus.Text = message;
        LogStatus.Visibility = Visibility.Visible;
    }
}
