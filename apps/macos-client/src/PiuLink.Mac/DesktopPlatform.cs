namespace PiuLink.Mac;

internal static class DesktopPlatform
{
    private static readonly string Home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
    internal static string Name => OperatingSystem.IsLinux() ? "Linux" : "Mac";
    internal static string Config => OperatingSystem.IsLinux()
        ? Path.Combine(Xdg("XDG_CONFIG_HOME", ".config"), "piulink")
        : Path.Combine(Home, "Library", "Application Support", "PiuLink");
    internal static string Logs => OperatingSystem.IsLinux()
        ? Path.Combine(Xdg("XDG_STATE_HOME", ".local/state"), "piulink", "logs")
        : Path.Combine(Home, "Library", "Logs", "PiuLink");

    internal static string MacHelpers => Path.GetFullPath(Path.Combine(
        Path.GetDirectoryName(Environment.ProcessPath) ?? AppContext.BaseDirectory, "..", "Helpers"));
    internal static string BundledLinuxEngine => Path.Combine(AppContext.BaseDirectory, "engine", "PiuLink-Stream");
    internal static string BundledMacEngine => Path.Combine(MacHelpers,
        "PiuLinkStream.app", "Contents", "MacOS", "PiuLinkStream");

    private static string Xdg(string key, string fallback) =>
        Environment.GetEnvironmentVariable(key) is string path && Path.IsPathFullyQualified(path)
            ? path : Path.Combine(Home, fallback);

    internal static string FindEngine()
    {
        var custom = Environment.GetEnvironmentVariable("PIULINK_MOONLIGHT_PATH");
        if (!string.IsNullOrWhiteSpace(custom)) return custom;
        if (OperatingSystem.IsLinux())
        {
            string packaged = BundledLinuxEngine;
            if (File.Exists(packaged)) return packaged;
            foreach (var dir in (Environment.GetEnvironmentVariable("PATH") ?? "").Split(Path.PathSeparator))
                if (Path.IsPathFullyQualified(dir) && File.Exists(Path.Combine(dir, "moonlight")))
                    return Path.Combine(dir, "moonlight");
            string bundled = Path.Combine(Xdg("XDG_DATA_HOME", ".local/share"), "piulink-linux/runtime/moonlight-6.2.0/AppRun");
            return File.Exists(bundled) ? bundled : "/usr/bin/moonlight";
        }
        return File.Exists(BundledMacEngine) ? BundledMacEngine : "/Applications/Moonlight.app/Contents/MacOS/Moonlight";
    }
}
