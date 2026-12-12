using Avalonia;
using Avalonia.Controls;
using Avalonia.Media;

namespace PiuLink.Mac;

internal sealed class MacMatteWallpaper : Control
{
    private static readonly Geometry CoolFold = Geometry.Parse(
        "M0,0.22 C0.19,0.21 0.39,0.37 0.34,0.59 C0.28,0.78 0.12,0.91 0,0.96 Z");
    private static readonly Geometry LightFold = Geometry.Parse(
        "M0.31,0 C0.49,0.35 0.80,0.43 1,0.26 L1,0 Z");
    private static readonly Geometry WarmFold = Geometry.Parse(
        "M0.44,1 C0.61,0.77 0.81,0.70 1,0.77 L1,1 Z");

    private static readonly IBrush Cool = Gradient("#496C77", "#C3D6D9");
    private static readonly IBrush Light = Gradient("#F6F3ED", "#DBDFD7");
    private static readonly IBrush Warm = Gradient("#C8BEB0", "#F2EEE5");
    private static readonly IBrush Frost = new SolidColorBrush(Color.Parse("#8CF7FAF8"));

    public MacMatteWallpaper()
    {
        IsHitTestVisible = false;
    }

    public override void Render(DrawingContext context)
    {
        if (Bounds.Width <= 0 || Bounds.Height <= 0) return;
        var viewport = new Rect(Bounds.Size);
        using (context.PushClip(viewport))
        {
            using (context.PushTransform(Matrix.CreateScale(Bounds.Width, Bounds.Height)))
            {
                context.DrawGeometry(Cool, null, CoolFold);
                context.DrawGeometry(Light, null, LightFold);
                context.DrawGeometry(Warm, null, WarmFold);
            }
            context.FillRectangle(Frost, viewport);
        }
    }

    private static IBrush Gradient(string start, string end) => new LinearGradientBrush
    {
        StartPoint = new RelativePoint(0, 0, RelativeUnit.Relative),
        EndPoint = new RelativePoint(1, 1, RelativeUnit.Relative),
        GradientStops = { new GradientStop(Color.Parse(start), 0), new GradientStop(Color.Parse(end), 1) },
    };
}
