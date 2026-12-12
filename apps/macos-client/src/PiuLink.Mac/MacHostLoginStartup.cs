using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;

namespace PiuLink.Mac;

internal enum MacLoginItemStatus { Unavailable, Off, Enabled, NeedsApproval }

internal sealed class MacHostLoginStartup(string settingsPath, Func<MacLoginItemStatus> readStatus,
    Func<bool, bool> setRegistration, Action openSettings, Func<uint, Guid?> displayIdentity)
{
    private sealed record Preference(bool Enabled, Guid? Display, bool? StartHost = null);
    private Preference preference = Load(settingsPath);
    private bool attempted;

    internal static MacHostLoginStartup Create() => new(Path.Combine(DesktopPlatform.Config, "host-login.json"),
        NativeLoginItem.ReadStatus, NativeLoginItem.SetRegistration, NativeLoginItem.OpenSettings, NativeLoginItem.DisplayIdentity);

    internal bool OpensAtLogin => preference.Enabled;
    internal bool StartsHost => preference.StartHost ?? preference.Enabled;
    internal MacLoginItemStatus Status { get; private set; }
    internal void Refresh() => Status = readStatus();
    internal void OpenSettings() => openSettings();

    internal string? SetOpenAtLogin(bool enabled)
    {
        if (enabled && Status == MacLoginItemStatus.Unavailable) return "此安装包的登录项不可用。";
        var previous = preference;
        Save(preference with { Enabled = enabled, StartHost = StartsHost });

        bool shouldChange = enabled ? Status != MacLoginItemStatus.Enabled : Status != MacLoginItemStatus.Off;
        bool changed = !shouldChange || setRegistration(enabled);
        Refresh();
        if (enabled && Status is MacLoginItemStatus.Enabled or MacLoginItemStatus.NeedsApproval) return null;
        if (!enabled && (changed || Status == MacLoginItemStatus.Off)) return null;
        if (enabled) Save(previous);
        return enabled ? "未能注册登录项。" : "请在系统设置中移除残留的 PiuLink 登录项。";
    }

    internal bool SetStartHost(bool enabled, uint? displayId)
    {
        Guid? display = enabled && displayId is { } id ? displayIdentity(id) : null;
        if (enabled && displayId.HasValue && display is null) return false;
        Save(preference with { StartHost = enabled, Display = display });
        return true;
    }

    internal bool SaveDisplay(uint? displayId)
    {
        Guid? display = displayId is { } id ? displayIdentity(id) : null;
        if (displayId.HasValue && display is null) return false;
        Save(preference with { Display = display });
        return true;
    }

    internal async Task<string?> StartOnceAsync(Func<Task<IReadOnlyList<MacHostDisplay>>> listDisplays,
        Func<uint?, Task> start)
    {
        if (attempted || !StartsHost) return null;
        attempted = true;
        var target = preference.Display;
        var displays = await listDisplays();
        if (!StartsHost || preference.Display != target) return null;
        if (displays.Count == 0) return "没有可用的活动屏幕，未自动启动主机。";
        uint? id = null;
        if (target is { } display)
        {
            var matches = displays.Where(item => displayIdentity(item.Id) == display).Take(2).ToArray();
            if (matches.Length != 1) return "原先选择的屏幕不可用，未自动启动主机。";
            id = matches[0].Id;
        }
        await start(id);
        return null;
    }

    private static Preference Load(string path)
    {
        try { return JsonSerializer.Deserialize<Preference>(File.ReadAllText(path)) ?? new(false, null); }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException)
        { return new(false, null); }
    }

    private void Save(Preference value)
    {
        if (preference == value) return;
        Directory.CreateDirectory(Path.GetDirectoryName(settingsPath)!);
        string pending = settingsPath + "." + Guid.NewGuid().ToString("N");
        try
        {
            File.WriteAllText(pending, JsonSerializer.Serialize(value));
            File.Move(pending, settingsPath, overwrite: true);
            preference = value;
        }
        finally { File.Delete(pending); }
    }

    private static class NativeLoginItem
    {
        private const string ObjC = "/usr/lib/libobjc.A.dylib";
        private const string ServiceManagement = "/System/Library/Frameworks/ServiceManagement.framework/ServiceManagement";
        private const string ColorSync = "/System/Library/Frameworks/ColorSync.framework/ColorSync";
        private const string CoreFoundation = "/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation";
        private static readonly Lazy<nint> ServiceClass = new(() =>
            OperatingSystem.IsMacOSVersionAtLeast(13) && NativeLibrary.TryLoad(ServiceManagement, out _)
                ? objc_getClass("SMAppService") : 0);

        private static nint Service => ServiceClass.Value is var cls && cls != 0
            ? SendPointer(cls, sel_registerName("mainAppService")) : 0;

        internal static MacLoginItemStatus ReadStatus() => Service is var service && service != 0
            ? SendPointer(service, sel_registerName("status")) switch
            {
                // ServiceManagement can report NotFound on a fresh main-app install.
                // Registration can create the missing record for this bundle.
                0 or 3 => MacLoginItemStatus.Off,
                1 => MacLoginItemStatus.Enabled,
                2 => MacLoginItemStatus.NeedsApproval,
                _ => MacLoginItemStatus.Unavailable
            } : MacLoginItemStatus.Unavailable;

        internal static bool SetRegistration(bool enabled) => Service is var service && service != 0 &&
            SendBool(service, sel_registerName(enabled ? "registerAndReturnError:" : "unregisterAndReturnError:"), 0) != 0;

        internal static void OpenSettings()
        {
            if (ServiceClass.Value is var cls && cls != 0)
                SendVoid(cls, sel_registerName("openSystemSettingsLoginItems"));
        }

        internal static Guid? DisplayIdentity(uint id)
        {
            nint uuid = CGDisplayCreateUUIDFromDisplayID(id);
            if (uuid == 0) return null;
            try
            {
                nint description = CFUUIDCreateString(0, uuid);
                if (description == 0) return null;
                try
                {
                    var text = new StringBuilder(37);
                    return CFStringGetCString(description, text, 37, 0x08000100) != 0 &&
                        Guid.TryParseExact(text.ToString(), "D", out var value) && value != Guid.Empty ? value : null;
                }
                finally { CFRelease(description); }
            }
            finally { CFRelease(uuid); }
        }

        [DllImport(ObjC)] private static extern nint objc_getClass(string name);
        [DllImport(ObjC)] private static extern nint sel_registerName(string name);
        [DllImport(ObjC, EntryPoint = "objc_msgSend")] private static extern nint SendPointer(nint receiver, nint selector);
        [DllImport(ObjC, EntryPoint = "objc_msgSend")] private static extern byte SendBool(nint receiver, nint selector, nint error);
        [DllImport(ObjC, EntryPoint = "objc_msgSend")] private static extern void SendVoid(nint receiver, nint selector);
        [DllImport(ColorSync)] private static extern nint CGDisplayCreateUUIDFromDisplayID(uint display);
        [DllImport(CoreFoundation)] private static extern nint CFUUIDCreateString(nint allocator, nint uuid);
        [DllImport(CoreFoundation)] private static extern byte CFStringGetCString(nint text, StringBuilder buffer, nint length, uint encoding);
        [DllImport(CoreFoundation)] private static extern void CFRelease(nint value);
    }
}
