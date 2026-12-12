using System.IO;
using System.Buffers.Binary;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text.Json;

namespace PiuLink.Rendezvous;

internal static class DeviceAccessProtocol
{
    public const byte ProtocolMarker = 1;
    private const int MaxMessage = 4096;
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web)
    {
        MaxDepth = 4
    };

    internal sealed record Challenge(string? Nonce);
    internal sealed record Proof(byte[]? Key, byte[]? Signature, string? Name, string? Password, byte[]? Invitation, bool RequestApproval = false, bool DirectAddress = false)
    {
        public override string ToString() => nameof(Proof);
    }
    internal sealed record Reply(string Status, string? LaunchPermit = null, string? Method = null)
    {
        public override string ToString() => Status;
    }

    public static async Task<T> ReadAsync<T>(Stream stream, CancellationToken token)
    {
        var header = new byte[4];
        await stream.ReadExactlyAsync(header, token).ConfigureAwait(false);
        var length = BinaryPrimitives.ReadInt32BigEndian(header);
        if (length is < 1 or > MaxMessage) throw new InvalidDataException("Invalid device access message length.");

        var payload = new byte[length];
        try
        {
            await stream.ReadExactlyAsync(payload, token).ConfigureAwait(false);
            return JsonSerializer.Deserialize<T>(payload, Json) ?? throw new InvalidDataException("Missing device access message.");
        }
        catch (JsonException error) { throw new InvalidDataException("Invalid device access message.", error); }
        finally { CryptographicOperations.ZeroMemory(payload); }
    }

    public static async Task WriteAsync<T>(Stream stream, T message, CancellationToken token)
    {
        var payload = JsonSerializer.SerializeToUtf8Bytes(message, Json);
        try
        {
            if (payload.Length > MaxMessage) throw new InvalidDataException("Device access message is too large.");
            var header = new byte[4];
            BinaryPrimitives.WriteInt32BigEndian(header, payload.Length);
            await stream.WriteAsync(header, token).ConfigureAwait(false);
            await stream.WriteAsync(payload, token).ConfigureAwait(false);
            await stream.FlushAsync(token).ConfigureAwait(false);
        }
        finally { CryptographicOperations.ZeroMemory(payload); }
    }

    public static string HostKey(X509Certificate certificate)
    {
        using var parsed = new X509Certificate2(certificate);
        return DeviceProof.Fingerprint(parsed.PublicKey.ExportSubjectPublicKeyInfo());
    }
}
