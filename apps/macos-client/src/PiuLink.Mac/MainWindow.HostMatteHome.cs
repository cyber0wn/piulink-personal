using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Controls.Presenters;
using Avalonia.Controls.Primitives;
using Avalonia.Controls.Templates;
using Avalonia.Data;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using Avalonia.Styling;
using Avalonia.VisualTree;
using SkiaSharp;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private static readonly IBrush HostMatteRim = HostBrush("#EEFFFFFF");
    private static readonly IBrush HostMatteLine = HostBrush("#26324E58");
    private static readonly IBrush HostMatteSubtle = HostBrush("#6D7F87");
    private static readonly IBrush HostMattePrimary = HostBrush("#3D5964");
    private static readonly IBrush HostMatteSuccess = HostBrush("#2E7D5B");
    private const string HostScreenIcon = "M2,3 H16 V13 H2 Z M9,13 V17 M5,17 H13";
    private const string HostConsoleIcon = "M2,4 H18 V16 H2 Z M5,7 L8,10 L5,13 M10,13 H15";
    private const string HostQrIcon = "M2,2 H8 V8 H2 Z M12,2 H18 V8 H12 Z M2,12 H8 V18 H2 Z M12,12 H15 V15 H18 V18 H12 Z";
    private const string HostCopyIcon = "M6,6 H17 V17 H6 Z M3,14 V3 H14";
    private const string HostLinkIcon = "M8,6 L10,4 A4,4 0 0 1 16,10 L13,13 M12,14 L10,16 A4,4 0 0 1 4,10 L7,7 M7,13 L13,7";

    private sealed record HostMatteHome(ScrollViewer View, TextBlock Readiness, Border ReadinessDot,
        TextBlock Hint, Button Start, Button Generate, TextBlock GenerateText, Button ShowQr,
        Button Revoke, Border Session, Button Disconnect, Border PairingPill, Button Pairing, TextBlock PairingText,
        StackPanel Permissions, TextBlock PermissionGuide, Button ScreenAccess, Button InputAccess, Button RecheckAccess);

    private static readonly FuncControlTemplate<Button> HostMatteButtonTemplate = new((owner, scope) =>
    {
        var content = new ContentPresenter { Name = "PART_ContentPresenter" };
        content.RegisterInNameScope(scope);
        content.Bind(ContentPresenter.ContentProperty, owner.GetObservable(ContentControl.ContentProperty), BindingPriority.Template);
        content.Bind(ContentPresenter.BackgroundProperty, owner.GetObservable(TemplatedControl.BackgroundProperty), BindingPriority.Template);
        content.Bind(ContentPresenter.BorderBrushProperty, owner.GetObservable(TemplatedControl.BorderBrushProperty), BindingPriority.Template);
        content.Bind(ContentPresenter.BorderThicknessProperty, owner.GetObservable(TemplatedControl.BorderThicknessProperty), BindingPriority.Template);
        content.Bind(ContentPresenter.CornerRadiusProperty, owner.GetObservable(TemplatedControl.CornerRadiusProperty), BindingPriority.Template);
        content.Bind(ContentPresenter.PaddingProperty, owner.GetObservable(TemplatedControl.PaddingProperty), BindingPriority.Template);
        content.Bind(ContentPresenter.HorizontalContentAlignmentProperty,
            owner.GetObservable(ContentControl.HorizontalContentAlignmentProperty), BindingPriority.Template);
        content.VerticalContentAlignment = VerticalAlignment.Center;
        return content;
    });

    private static Button HostMatteButton(string label, string? icon = null, bool primary = false, bool plain = false)
    {
        var foreground = primary ? Brushes.White : HostText;
        var button = new Button
        {
            Content = label, Template = HostMatteButtonTemplate, FontSize = 12.5,
            Foreground = foreground, Background = primary ? HostMattePrimary : plain ? Brushes.Transparent : HostBrush("#E6FFFFFF"),
            BorderBrush = primary || plain ? Brushes.Transparent : HostMatteLine,
            BorderThickness = new Thickness(primary ? 0 : 1), CornerRadius = new CornerRadius(10),
            HorizontalContentAlignment = HorizontalAlignment.Center, Padding = new Thickness(12, 4),
            HorizontalAlignment = HorizontalAlignment.Stretch, VerticalAlignment = VerticalAlignment.Center,
        };
        button.Styles.Add(new Style(x => x.OfType<Button>().Class(":pointerover").Template().OfType<ContentPresenter>())
        {
            Setters = { new Setter(ContentPresenter.BackgroundProperty, HostBrush(primary ? "#314953" : "#143D5964")) },
        });
        button.Styles.Add(new Style(x => x.OfType<Button>().Class(":pressed").Template().OfType<ContentPresenter>())
        {
            Setters = { new Setter(ContentPresenter.BackgroundProperty, HostBrush(primary ? "#293F47" : "#223D5964")) },
        });
        button.Styles.Add(new Style(x => x.OfType<Button>().Class(":disabled").Template().OfType<ContentPresenter>())
        {
            Setters = { new Setter(Visual.OpacityProperty, 0.53) },
        });
        if (icon is not null)
        {
            var glyph = HostNavigationIcon(icon, 13);
            glyph.Stroke = primary ? Brushes.White : HostMattePrimary;
            button.Content = new StackPanel
            {
                Orientation = Orientation.Horizontal, Spacing = 7,
                Children = { glyph, new TextBlock { Text = label, Foreground = foreground, VerticalAlignment = VerticalAlignment.Center } },
            };
        }
        AutomationProperties.SetName(button, label);
        return button;
    }

    private static Button HostMatteAction(string name, string icon, Action open)
    {
        var button = HostMatteButton(name, plain: true);
        button.FontSize = 13.5;
        button.BorderThickness = new Thickness(0);
        button.CornerRadius = new CornerRadius(12);
        button.Padding = new Thickness(10, 10);
        button.MinHeight = 40;
        button.HorizontalContentAlignment = HorizontalAlignment.Stretch;
        var glyph = HostNavigationIcon(icon, 15);
        glyph.Stroke = HostMuted;
        glyph.HorizontalAlignment = HorizontalAlignment.Left;
        var chevron = HostNavigationIcon("M6,3 L13,10 L6,17", 11);
        chevron.Stroke = HostMatteSubtle;
        var label = new TextBlock
        {
            Text = name, FontWeight = FontWeight.Medium, Foreground = HostText, VerticalAlignment = VerticalAlignment.Center,
        };
        var grid = new Grid { ColumnDefinitions = new ColumnDefinitions("26,*,Auto"), Children = { glyph, label, chevron } };
        Grid.SetColumn(label, 1);
        Grid.SetColumn(chevron, 2);
        button.Content = grid;
        button.Click += (_, _) => open();
        return button;
    }

    private static IBrush HostMatteGradient(string first, string middle, double offset, string last) => new LinearGradientBrush
    {
        StartPoint = new RelativePoint(0, 0, RelativeUnit.Relative),
        EndPoint = new RelativePoint(1, 1, RelativeUnit.Relative),
        GradientStops = { new GradientStop(Color.Parse(first), 0), new GradientStop(Color.Parse(middle), offset), new GradientStop(Color.Parse(last), 1) },
    };

    private sealed class HostMatteBackdrop : Control
    {
        private Bitmap? image;
        private PixelSize imageSize;

        public HostMatteBackdrop()
        {
            IsHitTestVisible = false;
            Classes.Add("host-matte-backdrop");
            Styles.Add(new Style(x => x.OfType<Window>().Class("matte-solid").Descendant().OfType<HostMatteBackdrop>())
            {
                Setters = { new Setter(IsVisibleProperty, false) },
            });
        }

        protected override void OnDetachedFromVisualTree(VisualTreeAttachmentEventArgs e)
        {
            base.OnDetachedFromVisualTree(e);
            image?.Dispose();
            image = null;
        }

        public override void Render(DrawingContext context)
        {
            if (Bounds.Width <= 0 || Bounds.Height <= 0) return;
            var size = new PixelSize((int)Math.Ceiling(Bounds.Width / 2), (int)Math.Ceiling(Bounds.Height / 2));
            if (image is null || imageSize != size)
            {
                image?.Dispose();
                image = RenderMaterial(size);
                imageSize = size;
            }
            context.DrawImage(image, new Rect(Bounds.Size));
        }

        private static Bitmap RenderMaterial(PixelSize size)
        {
            // Render the soft folds at half scale so live and off-screen rendering use the same blur.
            const int pad = 70;
            using var surface = SKSurface.Create(new SKImageInfo(size.Width + 2 * pad, size.Height + 2 * pad));
            var canvas = surface.Canvas;
            canvas.Clear(SKColor.Parse("#DCE5E7"));
            using var filter = SKImageFilter.CreateBlur(22, 22);
            using var layer = new SKPaint { ImageFilter = filter };
            canvas.SaveLayer(layer);
            canvas.Translate(pad, pad);
            canvas.Scale(0.5f);
            float width = 2 * size.Width;
            float height = 2 * size.Height;
            DrawFold(canvas, SKRect.Create(-240, -180, 780, 640), -22, "#385B66", "#547680", 0.52f, "#AFC6CC");
            DrawFold(canvas, SKRect.Create(width - 560, -160, 740, 560), 16, "#EDE9E2", "#F6F3ED", 0.55f, "#C4C3BA");
            DrawFold(canvas, SKRect.Create(width - 660, height - 320, 820, 540), -14, "#C1B5A7", "#E4DCD0", 0.52f, "#F4EEE6");
            canvas.Restore();
            canvas.DrawColor(new SKColor(247, 250, 248, 140), SKBlendMode.SrcOver);
            using var snapshot = surface.Snapshot();
            using var crop = snapshot.Subset(SKRectI.Create(pad, pad, size.Width, size.Height));
            using var png = crop.Encode(SKEncodedImageFormat.Png, 100);
            using var stream = png.AsStream();
            return new Bitmap(stream);
        }

        private static void DrawFold(SKCanvas canvas, SKRect rect, float angle, string first, string middle, float offset, string last)
        {
            using var shader = SKShader.CreateLinearGradient(new SKPoint(rect.Left, rect.Top), new SKPoint(rect.Right, rect.Bottom),
                [SKColor.Parse(first), SKColor.Parse(middle), SKColor.Parse(last)], [0, offset, 1], SKShaderTileMode.Clamp);
            using var paint = new SKPaint { IsAntialias = true, Shader = shader };
            canvas.Save();
            canvas.RotateDegrees(angle, rect.MidX, rect.MidY);
            canvas.DrawOval(rect, paint);
            canvas.Restore();
        }
    }

    private Control CreateHostMatteShell(Control home, Control console, Action returnToClient, Action leaveConsole,
        out Action<bool> setConsole)
    {
        var brand = HostMatteButton("关于 PiuLink Host", plain: true);
        brand.Padding = new Thickness(0);
        brand.BorderThickness = new Thickness(0);
        var mark = WorkspaceMarkIcon(17);
        mark.Stroke = HostMattePrimary;
        brand.Content = new StackPanel
        {
            Orientation = Orientation.Horizontal, Spacing = 9,
            Children =
            {
                new Border { Background = HostBrush("#D9FFFFFF"), BorderBrush = HostMatteLine, BorderThickness = new Thickness(1),
                    Width = 28, Height = 28, CornerRadius = new CornerRadius(8), Child = mark },
                new TextBlock { Text = "PiuLink Host", FontSize = 13.5, FontWeight = FontWeight.SemiBold,
                    Foreground = HostText, VerticalAlignment = VerticalAlignment.Center },
            },
        };
        brand.Click += (_, _) => ShowCommunityAbout("PiuLink Host");

        var backHome = HostMatteButton("← 返回简洁主页");
        backHome.MinHeight = 27;
        backHome.FontSize = 12;
        backHome.Margin = new Thickness(14, 0, 0, 0);
        var backClient = HostMatteButton("返回连接");
        backClient.MinHeight = 27;
        backClient.Click += (_, _) => returnToClient();

        var left = new StackPanel { Orientation = Orientation.Horizontal, Children = { brand, backHome } };
        var header = new Grid
        {
            Height = 42, ColumnDefinitions = new ColumnDefinitions("*,Auto"), Margin = new Thickness(16, 0, 14, 0),
            Children = { left, backClient },
        };
        Grid.SetColumn(backClient, 1);
        DockPanel.SetDock(header, Dock.Top);
        var stage = new Panel { Children = { home, console } };
        void SwitchStage(bool advanced)
        {
            home.IsVisible = !advanced;
            console.IsVisible = backHome.IsVisible = advanced;
        }
        setConsole = SwitchStage;
        backHome.Click += (_, _) =>
        {
            leaveConsole();
            SwitchStage(false);
        };
        SwitchStage(false);
        return new Panel
        {
            Name = "HostMatteShell", ClipToBounds = true,
            Children = { new HostMatteBackdrop(), new DockPanel { Children = { header, stage } } },
        };
    }

    private HostMatteHome CreateHostMatteHome(Action openConsole)
    {
        var device = new TextBlock
        {
            Text = System.Net.Dns.GetHostName(), MaxWidth = 140, FontSize = 12, FontWeight = FontWeight.SemiBold,
            Foreground = HostText, TextTrimming = TextTrimming.CharacterEllipsis, VerticalAlignment = VerticalAlignment.Center,
        };
        var machine = new Border
        {
            Background = HostBrush("#EBFFFFFF"), BorderBrush = HostMatteLine, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(10), Padding = new Thickness(10, 4), VerticalAlignment = VerticalAlignment.Center,
            Child = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6, Children = { HostNavigationIcon(HostScreenIcon, 12), device } },
        };
        ToolTip.SetTip(machine, device.Text);
        var heading = new Grid
        {
            ColumnDefinitions = new ColumnDefinitions("*,Auto"), ColumnSpacing = 8,
            Children =
            {
                new TextBlock { Text = "让此电脑被连接", FontSize = 20, FontWeight = FontWeight.SemiBold,
                    VerticalAlignment = VerticalAlignment.Center, Foreground = HostText }, machine,
            },
        };
        Grid.SetColumn(machine, 1);

        var readinessDot = new Border
        {
            Width = 7.5, Height = 7.5, Background = HostMatteSubtle, CornerRadius = new CornerRadius(4),
            VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 8, 0),
        };
        var readiness = new TextBlock
        {
            Text = "正在检查被控服务与网络…", FontSize = 12.5, FontWeight = FontWeight.SemiBold,
            Foreground = HostText, TextTrimming = TextTrimming.CharacterEllipsis, VerticalAlignment = VerticalAlignment.Center,
        };
        AutomationProperties.SetLiveSetting(readiness, AutomationLiveSetting.Polite);
        var start = HostMatteButton("启动本机被控", primary: true);
        start.MinHeight = 40;
        start.FontWeight = FontWeight.SemiBold;
        start.Margin = new Thickness(0, 15, 0, 0);
        var status = new Grid { ColumnDefinitions = new ColumnDefinitions("Auto,*"), Children = { readinessDot, readiness } };
        Grid.SetColumn(readiness, 1);
        var readinessPill = new Border
        {
            Background = HostBrush("#B8EEF4F3"), BorderBrush = HostMatteLine, BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(12), Padding = new Thickness(12, 9), Margin = new Thickness(0, 14, 0, 0),
            Child = status,
        };
        var hint = new TextBlock
        {
            IsVisible = false, FontSize = 12.5, Foreground = HostMuted,
            TextWrapping = TextWrapping.Wrap, Margin = new Thickness(2, 9, 2, 0),
        };
        AutomationProperties.SetLiveSetting(hint, AutomationLiveSetting.Polite);
        var permissionGuide = new TextBlock
        {
            FontSize = 12.5, Foreground = HostMuted, TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(2, 0, 2, 2),
        };
        var screenAccess = HostMatteButton("设置屏幕录制", primary: true);
        var inputAccess = HostMatteButton("设置辅助功能", primary: true);
        var recheckAccess = HostMatteButton("重新检查权限");
        var permissions = new StackPanel
        {
            Name = "HostStartupPermissions", Spacing = 6, IsVisible = false, Margin = new Thickness(0, 9, 0, 0),
            Children = { permissionGuide, screenAccess, inputAccess, recheckAccess },
        };

        var disconnect = HostMatteButton("断开串流");
        disconnect.Foreground = HostBrush("#AE5550");
        DockPanel.SetDock(disconnect, Dock.Right);
        var session = new Border
        {
            IsVisible = false, Background = HostBrush("#E3F3EC"), BorderBrush = HostBrush("#4D2E7D5B"), BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(12), Padding = new Thickness(12, 8), Margin = new Thickness(0, 12, 0, 0),
            Child = new DockPanel
            {
                Children =
                {
                    disconnect, new TextBlock { Text = "正在被远程连接", FontSize = 12.5, FontWeight = FontWeight.SemiBold,
                        Foreground = HostMatteSuccess, VerticalAlignment = VerticalAlignment.Center },
                },
            },
        };
        var pairingText = new TextBlock
        {
            Text = "收到远程访问请求", FontSize = 12.5, FontWeight = FontWeight.SemiBold,
            Foreground = HostBrush("#A86820"), VerticalAlignment = VerticalAlignment.Center,
        };
        var pairing = HostMatteButton("处理授权请求", primary: true);
        DockPanel.SetDock(pairing, Dock.Right);
        var pairingPill = new Border
        {
            IsVisible = false, Background = HostBrush("#FBF0DF"), BorderBrush = HostBrush("#4DA86820"), BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(12), Padding = new Thickness(12, 9), Margin = new Thickness(0, 12, 0, 0),
            Child = new DockPanel { Children = { pairing, pairingText } },
        };
        var generate = HostMatteButton("生成 P2P 邀请", HostLinkIcon, primary: true);
        var generateText = (TextBlock)((StackPanel)generate.Content!).Children[1];
        generate.MinHeight = 40;
        generate.FontWeight = FontWeight.SemiBold;
        generate.Margin = new Thickness(0, 15, 0, 0);
        generate.IsVisible = false;
        var showQr = HostMatteButton("显示二维码", HostQrIcon);
        showQr.MinHeight = 35;
        showQr.IsVisible = false;
        var revoke = HostMatteButton("关闭邀请");
        revoke.IsVisible = false;
        revoke.Foreground = HostBrush("#AE5550");
        revoke.HorizontalAlignment = HorizontalAlignment.Left;
        var secondary = new StackPanel
        {
            Orientation = Orientation.Horizontal, Spacing = 8, Margin = new Thickness(0, 9, 0, 0),
            Children = { showQr, revoke },
        };
        secondary.Bind(IsVisibleProperty, showQr.GetObservable(IsVisibleProperty));
        var card = new Border
        {
            Name = "HostHomeCard", MaxWidth = 468, MinWidth = 0,
            VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(24, 10, 24, 26),
            Padding = new Thickness(24, 22, 24, 18), CornerRadius = new CornerRadius(24),
            Background = HostMatteGradient("#F0FFFFFF", "#E6F6FAF9", 0.55, "#DCF0F5F4"),
            BorderBrush = HostMatteRim, BorderThickness = new Thickness(1.2),
            BoxShadow = new BoxShadows(new BoxShadow { OffsetY = 8, Blur = 34, Color = Color.Parse("#29324E58") }),
            Child = new StackPanel
            {
                Children =
                {
                    heading, readinessPill, permissions, session, pairingPill, start, generate, secondary, hint,
                    new Border { Height = 1, Background = HostBrush("#1F324E58"), Margin = new Thickness(0, 16, 0, 6) },
                    HostMatteAction("高级控制台与诊断", HostConsoleIcon, openConsole),
                },
            },
        };
        var view = new ScrollViewer
        {
            Name = "HostMatteHome", HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            Content = new Grid { MinHeight = 520, Children = { card } },
        };
        return new HostMatteHome(view, readiness, readinessDot, hint, start, generate, generateText, showQr, revoke,
            session, disconnect, pairingPill, pairing, pairingText, permissions, permissionGuide, screenAccess, inputAccess, recheckAccess);
    }
}
