using System.Runtime.InteropServices;
using Avalonia.Animation;
using Avalonia.Animation.Easings;
using Avalonia.Controls;
using Avalonia.Styling;

namespace PiuLink.Mac;

internal static class MacPageMotion
{
    internal static async Task EnterAsync(Control page, CancellationToken cancellationToken)
    {
        if (!OperatingSystem.IsMacOS() || TopLevel.GetTopLevel(page) is Window window && window.Classes.Contains("matte-reduced-motion") ||
            ReadWorkspaceAccessibilityFlag("accessibilityDisplayShouldReduceMotion")) return;
        var entrance = new Animation
        {
            Duration = TimeSpan.FromMilliseconds(220),
            Easing = new SpringEasing { Mass = 1, Stiffness = 205, Damping = 28 },
            Children =
            {
                new KeyFrame { Cue = new Cue(0), Setters = { new Setter(Avalonia.Visual.OpacityProperty, 0.72) } },
                new KeyFrame { Cue = new Cue(1), Setters = { new Setter(Avalonia.Visual.OpacityProperty, 1.0) } }
            }
        };
        try { await entrance.RunAsync(page, cancellationToken); }
        catch (OperationCanceledException) when (cancellationToken.IsCancellationRequested) { }
    }

    internal static bool ReduceTransparency() => OperatingSystem.IsMacOS() &&
        ReadWorkspaceAccessibilityFlag("accessibilityDisplayShouldReduceTransparency");

    private static bool ReadWorkspaceAccessibilityFlag(string selector)
    {
        var workspaceClass = objc_getClass("NSWorkspace");
        var workspace = SendObject(workspaceClass, sel_registerName("sharedWorkspace"));
        return workspace == IntPtr.Zero || SendBool(workspace, sel_registerName(selector)) != 0;
    }

    private const string ObjC = "/usr/lib/libobjc.A.dylib";

    [DllImport(ObjC)] private static extern IntPtr objc_getClass([MarshalAs(UnmanagedType.LPUTF8Str)] string name);
    [DllImport(ObjC)] private static extern IntPtr sel_registerName([MarshalAs(UnmanagedType.LPUTF8Str)] string name);
    [DllImport(ObjC, EntryPoint = "objc_msgSend")] private static extern IntPtr SendObject(IntPtr receiver, IntPtr selector);
    [DllImport(ObjC, EntryPoint = "objc_msgSend")] private static extern byte SendBool(IntPtr receiver, IntPtr selector);
}
