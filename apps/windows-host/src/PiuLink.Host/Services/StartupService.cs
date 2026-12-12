using Microsoft.Win32;
using System.Runtime.InteropServices;

namespace PiuLink.Host.Services;

internal static class StartupService
{
    private const string RunPath = @"Software\Microsoft\Windows\CurrentVersion\Run";
    private const string ApprovedPath = @"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    private const string SettingsPath = @"Software\ATIPiu Labs\PiuLink Host";
    private const string ValueName = "PiuLink Host";
    private const string EnabledValue = "StartAtSignIn";

    public static bool IsEnabled
    {
        get
        {
            try
            {
                using var settings = Registry.CurrentUser.OpenSubKey(SettingsPath);
                using var run = Registry.CurrentUser.OpenSubKey(RunPath);
                using var approved = Registry.CurrentUser.OpenSubKey(ApprovedPath);
                using var installed = Registry.LocalMachine.OpenSubKey(SettingsPath);
                return ResolveEnabled(
                    settings?.GetValue(EnabledValue) as int?,
                    run?.GetValue(ValueName) is string value && !string.IsNullOrWhiteSpace(value),
                    installed?.GetValue("TrayStartupDefault") is 1,
                    approved?.GetValue(ValueName) as byte[]);
            }
            catch { return false; }
        }
    }

    internal static bool ResolveEnabled(int? preference, bool hasRunEntry, bool freshInstallDefault, byte[]? approval)
    {
        // Preserve Windows Startup Apps disabling the existing Run entry (03/07).
        if (approval is { Length: >= sizeof(int) } && BitConverter.ToInt32(approval) is 3 or 7) return false;
        return preference.HasValue ? preference != 0 : hasRunEntry || freshInstallDefault;
    }

    public static void SetEnabled(bool enabled)
    {
        using var settings = Registry.CurrentUser.CreateSubKey(SettingsPath);
        using var run = Registry.CurrentUser.CreateSubKey(RunPath);
        if (!enabled)
        {
            settings.SetValue(EnabledValue, 0, RegistryValueKind.DWord);
            run.DeleteValue(ValueName, throwOnMissingValue: false);
            return;
        }

        var executable = Environment.ProcessPath ??
            throw new InvalidOperationException("Windows did not report the PiuLink executable path.");
        run.SetValue(ValueName, $"\"{executable}\" --sign-in", RegistryValueKind.String);
        settings.SetValue(EnabledValue, 1, RegistryValueKind.DWord);
        // The user has explicitly enabled this entry from PiuLink's startup controls.
        using var approved = Registry.CurrentUser.OpenSubKey(ApprovedPath, writable: true);
        approved?.DeleteValue(ValueName, throwOnMissingValue: false);
    }

    public static void EnsureSynced()
    {
        try
        {
            if (!IsEnabled) return;
            var executable = Environment.ProcessPath;
            if (string.IsNullOrWhiteSpace(executable)) return;
            var expected = $"\"{executable}\" --sign-in";
            using var run = Registry.CurrentUser.OpenSubKey(RunPath, writable: false);
            var current = run?.GetValue(ValueName) as string;
            if (!string.Equals(current, expected, StringComparison.OrdinalIgnoreCase))
            {
                SetEnabled(true);
            }
        }
        catch { }
    }

    public static async Task WaitForShellAsync()
    {
        for (var attempt = 0; attempt < 60 && GetShellWindow() == IntPtr.Zero; attempt++)
            await Task.Delay(250);
    }

    [DllImport("user32.dll")]
    private static extern IntPtr GetShellWindow();
}
