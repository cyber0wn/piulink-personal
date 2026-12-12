using Avalonia;
using Avalonia.Controls;

namespace PiuLink.Mac;

internal sealed class MacBentoPanel : Panel
{
    private const double Gap = 14;
    private readonly HashSet<Control> fullWidth;
    private readonly double twoColumnWidth;
    private readonly double leftRatio;

    internal MacBentoPanel(IEnumerable<Control> fullWidth, double twoColumnWidth = 740, double leftRatio = 0.5)
    {
        this.fullWidth = new(fullWidth);
        this.twoColumnWidth = twoColumnWidth;
        this.leftRatio = leftRatio;
    }

    protected override Size MeasureOverride(Size availableSize)
    {
        double width = double.IsFinite(availableSize.Width) ? availableSize.Width : twoColumnWidth;
        double height = 0;
        foreach (var row in Rows(width))
        {
            double tileWidth = row.Right is null ? width : (width - Gap) * leftRatio;
            row.Left.Measure(new Size(tileWidth, double.PositiveInfinity));
            row.Right?.Measure(new Size(width - tileWidth - Gap, double.PositiveInfinity));
            height += RowHeight(row) + Gap;
        }
        return new Size(width, Math.Max(0, height - Gap));
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        double y = 0;
        foreach (var row in Rows(finalSize.Width))
        {
            double height = RowHeight(row);
            double tileWidth = row.Right is null ? finalSize.Width : (finalSize.Width - Gap) * leftRatio;
            row.Left.Arrange(new Rect(0, y, tileWidth, height));
            row.Right?.Arrange(new Rect(tileWidth + Gap, y, finalSize.Width - tileWidth - Gap, height));
            y += height + Gap;
        }
        return finalSize;
    }

    private static double RowHeight((Control Left, Control? Right) row) =>
        Math.Max(row.Left.DesiredSize.Height, row.Right?.DesiredSize.Height ?? 0);

    private IEnumerable<(Control Left, Control? Right)> Rows(double width)
    {
        Control? left = null;
        foreach (var child in Children)
        {
            if (!child.IsVisible) continue;
            if (width < twoColumnWidth || fullWidth.Contains(child))
            {
                if (left is not null)
                {
                    yield return (left, null);
                    left = null;
                }
                yield return (child, null);
            }
            else if (left is null) left = child;
            else
            {
                yield return (left, child);
                left = null;
            }
        }
        if (left is not null) yield return (left, null);
    }
}
