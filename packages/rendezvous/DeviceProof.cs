using System.Security.Cryptography;
using System.Text;

namespace PiuLink.Rendezvous;

internal static class DeviceProof
{
    public static string Fingerprint(ReadOnlySpan<byte> subjectPublicKeyInfo) =>
        Convert.ToHexString(SHA256.HashData(subjectPublicKeyInfo));

    public static byte[] Transcript(string hostKey, string nonce, string streamCertificate) =>
        Encoding.ASCII.GetBytes($"piulink-device-access-v1\n{hostKey}\n{nonce}\n{streamCertificate}");

    public static bool IsFingerprint(string? value) => value is { Length: 64 } &&
        value.All(c => c is >= '0' and <= '9' or >= 'A' and <= 'F');

    public static bool Verify(byte[] deviceKey, byte[] signature, byte[] transcript)
    {
        if (deviceKey.Length != 91 || signature.Length is < 8 or > 72) return false;
        using var key = ECDsa.Create();
        try
        {
            key.ImportSubjectPublicKeyInfo(deviceKey, out var bytesRead);
            return bytesRead == deviceKey.Length &&
                key.ExportParameters(false).Curve.Oid.Value == "1.2.840.10045.3.1.7" &&
                key.ExportSubjectPublicKeyInfo().AsSpan().SequenceEqual(deviceKey) &&
                key.VerifyData(transcript, signature, HashAlgorithmName.SHA256, DSASignatureFormat.Rfc3279DerSequence);
        }
        catch (CryptographicException) { return false; }
        catch (ArgumentException) { return false; }
    }
}
