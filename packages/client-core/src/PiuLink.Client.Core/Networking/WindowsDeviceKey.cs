using System.Runtime.Versioning;
using System.Security.Cryptography;
using PiuLink.Rendezvous;

namespace PiuLink.Client.Core.Networking;

[SupportedOSPlatform("windows")]
public sealed class WindowsDeviceKey : IDisposable
{
    internal const string DefaultKeyName = "PiuLink Device Access v1";
    private static readonly object KeyCreation = new();
    private readonly ECDsaCng _signer;

    private WindowsDeviceKey(CngKey key)
    {
        if (key.AlgorithmGroup != CngAlgorithmGroup.ECDsa || key.KeySize != 256 || key.ExportPolicy != CngExportPolicies.None)
            throw new CryptographicException($"Invalid device key: {key.Algorithm.Algorithm}, {key.KeySize} bits, export policy {key.ExportPolicy}.");
        _signer = new ECDsaCng(key);
    }

    public static WindowsDeviceKey OpenOrCreate() => OpenOrCreate(DefaultKeyName);

    internal static WindowsDeviceKey OpenOrCreate(string keyName)
    {
        var platform = CngProvider.MicrosoftPlatformCryptoProvider;
        var software = CngProvider.MicrosoftSoftwareKeyStorageProvider;
        lock (KeyCreation)
        {
            if (Exists(keyName, platform)) return Open(keyName, platform);
            if (Exists(keyName, software)) return Open(keyName, software);

            CngKey key;
            try { key = Create(keyName, platform); }
            catch (CryptographicException) { key = Create(keyName, software); }
            using (key) return new WindowsDeviceKey(key);
        }
    }

    public byte[] GetPublicKey() => _signer.ExportSubjectPublicKeyInfo();

    public byte[] SignChallenge(string hostKey, string nonce, string streamCertificate)
    {
        if (!DeviceProof.IsFingerprint(hostKey) || !DeviceProof.IsFingerprint(nonce) ||
            !DeviceProof.IsFingerprint(streamCertificate))
            throw new ArgumentException("Invalid device access challenge.");
        return _signer.SignData(DeviceProof.Transcript(hostKey, nonce, streamCertificate),
            HashAlgorithmName.SHA256, DSASignatureFormat.Rfc3279DerSequence);
    }

    public void Dispose() => _signer.Dispose();

    private static bool Exists(string name, CngProvider provider)
    {
        try { return CngKey.Exists(name, provider); }
        catch (CryptographicException) when (provider == CngProvider.MicrosoftPlatformCryptoProvider) { return false; }
    }

    private static WindowsDeviceKey Open(string name, CngProvider provider)
    {
        using var key = CngKey.Open(name, provider);
        return new(key);
    }

    private static CngKey Create(string name, CngProvider provider) =>
        CngKey.Create(CngAlgorithm.ECDsaP256, name, new CngKeyCreationParameters
        {
            Provider = provider,
            ExportPolicy = CngExportPolicies.None,
            KeyUsage = CngKeyUsages.Signing,
            KeyCreationOptions = CngKeyCreationOptions.None
        });
}
