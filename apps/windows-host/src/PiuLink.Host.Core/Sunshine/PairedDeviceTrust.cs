using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text.Json;

namespace PiuLink.Host.Core.Sunshine;

public static class PairedDeviceTrust
{
    public static Dictionary<string, List<string>> Read(JsonElement root)
    {
        var pairs = new Dictionary<string, List<string>>(StringComparer.OrdinalIgnoreCase);
        var disabled = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var (fingerprint, id, enabled) in Entries(root))
        {
            if (!enabled)
            {
                disabled.Add(fingerprint);
                continue;
            }
            if (string.IsNullOrEmpty(id)) continue;
            if (!pairs.TryGetValue(fingerprint, out var ids)) pairs.Add(fingerprint, ids = new());
            ids.Add(id);
        }
        foreach (var fingerprint in disabled) pairs.Remove(fingerprint);
        return pairs;
    }

    public static List<string> ReadIdsForRemoval(JsonElement root, string fingerprint) =>
        Entries(root)
            .Where(entry => string.Equals(entry.Fingerprint, fingerprint, StringComparison.OrdinalIgnoreCase) &&
                !string.IsNullOrEmpty(entry.Id))
            // Keep a disabling duplicate in place until every enabled copy has been removed.
            .OrderByDescending(entry => entry.Enabled)
            .Select(entry => entry.Id!)
            .ToList();

    private static IEnumerable<(string Fingerprint, string? Id, bool Enabled)> Entries(JsonElement root)
    {
        foreach (var device in root.GetProperty("named_devices").EnumerateArray())
        {
            if (!device.TryGetProperty("cert", out var cert) || cert.ValueKind != JsonValueKind.String) continue;
            string fingerprint;
            try
            {
                using var trusted = X509Certificate2.CreateFromPem(cert.GetString());
                fingerprint = trusted.GetCertHashString(HashAlgorithmName.SHA256);
            }
            catch (Exception ex) when (ex is CryptographicException or ArgumentException or FormatException)
            {
                continue;
            }

            var id = device.TryGetProperty("uuid", out var identifier) && identifier.ValueKind == JsonValueKind.String
                ? identifier.GetString() : null;
            yield return (fingerprint, id, !device.TryGetProperty("enabled", out var enabled) || IsEnabled(enabled));
        }
    }

    private static bool IsEnabled(JsonElement enabled) => enabled.ValueKind switch
    {
        JsonValueKind.True => true,
        JsonValueKind.String => enabled.GetString() is "true" or "1",
        JsonValueKind.Number => enabled.TryGetUInt64(out var number) && number == 1,
        _ => false
    };
}
