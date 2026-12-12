using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Layout;
using Avalonia.Media;
using Path = Avalonia.Controls.Shapes.Path;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private static readonly IBrush HostRail = HostBrush("#99EEF4F3");
    private static readonly IBrush HostDivider = HostBrush("#26324E58");
    private static readonly IBrush HostControl = HostBrush("#DCE9E7");
    private static readonly IBrush HostMuted = HostBrush("#52646C");
    private static readonly IBrush HostText = HostBrush("#24323A");
    private static readonly IBrush HostOnline = HostBrush("#42735D");
    private const string WorkspaceMarkPath = "M8.75,6.84 L5.94,5.2 C4.77,4.51 3.63,5.35 3.63,6.68 V13.32 C3.63,14.65 4.77,15.49 5.94,14.8 L8.75,13.16 Z " +
        "M11.25,6.84 L14.06,5.2 C15.23,4.51 16.37,5.35 16.37,6.68 V13.32 C16.37,14.65 15.23,15.49 14.06,14.8 L11.25,13.16 Z M8.75,10 H11.25";

    private static IBrush HostBrush(string color) => new SolidColorBrush(Color.Parse(color));

    private static Path HostNavigationIcon(string geometry, double size = 17) => new()
    {
        Data = Geometry.Parse(geometry),
        Width = size,
        Height = size,
        Stretch = Stretch.Uniform,
        Stroke = HostText,
        StrokeThickness = 1.45,
        VerticalAlignment = VerticalAlignment.Center,
        HorizontalAlignment = HorizontalAlignment.Center,
    };

    private static Control HostOverview(Control controls, Control qr, Control inviteActions, Control inviteOptions)
    {
        qr.HorizontalAlignment = HorizontalAlignment.Right;
        qr.VerticalAlignment = VerticalAlignment.Center;
        var summary = new StackPanel
        {
            Spacing = 10, VerticalAlignment = VerticalAlignment.Center,
            Children = { controls, inviteActions },
        };
        var contents = new MacBentoPanel([], twoColumnWidth: 635, leftRatio: 0.75)
        {
            Children = { summary, qr },
        };
        return new Border
        {
            Background = HostMatteGradient("#F0FFFFFF", "#E6F6FAF9", 0.55, "#DCF0F5F4"),
            BorderBrush = HostMatteRim, BorderThickness = new Thickness(1), CornerRadius = new CornerRadius(22),
            Padding = new Thickness(22, 20),
            Child = new StackPanel { Spacing = 12, Children = { contents, inviteOptions } },
        };
    }

    private static TextBlock HostGroupHeader(string text) => new()
    {
        Text = text,
        FontSize = 12,
        FontWeight = FontWeight.SemiBold,
        Foreground = HostMuted,
        Margin = new Thickness(4, 0, 0, 0),
    };

    private static Border HostCard(string title, params Control[] content)
    {
        var stack = new StackPanel
        {
            Spacing = 8,
            Children = { new TextBlock { Text = title, FontSize = 15, FontWeight = FontWeight.SemiBold } },
        };
        stack.Children.AddRange(content);
        return new Border
        {
            Classes = { "card", "host-detail" }, Child = stack,
        };
    }

    private static Border HostStatusPill(Control child) => new()
    {
        Padding = new Thickness(10, 4),
        Background = HostControl,
        BorderBrush = HostBrush("#ADFFFFFF"),
        BorderThickness = new Thickness(1),
        CornerRadius = new CornerRadius(12),
        Child = child,
    };

    private static Control HostPairedDeviceRow(MacHostDevice device, Func<MacHostDevice, Task> toggle,
        Func<MacHostDevice, Task> revoke)
    {
        var icon = new Border
        {
            Width = 32, Height = 32, CornerRadius = new CornerRadius(10),
            Background = HostBrush("#D5EBF4F2"), VerticalAlignment = VerticalAlignment.Center,
            Child = HostNavigationIcon("M3,4 H15 V13 H3 Z M11,16 H17 V8 H15"),
        };
        DockPanel.SetDock(icon, Dock.Left);
        var toggleButton = new Button { Content = device.Enabled ? "停用设备" : "启用设备", Classes = { "host-compact" } };
        var revokeButton = new Button { Content = "撤销配对", Classes = { "host-compact" } };
        AutomationProperties.SetName(toggleButton, $"{toggleButton.Content} {device.DisplayName}");
        AutomationProperties.SetName(revokeButton, $"撤销 {device.DisplayName} 的配对");
        toggleButton.Click += async (_, _) => await toggle(device);
        revokeButton.Click += async (_, _) => await revoke(device);
        var actions = Flow(toggleButton, revokeButton);
        DockPanel.SetDock(actions, Dock.Bottom);
        var identity = new StackPanel
        {
            Margin = new Thickness(10, 0, 0, 0), Spacing = 3, VerticalAlignment = VerticalAlignment.Center,
            Children =
            {
                new TextBlock { Text = device.DisplayName, TextWrapping = TextWrapping.Wrap, FontWeight = FontWeight.SemiBold },
                new TextBlock { Text = device.Enabled ? "已授权" : "已停用", FontSize = 11.5,
                    Foreground = device.Enabled ? HostOnline : HostMuted },
            },
        };
        return new Border
        {
            Background = HostBrush("#BFF8FBFA"), BorderBrush = HostBrush("#8CFFFFFF"), BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(13), Padding = new Thickness(14, 10), Margin = new Thickness(0, 4),
            Child = new DockPanel { Children = { actions, icon, identity } },
        };
    }

    private static Path WorkspaceMarkIcon(double size)
    {
        // Same connected portal mark as PLRailMark on iOS, scaled to a 20-point viewbox.
        var portal = HostNavigationIcon(WorkspaceMarkPath, size);
        portal.StrokeLineCap = PenLineCap.Round;
        portal.StrokeJoin = PenLineJoin.Round;
        return portal;
    }

    private static StackPanel WorkspaceBrand(string role)
    {
        var portal = WorkspaceMarkIcon(17);
        var mark = new Border
        {
            Classes = { "workspace-mark" }, Width = 34, Height = 34, Child = portal,
        };
        return new StackPanel
        {
            Orientation = Orientation.Horizontal, Spacing = 10,
            Classes = { "workspace-brand" },
            Children =
            {
                mark,
                new StackPanel
                {
                    VerticalAlignment = VerticalAlignment.Center,
                    Children =
                    {
                        new TextBlock { Text = "PiuLink", FontSize = 15.5, FontWeight = FontWeight.SemiBold },
                        new TextBlock { Text = role, FontSize = 11.5, Foreground = HostMuted },
                    },
                },
            },
        };
    }

    private (Control View, StackPanel Navigation, ContentControl Content, TextBlock Title, TextBlock Subtitle,
        ScrollViewer Scroll, Button Refresh) CreateHostWorkspace()
    {
        var navigation = new StackPanel { Margin = new Thickness(10, 0) };
        var brand = WorkspaceBrand("主机端");
        brand.Classes.Remove("workspace-brand");
        brand.Margin = new Thickness(18, 16, 14, 14);
        DockPanel.SetDock(brand, Dock.Top);
        var sidebar = new Border
        {
            Background = HostRail, BorderBrush = HostDivider, BorderThickness = new Thickness(0, 1, 1, 0),
            Child = new DockPanel { Children = { brand, new ScrollViewer { Content = navigation } } },
        };

        var title = new TextBlock { FontSize = 22, LineHeight = 28, FontWeight = FontWeight.SemiBold, Foreground = HostText };
        var subtitle = new TextBlock { FontSize = 12.5, Foreground = HostMuted, TextWrapping = TextWrapping.Wrap };
        var refresh = new Button { Content = HostNavigationIcon("M16,6 A7,7 0 1 0 17,12 M16,2 V7 H11", 15),
            Classes = { "window-header-action" }, Width = 36, Height = 36, Padding = new Thickness(0),
            HorizontalContentAlignment = HorizontalAlignment.Center };
        AutomationProperties.SetName(refresh, "刷新状态");
        ToolTip.SetTip(refresh, "刷新状态");
        DockPanel.SetDock(refresh, Dock.Right);
        var heading = new DockPanel
        {
            Margin = new Thickness(26, 14, 24, 14),
            Children = { refresh, new StackPanel { Spacing = 2, Margin = new Thickness(0, 0, 14, 0), Children = { title, subtitle } } },
        };
        DockPanel.SetDock(heading, Dock.Top);
        var content = new ContentControl { HorizontalContentAlignment = HorizontalAlignment.Stretch };
        var scroll = new ScrollViewer { Content = content, Margin = new Thickness(26, 0, 24, 18),
            HorizontalScrollBarVisibility = Avalonia.Controls.Primitives.ScrollBarVisibility.Disabled };
        var viewport = new Border
        {
            BorderBrush = HostDivider, BorderThickness = new Thickness(0, 1, 0, 0), Background = HostBrush("#38FFFFFF"),
            Child = new DockPanel { Children = { heading, scroll } },
        };
        var workspace = new Grid
        {
            Name = "HostConsoleStage", ColumnDefinitions = new ColumnDefinitions("196,*"),
            Children = { sidebar, viewport },
        };
        Grid.SetColumn(viewport, 1);
        return (workspace, navigation, content, title, subtitle, scroll, refresh);
    }

    private async Task<bool> ConfirmHostActionAsync(string title, string message, string action)
    {
        var dialog = new Window
        {
            Title = title, Width = 440, SizeToContent = SizeToContent.Height, CanResize = false,
            WindowStartupLocation = WindowStartupLocation.CenterOwner,
        };
        var cancel = ClientButton("取消", () => dialog.Close(false));
        cancel.IsCancel = cancel.IsDefault = true;
        var proceed = ClientButton(action, () => dialog.Close(true), primary: true);
        dialog.Opened += (_, _) => cancel.Focus();
        dialog.Content = new Border
        {
            Classes = { "matte-dialog" },
            Child = new StackPanel
            {
                Spacing = 14,
                Children =
                {
                    new TextBlock { Text = title, Classes = { "dialog-title" } },
                    HostHint(message), Flow(cancel, proceed)
                }
            }
        };
        return await ShowMatteDialogAsync<bool>(dialog, radius: 28);
    }

    private async Task ShowHostMattePageAsync(string title, ContentControl slot, double width, Action<Window> onOpened)
    {
        if (closed || slot.Content is not Control page) return;
        var dialog = new Window
        {
            Title = title, Width = width, SizeToContent = SizeToContent.Height, CanResize = false,
            MaxHeight = Math.Max(350, ClientSize.Height - 60), WindowStartupLocation = WindowStartupLocation.CenterOwner,
        };
        var done = HostMatteButton("关闭");
        done.IsCancel = true;
        done.Click += (_, _) => dialog.Close();
        DockPanel.SetDock(done, Dock.Right);
        var heading = new DockPanel
        {
            Children =
            {
                done, new TextBlock { Text = title, Classes = { "dialog-title" }, VerticalAlignment = VerticalAlignment.Center },
            },
        };
        var body = new ContentControl { HorizontalContentAlignment = HorizontalAlignment.Stretch };
        dialog.Content = new Border
        {
            Classes = { "matte-dialog" },
            Child = new ScrollViewer
            {
                HorizontalScrollBarVisibility = Avalonia.Controls.Primitives.ScrollBarVisibility.Disabled,
                Content = new StackPanel { Spacing = 14, Children = { heading, body } },
            },
        };
        slot.Content = null;
        body.Content = page;
        onOpened(dialog);
        try { await ShowMatteDialogAsync(dialog, radius: 28); }
        finally
        {
            body.Content = null;
            slot.Content = page;
        }
    }
}
