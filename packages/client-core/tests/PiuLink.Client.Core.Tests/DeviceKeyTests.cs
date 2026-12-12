using System.Runtime.Versioning;
using System.Security.Cryptography;
using System.Text;
using PiuLink.Client.Core.Networking;

internal static class DeviceKeyTests
{
    public static Task Run()
    {
        if (OperatingSystem.IsWindows()) VerifyProtectedKey();
        return Task.CompletedTask;
    }

    [SupportedOSPlatform("windows")]
    private static void VerifyProtectedKey()
    {
        var name = $"PiuLink Test Device {Guid.NewGuid():N}";
        var providers = new[] { CngProvider.MicrosoftPlatformCryptoProvider, CngProvider.MicrosoftSoftwareKeyStorageProvider };
        try
        {
            using var device = WindowsDeviceKey.OpenOrCreate(name);
            using var reopened = WindowsDeviceKey.OpenOrCreate(name);
            var publicKey = device.GetPublicKey();
            Require(reopened.GetPublicKey().SequenceEqual(publicKey), "Device identity changed across key open.");
            using var verifier = ECDsa.Create();
            verifier.ImportSubjectPublicKeyInfo(publicKey, out var read);
            Require(read == publicKey.Length, "Unexpected device public key encoding.");
            var host = Convert.ToHexString(RandomNumberGenerator.GetBytes(32));
            var nonce = Convert.ToHexString(RandomNumberGenerator.GetBytes(32));
            var stream = Convert.ToHexString(RandomNumberGenerator.GetBytes(32));
            var transcript = Encoding.ASCII.GetBytes($"piulink-device-access-v1\n{host}\n{nonce}\n{stream}");
            var signature = reopened.SignChallenge(host, nonce, stream);
            Require(verifier.VerifyData(transcript, signature, HashAlgorithmName.SHA256, DSASignatureFormat.Rfc3279DerSequence),
                "Device produced an invalid challenge signature.");
            transcript[^1] ^= 1;
            Require(!verifier.VerifyData(transcript, signature, HashAlgorithmName.SHA256, DSASignatureFormat.Rfc3279DerSequence),
                "Device signature accepted for an altered certificate fingerprint.");

            var provider = providers.Single(candidate => KeyExists(name, candidate));
            using var persisted = CngKey.Open(name, provider);
            Require(persisted.ExportPolicy == CngExportPolicies.None, "Device key can be exported.");
            try
            {
                _ = persisted.Export(CngKeyBlobFormat.Pkcs8PrivateBlob);
                throw new InvalidOperationException("The Windows provider exported the device private key.");
            }
            catch (CryptographicException) { }
        }
        finally
        {
            foreach (var provider in providers.Where(candidate => KeyExists(name, candidate)))
            {
                using var key = CngKey.Open(name, provider);
                key.Delete();
            }
        }
    }

    [SupportedOSPlatform("windows")]
    private static bool KeyExists(string name, CngProvider provider)
    {
        try { return CngKey.Exists(name, provider); }
        catch (CryptographicException) when (provider == CngProvider.MicrosoftPlatformCryptoProvider) { return false; }
    }

    private static void Require(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
    }
}
