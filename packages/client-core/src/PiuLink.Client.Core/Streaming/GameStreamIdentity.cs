using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;

namespace PiuLink.Client.Core.Streaming;

public sealed class GameStreamIdentity : IDisposable
{
    private const string CertificateFile = "client-certificate.pem";
    private const string PrivateKeyFile = "client-private-key.pem";
    private const string UniqueIdFile = "unique-id.txt";

    private GameStreamIdentity(string directory, X509Certificate2 certificate, string uniqueId)
    {
        Directory = directory;
        Certificate = certificate;
        UniqueId = uniqueId;
    }

    public string Directory { get; }
    public X509Certificate2 Certificate { get; }
    public string UniqueId { get; }
    public byte[] PemCertificate => System.Text.Encoding.ASCII.GetBytes(Certificate.ExportCertificatePem());
    public void Dispose() => Certificate.Dispose();

    public static GameStreamIdentity LoadOrCreate(string? directory = null)
    {
        directory ??= Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "PiuLink", "GameStream");
        directory = Path.TrimEndingDirectorySeparator(Path.GetFullPath(directory));
        var lockPath = OperatingSystem.IsWindows() ? directory.ToUpperInvariant() : directory;
        using var identityLock = new Mutex(false, "PiuLink-GameStream-" + Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(lockPath))));
        try
        {
            if (!identityLock.WaitOne(TimeSpan.FromSeconds(15)))
                throw new IOException("Timed out waiting for the local GameStream identity.");
        }
        catch (AbandonedMutexException)
        {
            // The previous process exited while initializing the identity. Inspect the files under the acquired lock.
        }
        try { return LoadOrCreateLocked(directory); }
        finally { identityLock.ReleaseMutex(); }
    }

    private static GameStreamIdentity LoadOrCreateLocked(string directory)
    {
        System.IO.Directory.CreateDirectory(directory);
        var certPath = Path.Combine(directory, CertificateFile);
        var keyPath = Path.Combine(directory, PrivateKeyFile);
        var idPath = Path.Combine(directory, UniqueIdFile);
        if (!File.Exists(certPath) || !File.Exists(keyPath))
        {
            using var rsa = RSA.Create(2048);
            var request = new CertificateRequest("CN=NVIDIA GameStream Client", rsa, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
            using var created = request.CreateSelfSigned(DateTimeOffset.UtcNow.AddMinutes(-5), DateTimeOffset.UtcNow.AddYears(20));
            WriteAtomically(certPath, created.ExportCertificatePem());
            WriteAtomically(keyPath, rsa.ExportPkcs8PrivateKeyPem());
        }
        var certificate = X509Certificate2.CreateFromPemFile(certPath, keyPath);
        try
        {
            if (OperatingSystem.IsWindows())
            {
                var persisted = PersistForSchannel(certificate);
                certificate.Dispose();
                certificate = persisted;
            }
            var uniqueId = File.Exists(idPath) ? File.ReadAllText(idPath).Trim() : "";
            if (uniqueId.Length == 0)
            {
                uniqueId = Convert.ToHexString(RandomNumberGenerator.GetBytes(8));
                WriteAtomically(idPath, uniqueId);
            }
            return new GameStreamIdentity(directory, certificate, uniqueId);
        }
        catch
        {
            certificate.Dispose();
            throw;
        }
    }

    private static void WriteAtomically(string path, string contents)
    {
        var temporary = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try
        {
            File.WriteAllText(temporary, contents);
            File.Move(temporary, path, overwrite: true);
        }
        finally { File.Delete(temporary); }
    }

    private static X509Certificate2 PersistForSchannel(X509Certificate2 certificate)
    {
        var password = Convert.ToHexString(RandomNumberGenerator.GetBytes(16));
#pragma warning disable SYSLIB0057
        return new X509Certificate2(certificate.Export(X509ContentType.Pkcs12, password), password,
            X509KeyStorageFlags.UserKeySet | X509KeyStorageFlags.Exportable);
#pragma warning restore SYSLIB0057
    }
}
