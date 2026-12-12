using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Media.Effects;

namespace PiuLink.Desktop;

internal static class WindowChrome
{
    private static bool _useDark;

    internal static readonly DependencyProperty ActiveModalCountProperty =
        DependencyProperty.RegisterAttached(
            "ActiveModalCount",
            typeof(int),
            typeof(WindowChrome),
            new PropertyMetadata(0));

    private static readonly DependencyProperty BackdropTrackedProperty =
        DependencyProperty.RegisterAttached(
            "BackdropTracked",
            typeof(bool),
            typeof(WindowChrome),
            new PropertyMetadata(false));

    internal static void Register()
    {
        EventManager.RegisterClassHandler(typeof(Window), FrameworkElement.LoadedEvent,
            new RoutedEventHandler(Apply));
    }

    private static void Apply(object sender, RoutedEventArgs args) => ApplyToWindow((Window)sender);
    internal static void SetDark(Window window, bool dark)
    {
        _useDark = dark;
        ApplyToWindow(window);
    }

    private static void ApplyToWindow(Window window)
    {
        ApplyModalBackdropToOwner(window);
        if (window.AllowsTransparency || !OperatingSystem.IsWindowsVersionAtLeast(10, 0, 19041) || SystemParameters.HighContrast) return;
        var handle = new WindowInteropHelper(window).Handle;
        if (handle == IntPtr.Zero) return;
        const int useImmersiveDarkMode = 20;
        int enabled = _useDark ? 1 : 0;
        _ = DwmSetWindowAttribute(handle, useImmersiveDarkMode, ref enabled, sizeof(int));

        if (OperatingSystem.IsWindowsVersionAtLeast(10, 0, 22000))
        {
            const int windowCornerPreference = 33;
            int round = 2; // DWMWCP_ROUND
            _ = DwmSetWindowAttribute(handle, windowCornerPreference, ref round, sizeof(int));

            // Matte Glass light palette vs dark graphite (COLORREF 0x00BBGGRR):
            // Light Background #DCE5E7 -> 0x00E7E5DC, Border #BAC7CA -> 0x00CAC7BA, Text #24323A -> 0x003A3224
            const int borderColorAttribute = 34;
            int borderColor = _useDark ? 0x003C3634 : 0x00CAC7BA;
            _ = DwmSetWindowAttribute(handle, borderColorAttribute, ref borderColor, sizeof(int));

            const int captionColorAttribute = 35;
            int captionColor = _useDark ? 0x00131110 : 0x00E7E5DC;
            _ = DwmSetWindowAttribute(handle, captionColorAttribute, ref captionColor, sizeof(int));

            const int textColorAttribute = 36;
            int textColor = _useDark ? 0x00F6F4F4 : 0x003A3224;
            _ = DwmSetWindowAttribute(handle, textColorAttribute, ref textColor, sizeof(int));
        }
    }

    private static void ApplyModalBackdropToOwner(Window window)
    {
        if (window.Owner is not Window owner || ReferenceEquals(owner, window)) return;
        if ((bool)window.GetValue(BackdropTrackedProperty)) return;

        window.SetValue(BackdropTrackedProperty, true);
        var count = (int)owner.GetValue(ActiveModalCountProperty) + 1;
        owner.SetValue(ActiveModalCountProperty, count);

        if (count == 1 && !SystemParameters.HighContrast && owner.Content is UIElement rootContent)
        {
            rootContent.Effect = new BlurEffect
            {
                Radius = 28,
                KernelType = KernelType.Gaussian,
                RenderingBias = RenderingBias.Quality
            };
            rootContent.Opacity = 0.76;
        }

        void OnDialogClosed(object? sender, EventArgs args)
        {
            window.Closed -= OnDialogClosed;
            window.SetValue(BackdropTrackedProperty, false);
            var remaining = Math.Max(0, (int)owner.GetValue(ActiveModalCountProperty) - 1);
            owner.SetValue(ActiveModalCountProperty, remaining);
            if (remaining == 0 && owner.Content is UIElement content)
            {
                content.Effect = null;
                content.Opacity = 1.0;
            }
        }

        window.Closed += OnDialogClosed;
    }

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr window, int attribute, ref int value, int size);
}
