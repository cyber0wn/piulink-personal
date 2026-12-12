using System.Runtime.InteropServices;

namespace PiuLink.Mac;

internal static class MacDesktopStartup
{
    [DllImport("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")]
    private static extern int CGGetActiveDisplayList(uint maximum, IntPtr displays, out uint count);

    internal static void WaitForDisplay()
    {
        if (!WaitingForDisplay()) return;

        // Avalonia's macOS render timer needs a drawable display at startup.
        // Stay on the main thread so AppKit can initialize after the display returns.
        LocalLog.WriteAsync("Mac client is waiting for an active desktop display.").GetAwaiter().GetResult();
        do { Thread.Sleep(TimeSpan.FromSeconds(1)); }
        while (WaitingForDisplay());
    }

    private static bool WaitingForDisplay() =>
        CGGetActiveDisplayList(0, IntPtr.Zero, out uint count) == 0 && count == 0;
}
