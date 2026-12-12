namespace PiuLink.Host.Core.Diagnostics;

public static class ExecutableLocator
{
    public static string? FindBundledRustHost() => FindFirst(
        Path.Combine(AppContext.BaseDirectory, "engine", "piulink-stream-host.exe"));

    public static string? FindTailscale() => FindFirst(
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Tailscale", "tailscale.exe"),
        FindOnPath("tailscale.exe"));

    public static string? FindBundledSunshine(string? hostDirectory = null)
    {
        var engine = Path.Combine(hostDirectory ?? AppContext.BaseDirectory, "engine");
        return FindFirst(Path.Combine(engine, "PiuLink.Engine.exe"), Path.Combine(engine, "sunshine.exe"));
    }

    public static string? FindSunshine() => FindFirst(
        Path.Combine(AppContext.BaseDirectory, "engine", "PiuLink.Engine.exe"),
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "ATIPiu Labs", "PiuLink Host", "engine", "PiuLink.Engine.exe"),
        Path.Combine(AppContext.BaseDirectory, "engine", "sunshine.exe"),
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "ATIPiu Labs", "PiuLink Host", "engine", "sunshine.exe"),
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Sunshine", "sunshine.exe"),
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "LizardByte", "Sunshine", "sunshine.exe"),
        FindOnPath("sunshine.exe"));

    public static bool IsSuiteClientOrTunnel(string? executable, string hostDirectory)
    {
        if (string.IsNullOrWhiteSpace(executable) || !Path.IsPathFullyQualified(executable)) return false;
        var name = Path.GetFileName(executable);
        var path = Path.GetFullPath(executable);
        var client = Path.GetFullPath(Path.Combine(hostDirectory, "..", "PiuLink Client"));
        var isTunnel = name.Equals("piulink-direct.exe", StringComparison.OrdinalIgnoreCase);
        if (isTunnel && string.Equals(path, Path.GetFullPath(Path.Combine(hostDirectory, name)), StringComparison.OrdinalIgnoreCase))
            return true;
        return (isTunnel || name.Equals("PiuLink.Client.Rust.exe", StringComparison.OrdinalIgnoreCase) ||
                name.Equals("PiuLink.Client.exe", StringComparison.OrdinalIgnoreCase)) &&
            string.Equals(path, Path.Combine(client, name), StringComparison.OrdinalIgnoreCase);
    }

    public static bool IsOwnRustService(string? imagePath, string hostDirectory)
    {
        if (string.IsNullOrWhiteSpace(imagePath)) return false;
        var expected = Path.GetFullPath(Path.Combine(hostDirectory, "engine", "piulink-stream-service.exe"));
        var command = Environment.ExpandEnvironmentVariables(imagePath).Trim();
        if (command.StartsWith('"')) {
            var end = command.IndexOf('"', 1);
            if (end < 0 || (command.Length > end + 1 && !char.IsWhiteSpace(command[end + 1]))) return false;
            command = command[1..end];
        }
        return string.Equals(command, expected, StringComparison.OrdinalIgnoreCase);
    }

    private static string? FindFirst(params string?[] paths) => paths.FirstOrDefault(path =>
        !string.IsNullOrWhiteSpace(path) && File.Exists(path));

    private static string? FindOnPath(string executable)
    {
        var path = Environment.GetEnvironmentVariable("PATH");
        if (string.IsNullOrWhiteSpace(path))
        {
            return null;
        }

        foreach (var directory in path.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
        {
            try
            {
                var candidate = Path.Combine(directory, executable);
                if (File.Exists(candidate))
                {
                    return candidate;
                }
            }
            catch (ArgumentException)
            {
                // Ignore malformed PATH segments.
            }
        }

        return null;
    }
}
