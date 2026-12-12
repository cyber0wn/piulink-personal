using Microsoft.Win32;
using System.Security.Cryptography;
using System.Net;
using System.IO;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace PiuLink.Host.Services;

internal sealed class FileTransferPairingStore(string registryPath = @"Software\ATIPiu Labs\PiuLink Host")
{
    internal sealed record Peer(string DeviceId, string Name, string Address, string ProtectedToken, string[]? Addresses = null,
        string? CertificateFingerprint = null, int? ReceiverPort = null,
        [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingDefault)] bool DirectoryV1 = false);
    private static readonly object Gate = new();

    public List<Peer> Peers()
    {
        lock (Gate)
        {
            using var key = Registry.CurrentUser.OpenSubKey(registryPath);
            try
            {
                return key?.GetValue("FileTransferPeers") is string json
                    ? (JsonSerializer.Deserialize<List<Peer>>(json) ?? [])
                        .Where(peer => peer is not null && ValidDeviceId(peer.DeviceId) &&
                            (peer.CertificateFingerprint is not null || !string.IsNullOrWhiteSpace(peer.Address)) &&
                            !string.IsNullOrWhiteSpace(peer.ProtectedToken) && FileTransferPairRequest.ValidReceiverPort(peer.ReceiverPort)).ToList()
                    : [];
            }
            catch (JsonException error) { throw new IOException("已保存的文件传输设备列表无法读取。", error); }
        }
    }

    // FileTransferPeers is the authoritative, atomically replaced record.
    // Never inherit an unbound peer’s addresses without proof of its old token.
    public string? Bind(FileTransferPairRequest request, Func<string, bool> isStillPaired)
    {
        if (!ValidDeviceId(request.DeviceId) || request.CertificateFingerprint.Length != 64 ||
            !request.CertificateFingerprint.All(char.IsAsciiHexDigit) || !IPAddress.TryParse(request.RemoteAddress, out _) ||
            !FileTransferPairRequest.ValidReceiverPort(request.ReceiverPort))
            throw new ArgumentException("Invalid file-transfer identity.");
        lock (Gate)
        {
            if (!isStillPaired(request.CertificateFingerprint)) return null;
            var peers = Peers();
            var bound = peers.SingleOrDefault(p => p.CertificateFingerprint == request.CertificateFingerprint);
            var previous = bound;
            if (previous is null && !string.IsNullOrEmpty(request.Token))
            {
                previous = peers.SingleOrDefault(p => p.CertificateFingerprint is null &&
                    p.DeviceId == request.DeviceId && MatchesToken(p, request.Token));
            }

            // A pairing request forwarded by the P2P tunnel arrives from this PC's
            // loopback interface. Keep the authorization without replacing a phone route.
            var addresses = (previous is null ? [] : ReceiverAddresses(previous))
                .Prepend(request.RemoteAddress);
            var routes = NormalizeReceiverAddresses(addresses).Take(8).ToArray();
            // Rotate on the first authenticated migration. Legacy tokens have travelled over unencrypted links.
            var token = bound is null ? Convert.ToBase64String(RandomNumberGenerator.GetBytes(32)) : Token(bound);
            var protectedToken = bound?.ProtectedToken ?? Convert.ToBase64String(ProtectedData.Protect(
                Encoding.UTF8.GetBytes(token), null, DataProtectionScope.CurrentUser));
            if (previous is not null) peers.Remove(previous);
            // A regular upload does not describe its receiver. An explicit receiver
            // registration replaces the capability even when an older client sends it.
            var directoryV1 = request.ReceiverPort is null ? bound?.DirectoryV1 == true : request.DirectoryV1;
            peers.Add(new(request.DeviceId, request.DeviceName, routes.FirstOrDefault() ?? "", protectedToken,
                routes, request.CertificateFingerprint, request.ReceiverPort ?? bound?.ReceiverPort, directoryV1));
            using var key = Registry.CurrentUser.CreateSubKey(registryPath);
            key.SetValue("FileTransferPeers", JsonSerializer.Serialize(peers), RegistryValueKind.String);
            return token;
        }
    }

    internal static IEnumerable<string> ReceiverAddresses(Peer peer) =>
        NormalizeReceiverAddresses(new[] { peer.Address }.Concat(peer.Addresses ?? []));

    private static IEnumerable<string> NormalizeReceiverAddresses(IEnumerable<string> addresses) =>
        addresses.Select(address => IPAddress.TryParse(address, out var ip)
                ? (ip.IsIPv4MappedToIPv6 ? ip.MapToIPv4() : ip)
                : null)
            .Where(ip => ip is not null && !IPAddress.IsLoopback(ip) &&
                !ip.Equals(IPAddress.Any) && !ip.Equals(IPAddress.IPv6Any))
            .Select(ip => ip!.ToString()).Distinct(StringComparer.Ordinal);

    public void RemoveByCertificate(string fingerprint)
    {
        if (fingerprint.Length != 64 || !fingerprint.All(char.IsAsciiHexDigit))
            throw new ArgumentException("Invalid certificate fingerprint.", nameof(fingerprint));
        lock (Gate)
        {
            using var key = Registry.CurrentUser.OpenSubKey(registryPath, writable: true);
            if (key?.GetValue("FileTransferPeers") is not string json) return;
            var records = JsonSerializer.Deserialize<List<JsonElement>>(json) ?? throw new IOException("文件传输设备列表为空。");
            if (records.RemoveAll(row => row.TryGetProperty(nameof(Peer.CertificateFingerprint), out var cert)
                    && string.Equals(cert.GetString(), fingerprint, StringComparison.OrdinalIgnoreCase)) > 0)
                key.SetValue("FileTransferPeers", JsonSerializer.Serialize(records), RegistryValueKind.String);
        }
    }

    public static string Token(Peer peer) => Encoding.UTF8.GetString(ProtectedData.Unprotect(
        Convert.FromBase64String(peer.ProtectedToken), null, DataProtectionScope.CurrentUser));

    private static bool MatchesToken(Peer peer, string token) =>
        CryptographicOperations.FixedTimeEquals(Hash(Token(peer)), Hash(token));

    public bool Validate(string deviceId, string token, string certificateFingerprint) =>
        Peers().Any(p => p.CertificateFingerprint == certificateFingerprint && p.DeviceId == deviceId && MatchesToken(p, token));

    private static bool ValidDeviceId(string? value) => value is not null && value.Length is >= 8 and <= 128 &&
        value.All(character => char.IsAsciiLetterOrDigit(character) || character is '-' or '_');
    private static byte[] Hash(string token) => SHA256.HashData(Encoding.UTF8.GetBytes(token));
}
