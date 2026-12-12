using System.Globalization;
using System.Net;
using System.Net.Sockets;
using System.Text;

namespace PiuLink.Mac;

internal static class MacHostPortConfig
{
    internal const int DefaultHttpPort = 48989;
    internal const int LegacyHttpPort = 47989;
    internal const int CompanionPort = 48011;
    internal const int FileTransferPort = 48012;
    internal const int PrivateCompanionPort = 48013;
    internal const int MinimumHttpPort = 1024;
    internal const int MaximumHttpPort = 65514;

    internal static bool IsValid(int port) =>
        port is >= MinimumHttpPort and <= MaximumHttpPort &&
        !IsServicePort(port) && !IsServicePort(Https(port)) && !IsServicePort(Rtsp(port));

    internal static int Https(int port) => port - 5;
    internal static int Rtsp(int port) => port + 21;

    private static bool IsServicePort(int port) => port is >= CompanionPort and <= PrivateCompanionPort;

    internal static string FormatEndpoint(string address, int port) =>
        IPAddress.TryParse(address, out var ip) && ip.AddressFamily == AddressFamily.InterNetworkV6
            ? $"[{address}]:{port.ToString(CultureInfo.InvariantCulture)}"
            : $"{address}:{port.ToString(CultureInfo.InvariantCulture)}";

    internal static bool TryParse(string? value, out int port) =>
        int.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out port) && IsValid(port);

    internal static int Read(string profile)
    {
        try
        {
            foreach (var line in File.ReadLines(Path.Combine(profile, "sunshine.conf"), Encoding.UTF8))
            {
                if (PortValue(line) is { } value && TryParse(value, out int port))
                    return port;
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException) { }
        return DefaultHttpPort;
    }

    internal static void Write(string profile, int? port)
    {
        if (port is { } value && !IsValid(value))
            throw new ArgumentOutOfRangeException(nameof(port));
        string path = Path.Combine(profile, "sunshine.conf");
        var remaining = File.Exists(path)
            ? File.ReadAllLines(path, Encoding.UTF8).Where(line => PortValue(line) is null).ToList()
            : [];
        if (port is { } configured)
            remaining.Add($"port = {configured.ToString(CultureInfo.InvariantCulture)}");
        else if (!File.Exists(path))
            return;

        if (OperatingSystem.IsWindows())
            Directory.CreateDirectory(profile);
        else
            Directory.CreateDirectory(profile, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        string temporary = Path.Combine(profile, $".sunshine.{Guid.NewGuid():N}.tmp");
        try
        {
            File.WriteAllLines(temporary, remaining, new UTF8Encoding(false));
            File.Move(temporary, path, overwrite: true);
        }
        finally { File.Delete(temporary); }
    }

    private static string? PortValue(string line)
    {
        var option = line.AsSpan().TrimStart('\uFEFF').Trim();
        int separator = option.IndexOf('=');
        return separator > 0 && option[..separator].Trim().Equals("port", StringComparison.OrdinalIgnoreCase)
            ? option[(separator + 1)..].Trim().ToString() : null;
    }
}
