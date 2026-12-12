using System;
using System.Windows;

namespace PiuLink.Diagnostics;

public partial class DiagnosticUploadDialog : Window
{
    private bool _sending;
    private string? _receipt;

    private DiagnosticUploadDialog()
    {
        InitializeComponent();
        Description.MaxLength = DiagnosticUpload.MaxDescriptionLength;
        Description.TextChanged += (_, _) => UpdateCount();
        Loaded += (_, _) => Description.Focus();
        Closing += (_, args) => args.Cancel = _sending;
        UpdateCount();
    }

    internal static void ShowFor(Window owner)
    {
        var dialog = new DiagnosticUploadDialog { Owner = owner };
        if (dialog.ShowDialog() == true)
            System.Windows.MessageBox.Show(owner, "报告编号  " + dialog._receipt, "上传成功");
    }

    private void UpdateCount() =>
        Count.Text = $"{Description.Text.Length} / {DiagnosticUpload.MaxDescriptionLength}";

    private async void Submit_Click(object sender, RoutedEventArgs e)
    {
        if (_sending) return;
        _sending = true;
        Submit.IsEnabled = CancelUpload.IsEnabled = Description.IsEnabled = false;
        Submit.Content = "上传中…";
        UploadError.Visibility = Visibility.Collapsed;
        try
        {
            _receipt = await DiagnosticUpload.SendAsync(Description.Text);
        }
        catch (Exception error)
        {
            UploadError.Text = "上传失败。" + error.Message;
            UploadError.Visibility = Visibility.Visible;
        }
        finally
        {
            _sending = false;
            Submit.IsEnabled = CancelUpload.IsEnabled = Description.IsEnabled = true;
            Submit.Content = "上传";
        }
        if (_receipt != null) DialogResult = true;
    }
}
