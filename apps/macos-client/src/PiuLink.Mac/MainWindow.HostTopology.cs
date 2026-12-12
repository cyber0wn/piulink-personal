using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Layout;
using Avalonia.Media;

namespace PiuLink.Mac;

public partial class MainWindow
{
    internal static (Control View, Action<IReadOnlyList<MacHostDisplay>, MacHostSession?, IReadOnlySet<uint>> Update)
        CreateHostTopology()
    {
        const double mapWidth = 520;
        const double mapHeight = 160;
        const double inset = 12;
        var muted = new SolidColorBrush(Color.Parse("#52646C"));
        var edge = new SolidColorBrush(Color.Parse("#628084"));
        var activeEdge = new SolidColorBrush(Color.Parse("#36745F"));
        var virtualEdge = new SolidColorBrush(Color.Parse("#69599B"));
        var physicalFill = new SolidColorBrush(Color.Parse("#E6EFEE"));
        var virtualFill = new SolidColorBrush(Color.Parse("#EBE6F5"));
        var activeFill = new SolidColorBrush(Color.Parse("#CDE8DA"));
        var stage = new Canvas { Name = "HostTopologyCanvas", Width = mapWidth, Height = mapHeight, ClipToBounds = true };
        var empty = new TextBlock
        {
            Text = "未检测到活动显示器。",
            Foreground = muted,
            TextWrapping = TextWrapping.Wrap,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(16)
        };
        var preview = new Viewbox { Child = stage, StretchDirection = StretchDirection.DownOnly, IsVisible = false };
        var map = new Border
        {
            Name = "HostTopologyMap", Background = new SolidColorBrush(Color.Parse("#DAE7E5")),
            BorderBrush = new SolidColorBrush(Color.Parse("#ADFFFFFF")), BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(12), MinHeight = 104,
            Child = new Grid { Children = { preview, empty } }
        };
        AutomationProperties.SetName(map, "显示器排布");
        var captureStatus = new TextBlock { Foreground = muted, FontSize = 13, TextWrapping = TextWrapping.Wrap };
        AutomationProperties.SetAutomationId(captureStatus, "HostTopologyCaptureStatus");
        AutomationProperties.SetLiveSetting(captureStatus, AutomationLiveSetting.Polite);
        var outputs = new StackPanel { Spacing = 8 };
        var view = new StackPanel { Name = "HostTopology", Spacing = 10, Children = { map, outputs, captureStatus } };
        (MacHostDisplay Display, bool Virtual)[] previous = [];
        uint? previousTarget = null;
        bool previousStreaming = false;

        void Update(IReadOnlyList<MacHostDisplay> displays, MacHostSession? session, IReadOnlySet<uint> virtualIds)
        {
            var sorted = displays.Where(display => display.Id != 0 && display.Width > 0 && display.Height > 0 &&
                    double.IsFinite(display.X) && double.IsFinite(display.Y) &&
                    double.IsFinite(display.X + display.Width) && double.IsFinite(display.Y + display.Height))
                .DistinctBy(display => display.Id)
                .OrderByDescending(display => display.Main)
                .ThenBy(display => display.X)
                .ThenBy(display => display.Y)
                .ThenBy(display => display.Id)
                .Select(display => (Display: display, Virtual: virtualIds.Contains(display.Id)))
                .ToArray();
            var target = session?.DisplayId;
            bool selected = sorted.Any(output => output.Display.Id == target);
            bool streaming = session?.Phase == "streaming";
            var caption = session switch
            {
                null => "当前没有串流会话。",
                { DisplayId: null } => "正在确定采集目标…",
                _ when !selected => "会话的采集目标已不可用。",
                { Phase: "streaming", Width: > 0, Height: > 0, Fps: > 0 } =>
                    $"串流画面 {session.Width} × {session.Height} · {session.Fps} FPS",
                { Phase: "streaming" } => "串流进行中。",
                _ => "正在启动串流…"
            };
            if (captureStatus.Text != caption) captureStatus.Text = caption;
            if (previousTarget == target && previousStreaming == streaming && previous.SequenceEqual(sorted)) return;
            previous = sorted;
            previousTarget = target;
            previousStreaming = streaming;

            stage.Children.Clear();
            outputs.Children.Clear();
            bool hasDisplays = sorted.Length != 0;
            map.IsVisible = true;
            preview.IsVisible = hasDisplays;
            empty.IsVisible = !hasDisplays;
            if (!hasDisplays) return;

            double left = sorted.Min(output => output.Display.X);
            double top = sorted.Min(output => output.Display.Y);
            double width = sorted.Max(output => output.Display.X + output.Display.Width) - left;
            double height = sorted.Max(output => output.Display.Y + output.Display.Height) - top;
            bool drawMap = double.IsFinite(width) && double.IsFinite(height) && width > 0 && height > 0;
            double scale = drawMap ? Math.Min((mapWidth - 2 * inset) / width, (mapHeight - 2 * inset) / height) : 0;
            preview.IsVisible = drawMap && scale > 0;
            map.IsVisible = preview.IsVisible;

            int physicalIndex = 0;
            foreach (var (display, isVirtual) in sorted)
            {
                string name;
                if (isVirtual) name = $"#{physicalIndex + 1} {VirtualDisplayName(display.Id)}";
                else
                {
                    physicalIndex++;
                    name = display.Main ? $"#{physicalIndex} 主屏幕" : $"#{physicalIndex} 物理屏幕 {physicalIndex}";
                }
                bool isTarget = display.Id == target;
                var detail = $"{display.Width} × {display.Height}";
                string role = display.Main && isVirtual ? "主屏幕" : string.Empty;
                if (isTarget)
                {
                    var captureLabel = streaming ? "当前采集" : "准备采集";
                    role = role.Length == 0 ? captureLabel : $"{role} · {captureLabel}";
                }
                var marker = new Border
                {
                    Width = 7, Height = 7, CornerRadius = new CornerRadius(4),
                    VerticalAlignment = VerticalAlignment.Center,
                    Background = isTarget ? activeEdge : isVirtual ? virtualEdge : edge
                };
                var row = new Grid { ColumnDefinitions = new ColumnDefinitions("Auto,*,Auto"), ColumnSpacing = 10 };
                row.Children.Add(marker);
                var identity = new StackPanel
                {
                    Spacing = 2,
                    Children =
                    {
                        new TextBlock { Text = name, FontSize = 13, FontWeight = FontWeight.SemiBold, TextWrapping = TextWrapping.Wrap },
                        new TextBlock { Text = detail, FontSize = 12, Foreground = muted }
                    }
                };
                Grid.SetColumn(identity, 1);
                row.Children.Add(identity);
                if (role.Length != 0)
                {
                    var tag = new TextBlock
                    {
                        Text = role, FontSize = 12, Foreground = isTarget ? activeEdge : muted,
                        VerticalAlignment = VerticalAlignment.Center, TextWrapping = TextWrapping.Wrap
                    };
                    Grid.SetColumn(tag, 2);
                    row.Children.Add(tag);
                }
                var description = role.Length == 0 ? $"{name}，{detail}" : $"{name}，{detail}，{role}";
                AutomationProperties.SetName(row, description);
                AutomationProperties.SetAutomationId(row, $"HostTopologyDisplay_{display.Id}");
                outputs.Children.Add(row);

                if (!preview.IsVisible) continue;
                var tile = new Border
                {
                    Width = display.Width * scale, Height = display.Height * scale,
                    CornerRadius = new CornerRadius(7), ClipToBounds = true,
                    Background = isTarget ? activeFill : isVirtual ? virtualFill : physicalFill,
                    BorderBrush = isTarget ? activeEdge : isVirtual ? virtualEdge : edge,
                    BorderThickness = new Thickness(isTarget ? 2 : 1),
                    ZIndex = isTarget ? 2 : display.Main ? 1 : 0,
                    Child = new TextBlock
                    {
                        Text = name, FontSize = 13, FontWeight = FontWeight.SemiBold, TextTrimming = TextTrimming.CharacterEllipsis,
                        HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center,
                        Margin = new Thickness(5, 0)
                    }
                };
                ToolTip.SetTip(tile, description);
                Canvas.SetLeft(tile, (mapWidth - width * scale) / 2 + (display.X - left) * scale);
                Canvas.SetTop(tile, (mapHeight - height * scale) / 2 + (display.Y - top) * scale);
                stage.Children.Add(tile);
            }
        }

        Update([], null, new HashSet<uint>());
        return (view, Update);
    }
}
