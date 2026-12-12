using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Platform.Storage;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private enum MacHostPermission { ScreenRecording, Accessibility }

    private static string? MacAppBundlePath()
    {
        string path = Path.GetFullPath(Path.Combine(DesktopPlatform.MacHelpers, "..", ".."));
        return Path.GetExtension(path).Equals(".app", StringComparison.OrdinalIgnoreCase) &&
            File.Exists(Path.Combine(path, "Contents", "Info.plist")) ? path : null;
    }

    private async Task<Window?> ShowMacPermissionGuideAsync(string path, MacHostPermission permission)
    {
        var appUri = new Uri(path);
        IStorageItem? app = await StorageProvider.TryGetFolderFromPathAsync(appUri);
        app ??= await StorageProvider.TryGetFileFromPathAsync(appUri);
        if (closed)
        {
            app?.Dispose();
            return null;
        }

        var icon = new Border
        {
            Background = HostMattePrimary, CornerRadius = new CornerRadius(12), Width = 45, Height = 45,
            HorizontalAlignment = HorizontalAlignment.Center,
        };
        var mark = WorkspaceMarkIcon(24);
        mark.Stroke = Brushes.White;
        icon.Child = mark;
        var tile = new Border
        {
            Background = HostBrush("#E6FFFFFF"), BorderBrush = HostMatteLine, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(14), Padding = new Thickness(14, 11),
            HorizontalAlignment = HorizontalAlignment.Center,
            Cursor = app is null ? null : new Cursor(StandardCursorType.Hand),
            Child = new StackPanel { Spacing = 6, Children =
            {
                icon, new TextBlock { Text = "PiuLink", FontWeight = FontWeight.SemiBold, HorizontalAlignment = HorizontalAlignment.Center },
            } },
        };
        bool isScreen = permission == MacHostPermission.ScreenRecording;
        string pane = isScreen ? "录屏与系统录音" : "辅助功能";
        AutomationProperties.SetName(tile, $"拖动 PiuLink 到{pane}列表");
        var guide = new Window
        {
            Title = isScreen ? "允许录屏" : "允许远程键鼠", Width = 305, SizeToContent = SizeToContent.Height,
            Topmost = true, CanResize = false, ShowInTaskbar = false, ShowActivated = false,
            WindowStartupLocation = WindowStartupLocation.Manual,
        };
        if (Screens.ScreenFromWindow(this) is { } screen)
        {
            guide.Position = new PixelPoint(screen.WorkingArea.X + (int)(22 * screen.Scaling),
                screen.WorkingArea.Bottom - (int)(300 * screen.Scaling));
        }
        var done = new Button { Content = "关闭", HorizontalAlignment = HorizontalAlignment.Right };
        done.Click += (_, _) => guide.Close();
        var fallback = HostHint("也可以用列表下方的「＋」添加 PiuLink。");
        fallback.IsVisible = app is not null;
        guide.Content = new StackPanel
        {
            Spacing = 12, Margin = new Thickness(18),
            Children =
            {
                HostHint(app is not null
                    ? $"把下面的 PiuLink 拖到「{pane}」列表，然后打开它的开关。"
                    : $"在「{pane}」列表点「＋」，选择 PiuLink 并打开开关。"),
                tile, fallback,
                done,
            },
        };

        if (app is not null)
        {
            Point? dragOrigin = null;
            tile.PointerPressed += (_, args) =>
            {
                if (args.GetCurrentPoint(tile).Properties.IsLeftButtonPressed)
                {
                    dragOrigin = args.GetPosition(tile);
                    args.Pointer.Capture(tile);
                }
            };
            tile.PointerReleased += (_, args) => args.Pointer.Capture(null);
            tile.PointerCaptureLost += (_, _) => dragOrigin = null;
            tile.PointerMoved += async (_, args) =>
            {
                if (dragOrigin is not { } origin || !args.GetCurrentPoint(tile).Properties.IsLeftButtonPressed) return;
                var offset = args.GetPosition(tile) - origin;
                if (Math.Abs(offset.X) < 4 && Math.Abs(offset.Y) < 4) return;
                dragOrigin = null;
                args.Pointer.Capture(null);
                var data = new DataTransfer();
                data.Add(DataTransferItem.CreateFile(app));
                try { await DragDrop.DoDragDropAsync(args, data, DragDropEffects.Copy); }
                catch (InvalidOperationException)
                {
                    fallback.Text = "拖动暂不可用，请点列表下方的「＋」添加 PiuLink。";
                }
            };
            guide.Closed += (_, _) => app.Dispose();
        }
        guide.Show(this);
        return guide;
    }
}
