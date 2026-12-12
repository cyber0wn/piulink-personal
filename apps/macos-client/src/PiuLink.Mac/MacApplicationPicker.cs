using System.Runtime.InteropServices;

namespace PiuLink.Mac;

internal static class MacApplicationPicker
{
    private const string ObjC = "/usr/lib/libobjc.A.dylib";

    internal static string? SelectBundle()
    {
        // Avalonia converts application bundles into storage folders and drops them
        // from OpenFilePickerAsync. Keep the native URL returned by the open panel.
        nint panel = Send(objc_getClass("NSOpenPanel"), sel_registerName("openPanel"));
        nint applicationType = SendObject(objc_getClass("UTType"), sel_registerName("typeWithIdentifier:"),
            NativeString("com.apple.application-bundle"));
        nint applications = SendObject(objc_getClass("NSURL"), sel_registerName("fileURLWithPath:"),
            NativeString("/Applications"));
        nint types = SendObject(objc_getClass("NSArray"), sel_registerName("arrayWithObject:"), applicationType);
        SetObject(panel, sel_registerName("setAllowedContentTypes:"), types);
        SetObject(panel, sel_registerName("setDirectoryURL:"), applications);
        nint title = NativeString("选择要发布的 Mac 应用");
        SetObject(panel, sel_registerName("setTitle:"), title);
        SetObject(panel, sel_registerName("setMessage:"), title);

        if (Send(panel, sel_registerName("runModal")) != 1) return null;
        nint url = Send(panel, sel_registerName("URL"));
        nint path = Send(url, sel_registerName("path"));
        return Marshal.PtrToStringUTF8(Send(path, sel_registerName("UTF8String")));
    }

    private static nint NativeString(string value) =>
        SendString(objc_getClass("NSString"), sel_registerName("stringWithUTF8String:"), value);

    [DllImport(ObjC)] private static extern nint objc_getClass(string name);
    [DllImport(ObjC)] private static extern nint sel_registerName(string name);
    [DllImport(ObjC, EntryPoint = "objc_msgSend")] private static extern nint Send(nint receiver, nint selector);
    [DllImport(ObjC, EntryPoint = "objc_msgSend")] private static extern nint SendObject(nint receiver, nint selector, nint value);
    [DllImport(ObjC, EntryPoint = "objc_msgSend")] private static extern void SetObject(nint receiver, nint selector, nint value);
    [DllImport(ObjC, EntryPoint = "objc_msgSend")] private static extern nint SendString(nint receiver, nint selector,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string value);
}
