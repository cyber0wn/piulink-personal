using System.IO;
using System.Text;

namespace PiuLink.Host.Core.Diagnostics;

public static class RustHostPortConfig
{
    public const int DefaultHttpPort = 48989;
    public const int LegacyHttpPort = 47989;
    public const int MinPort = 1024;
    public const int MaxPort = 65514;
    public const int CompanionPort = 48011;
    public const int FileTransferPort = 48012;

    private static string ProfileLocalAppData =>
        Environment.GetEnvironmentVariable("PIULINK_PROFILE_LOCALAPPDATA") is { Length: > 0 } overridden
            ? overridden
            : Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);

    public static string ConfigPath => Path.Combine(
        ProfileLocalAppData,
        "PiuLink", "RustHost", "sunshine.conf");

    public static bool IsValidBasePort(int port) => port is >= MinPort and <= MaxPort;

    public static int GetConfiguredHttpPort()
    {
        try
        {
            var path = ConfigPath;
            if (!File.Exists(path)) return DefaultHttpPort;
            foreach (var raw in File.ReadLines(path, Encoding.UTF8))
            {
                var line = raw.Trim();
                if (line.Length == 0 || line.StartsWith('#') || line.StartsWith(';')) continue;
                var sep = line.IndexOf('=');
                if (sep <= 0) continue;
                var key = line[..sep].Trim();
                if (!string.Equals(key, "port", StringComparison.OrdinalIgnoreCase)) continue;
                var val = line[(sep + 1)..].Trim();
                if (int.TryParse(val, out var parsed) && IsValidBasePort(parsed))
                    return parsed;
            }
        }
        catch
        {
            // Fall back to default port when config cannot be read.
        }
        return DefaultHttpPort;
    }

    public static void SetConfiguredHttpPort(int? port)
    {
        if (port.HasValue && !IsValidBasePort(port.Value))
            throw new ArgumentOutOfRangeException(nameof(port), $"端口必须在 {MinPort} 到 {MaxPort} 之间。");

        var path = ConfigPath;
        var dir = Path.GetDirectoryName(path);
        if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);

        var lines = File.Exists(path)
            ? File.ReadAllLines(path, Encoding.UTF8)
                .Where(raw =>
                {
                    var trimmed = raw.Trim();
                    var sep = trimmed.IndexOf('=');
                    return sep <= 0 || !string.Equals(trimmed[..sep].Trim(), "port", StringComparison.OrdinalIgnoreCase);
                })
                .ToList()
            : [];

        if (port.HasValue)
            lines.Add($"port = {port.Value}");

        var temp = path + "." + Environment.ProcessId + ".tmp";
        File.WriteAllText(temp, string.Join(Environment.NewLine, lines) + (lines.Count > 0 ? Environment.NewLine : ""), new UTF8Encoding(false));
        File.Move(temp, path, overwrite: true);
    }

    public static int HttpPort => ExecutableLocator.FindBundledRustHost() is not null ||
        string.Equals(Environment.GetEnvironmentVariable("PIULINK_UI_PREVIEW"), "1", StringComparison.Ordinal)
        ? GetConfiguredHttpPort()
        : LegacyHttpPort;
    public static int HttpsPort => HttpPort - 5;
    public static int AdminPort => HttpPort + 1;
    public static int VideoPort => HttpPort + 9;
    public static int ControlPort => HttpPort + 10;
    public static int AudioPort => HttpPort + 11;
    public static int RtspPort => HttpPort + 21;
}
