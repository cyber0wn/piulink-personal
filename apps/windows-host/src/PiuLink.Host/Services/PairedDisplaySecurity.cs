using System.IO;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text.Json;
using PiuLink.Host.Core.Diagnostics;
using PiuLink.Host.Core.Sunshine;

namespace PiuLink.Host.Services;

internal static class PairedDisplaySecurity
{
    internal static bool IsRustHost => ExecutableLocator.FindBundledRustHost() is not null;
    internal static string EngineDirectory => Path.GetDirectoryName(ExecutableLocator.FindBundledRustHost() ??
        ExecutableLocator.FindBundledSunshine() ?? throw new IOException("The bundled PiuLink streaming engine is missing."))!;
    private static string ProfileLocalAppData =>
        Environment.GetEnvironmentVariable("PIULINK_PROFILE_LOCALAPPDATA") is { Length: > 0 } overridden
            ? overridden
            : Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
    private static string Profile => IsRustHost ? Path.Combine(ProfileLocalAppData, "PiuLink", "RustHost")
        : Path.Combine(EngineDirectory, "config");
    private static string StateFile => Path.Combine(Profile, IsRustHost ? "state.json" : "sunshine_state.json");

    public static bool HasServerCertificate()
    {
        try
        {
            var profile = Profile;
            return File.Exists(Path.Combine(profile, IsRustHost ? "host.pem" : @"credentials\cacert.pem")) &&
                   File.Exists(Path.Combine(profile, IsRustHost ? "host-key.pem" : @"credentials\cakey.pem"));
        }
        catch (IOException)
        {
            return false;
        }
    }

    public static X509Certificate2 LoadServerCertificate()
    {
        using var pem = X509Certificate2.CreateFromPemFile(
            Path.Combine(Profile, IsRustHost ? "host.pem" : @"credentials\cacert.pem"),
            Path.Combine(Profile, IsRustHost ? "host-key.pem" : @"credentials\cakey.pem"));
        return new X509Certificate2(pem.Export(X509ContentType.Pkcs12));
    }

    public static bool IsPaired(X509Certificate? peer)
    {
        if (peer is null) return false;
        var peerHash = Convert.ToHexString(SHA256.HashData(peer.GetRawCertData()));
        return ReadPairedFingerprints()?.Contains(peerHash) == true;
    }

    private static Dictionary<string, List<string>> ReadTrustedDevices()
    {
        using var state = JsonDocument.Parse(File.ReadAllText(StateFile));
        return PairedDeviceTrust.Read(state.RootElement.GetProperty("root"));
    }

    public static List<string> PairingIds(string fingerprint)
    {
        using var state = JsonDocument.Parse(File.ReadAllText(StateFile));
        if (IsRustHost)
            return PairedDeviceTrust.ReadIdsForRemoval(state.RootElement.GetProperty("root"), fingerprint);
        var ids = new List<string>();
        foreach (var device in state.RootElement.GetProperty("root").GetProperty("named_devices").EnumerateArray())
        {
            var pem = device.GetProperty("cert").GetString();
            using var certificate = X509Certificate2.CreateFromPem(pem);
            if (string.Equals(certificate.GetCertHashString(HashAlgorithmName.SHA256), fingerprint, StringComparison.OrdinalIgnoreCase))
                ids.Add(device.GetProperty("uuid").GetString() ?? throw new IOException("设备配对标识无效。"));
        }
        return ids;
    }

    public static HashSet<string>? ReadPairedFingerprints()
    {
        try
        {
            if (IsRustHost) return ReadTrustedDevices().Keys.ToHashSet(StringComparer.OrdinalIgnoreCase);
            var fingerprints = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            using var state = JsonDocument.Parse(File.ReadAllText(StateFile));
            foreach (var device in state.RootElement.GetProperty("root").GetProperty("named_devices").EnumerateArray())
            {
                if (device.TryGetProperty("enabled", out var enabled) &&
                    (enabled.ValueKind == JsonValueKind.False || enabled.ToString() == "false" || enabled.ToString() == "0")) continue;
                if (!device.TryGetProperty("cert", out var certProperty) || certProperty.ValueKind != JsonValueKind.String) continue;
                var pem = certProperty.GetString();
                if (string.IsNullOrWhiteSpace(pem)) continue;
                try
                {
                    using var trusted = X509Certificate2.CreateFromPem(pem);
                    fingerprints.Add(Convert.ToHexString(SHA256.HashData(trusted.RawData)));
                }
                catch (Exception ex) when (ex is CryptographicException or ArgumentException or FormatException) { }
            }
            return fingerprints;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or JsonException or KeyNotFoundException or InvalidOperationException)
        {
            return null;
        }
    }
}
