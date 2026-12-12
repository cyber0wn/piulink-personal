using System.Runtime.InteropServices;
using System.Runtime.Versioning;
using System.Security.Cryptography;
using System.Text;

namespace PiuLink.Client.Core.Storage;

public static class UnlockCredentialStore
{
    private const string MacServiceName = "org.atipiu.piulink.unlock";
    private const int MaxCredentialChars = 128;
    private const string BoundMacService = MacServiceName + ".paired-v2";
    internal sealed record BoundCredential(Guid HostId, string Fingerprint, string Value);

    public static bool HasBoundMac(Guid profile) => OperatingSystem.IsMacOS() && ReadBoundMac(profile) != null;

    internal static BoundCredential? ReadBoundMac(Guid profile)
    {
        if (!OperatingSystem.IsMacOS() || !TryLoadMac(profile, out string stored, BoundMacService)) return null;
        var parts = stored.Split('|', 3);
        return parts.Length == 3 && Guid.TryParseExact(parts[0], "D", out var host) &&
            parts[1].Length == 64 && parts[1].All(Uri.IsHexDigit) && IsValidCredential(parts[2])
            ? new(host, parts[1], parts[2]) : null;
    }

    internal static void SaveBoundMac(Guid profile, Guid host, string fingerprint, string value)
    {
        if (!OperatingSystem.IsMacOS() || profile == Guid.Empty || host == Guid.Empty ||
            fingerprint.Length != 64 || !fingerprint.All(Uri.IsHexDigit) || !IsValidCredential(value))
            throw new ArgumentException("主机身份或解锁凭据无效。");
        SaveMac(profile, $"{host:D}|{fingerprint}|{value}", BoundMacService);
    }

    public static bool IsValidCredential(string? credential) =>
        !string.IsNullOrEmpty(credential)
        && credential.Length <= MaxCredentialChars
        && !credential.Contains('\0');

    public static bool Has(Guid hostId) =>
        TryLoad(hostId, out _);

    public static bool TryLoad(Guid hostId, out string credential)
    {
        credential = string.Empty;
        if (hostId == Guid.Empty) return false;
        if (OperatingSystem.IsMacOS()) return TryLoadMac(hostId, out credential);
        return TryLoadFile(DefaultDirectory(), hostId, out credential);
    }

    public static void Save(Guid hostId, string credential)
    {
        if (hostId == Guid.Empty) throw new ArgumentException("无效的主机标识。", nameof(hostId));
        if (!IsValidCredential(credential))
            throw new ArgumentException("解锁密码不能为空、包含空字符或超过 128 个字符。", nameof(credential));

        if (OperatingSystem.IsMacOS()) SaveMac(hostId, credential);
        else SaveFile(DefaultDirectory(), hostId, credential);
    }

    public static void Remove(Guid hostId)
    {
        if (hostId == Guid.Empty) return;
        if (OperatingSystem.IsMacOS())
        {
            RemoveMac(hostId, BoundMacService);
            RemoveMac(hostId);
        }
        else RemoveFile(DefaultDirectory(), hostId);
    }

    internal static bool HasInDirectory(string directory, Guid hostId) =>
        TryLoadFile(directory, hostId, out _);

    internal static void SaveToDirectory(string directory, Guid hostId, string credential)
    {
        if (hostId == Guid.Empty) throw new ArgumentException("无效的主机标识。", nameof(hostId));
        if (!IsValidCredential(credential))
            throw new ArgumentException("解锁密码不能为空、包含空字符或超过 128 个字符。", nameof(credential));
        SaveFile(directory, hostId, credential);
    }

    internal static bool TryLoadFromDirectory(string directory, Guid hostId, out string credential) =>
        TryLoadFile(directory, hostId, out credential);

    internal static void RemoveFromDirectory(string directory, Guid hostId) =>
        RemoveFile(directory, hostId);

    private static string DefaultDirectory()
    {
        var baseDir = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        if (string.IsNullOrWhiteSpace(baseDir))
            baseDir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".local", "share");
        return Path.Combine(baseDir, "PiuLink", "unlock");
    }

    private static string CredentialPath(string directory, Guid hostId) =>
        Path.Combine(directory, $"{hostId:D}.cred");

    private static void SaveFile(string directory, Guid hostId, string credential)
    {
        Directory.CreateDirectory(directory);
        if (!OperatingSystem.IsWindows())
            TrySetUnixDirectoryMode(directory);
        var path = CredentialPath(directory, hostId);
        var temp = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
        var plain = Encoding.UTF8.GetBytes(credential);
        try
        {
            byte[] payload;
            if (OperatingSystem.IsWindows())
            {
                payload = ProtectWindows(plain);
            }
            else
            {
                payload = plain;
            }
            try
            {
                File.WriteAllBytes(temp, payload);
                if (!OperatingSystem.IsWindows())
                    TrySetUnixFileMode(temp);
                File.Move(temp, path, overwrite: true);
            }
            finally
            {
                if (!ReferenceEquals(payload, plain))
                    CryptographicOperations.ZeroMemory(payload);
            }
        }
        finally
        {
            CryptographicOperations.ZeroMemory(plain);
            try { if (File.Exists(temp)) File.Delete(temp); } catch { }
        }
    }

    private static bool TryLoadFile(string directory, Guid hostId, out string credential)
    {
        credential = string.Empty;
        if (hostId == Guid.Empty) return false;
        var path = CredentialPath(directory, hostId);
        if (!File.Exists(path)) return false;
        byte[]? raw = null;
        byte[]? plain = null;
        try
        {
            raw = File.ReadAllBytes(path);
            if (raw.Length == 0 || raw.Length > 8192) return false;
            plain = OperatingSystem.IsWindows() ? UnprotectWindows(raw) : raw;
            var text = Encoding.UTF8.GetString(plain);
            if (!IsValidCredential(text)) return false;
            credential = text;
            return true;
        }
        catch
        {
            return false;
        }
        finally
        {
            if (plain is not null && !ReferenceEquals(plain, raw))
                CryptographicOperations.ZeroMemory(plain);
            if (raw is not null)
                CryptographicOperations.ZeroMemory(raw);
        }
    }

    private static void RemoveFile(string directory, Guid hostId)
    {
        try
        {
            var path = CredentialPath(directory, hostId);
            if (File.Exists(path)) File.Delete(path);
        }
        catch
        {
        }
    }

    private static byte[] ProtectWindows(byte[] plain) =>
        OperatingSystem.IsWindows()
            ? WinDpapi(plain, protect: true)
            : plain;

    private static byte[] UnprotectWindows(byte[] protectedBytes) =>
        OperatingSystem.IsWindows()
            ? WinDpapi(protectedBytes, protect: false)
            : protectedBytes;

    [StructLayout(LayoutKind.Sequential)]
    private struct CryptBlob
    {
        public uint cbData;
        public IntPtr pbData;
    }

    private const uint CryptProtectUiForbidden = 0x1;

    [DllImport("crypt32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CryptProtectData(
        ref CryptBlob pDataIn,
        IntPtr szDataDescr,
        ref CryptBlob pOptionalEntropy,
        IntPtr pvReserved,
        IntPtr pPromptStruct,
        uint dwFlags,
        out CryptBlob pDataOut);

    [DllImport("crypt32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CryptUnprotectData(
        ref CryptBlob pDataIn,
        IntPtr ppszDataDescr,
        ref CryptBlob pOptionalEntropy,
        IntPtr pvReserved,
        IntPtr pPromptStruct,
        uint dwFlags,
        out CryptBlob pDataOut);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr LocalFree(IntPtr hMem);

    private static byte[] WinDpapi(byte[] input, bool protect)
    {
        var entropyBytes = Encoding.UTF8.GetBytes(MacServiceName);
        var inHandle = GCHandle.Alloc(input, GCHandleType.Pinned);
        var entHandle = GCHandle.Alloc(entropyBytes, GCHandleType.Pinned);
        try
        {
            var inBlob = new CryptBlob { cbData = (uint)input.Length, pbData = inHandle.AddrOfPinnedObject() };
            var entBlob = new CryptBlob { cbData = (uint)entropyBytes.Length, pbData = entHandle.AddrOfPinnedObject() };
            bool ok = protect
                ? CryptProtectData(ref inBlob, IntPtr.Zero, ref entBlob, IntPtr.Zero, IntPtr.Zero, CryptProtectUiForbidden, out var outBlob)
                : CryptUnprotectData(ref inBlob, IntPtr.Zero, ref entBlob, IntPtr.Zero, IntPtr.Zero, CryptProtectUiForbidden, out outBlob);
            if (!ok || outBlob.pbData == IntPtr.Zero)
                throw new CryptographicException(Marshal.GetLastWin32Error());
            try
            {
                var result = new byte[outBlob.cbData];
                Marshal.Copy(outBlob.pbData, result, 0, result.Length);
                for (int i = 0; i < (int)outBlob.cbData; i++)
                    Marshal.WriteByte(outBlob.pbData, i, 0);
                return result;
            }
            finally
            {
                LocalFree(outBlob.pbData);
            }
        }
        finally
        {
            if (inHandle.IsAllocated) inHandle.Free();
            if (entHandle.IsAllocated) entHandle.Free();
        }
    }

    [UnsupportedOSPlatform("windows")]
    private static void TrySetUnixDirectoryMode(string directory)
    {
        try { File.SetUnixFileMode(directory, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute); }
        catch { }
    }

    [UnsupportedOSPlatform("windows")]
    private static void TrySetUnixFileMode(string path)
    {
        try { File.SetUnixFileMode(path, UnixFileMode.UserRead | UnixFileMode.UserWrite); }
        catch { }
    }

    private static void SaveMac(Guid hostId, string credential, string serviceName = MacServiceName)
    {
        var service = Encoding.UTF8.GetBytes(serviceName);
        var account = Encoding.UTF8.GetBytes(hostId.ToString("D"));
        var secret = Encoding.UTF8.GetBytes(credential);
        try
        {
            int status = SecKeychainAddGenericPassword(
                IntPtr.Zero,
                (uint)service.Length, service,
                (uint)account.Length, account,
                (uint)secret.Length, secret,
                out var itemRef);
            if (itemRef != IntPtr.Zero) CFRelease(itemRef);
            if (status == -25299) // errSecDuplicateItem
            {
                status = SecKeychainFindGenericPassword(IntPtr.Zero, (uint)service.Length, service,
                    (uint)account.Length, account, out _, out var data, out itemRef);
                try
                {
                    if (status == 0) status = SecKeychainItemModifyAttributesAndData(itemRef, IntPtr.Zero, (uint)secret.Length, secret);
                }
                finally
                {
                    if (data != IntPtr.Zero) SecKeychainItemFreeContent(IntPtr.Zero, data);
                    if (itemRef != IntPtr.Zero) CFRelease(itemRef);
                }
            }
            if (status != 0)
                throw new InvalidOperationException($"无法写入 macOS 钥匙串（状态 {status}）。");
        }
        finally
        {
            CryptographicOperations.ZeroMemory(secret);
        }
    }

    private static bool TryLoadMac(Guid hostId, out string credential, string serviceName = MacServiceName)
    {
        credential = string.Empty;
        var service = Encoding.UTF8.GetBytes(serviceName);
        var account = Encoding.UTF8.GetBytes(hostId.ToString("D"));
        int status = SecKeychainFindGenericPassword(
            IntPtr.Zero,
            (uint)service.Length, service,
            (uint)account.Length, account,
            out uint length, out var dataPtr, out var itemRef);
        try
        {
            if (status != 0 || dataPtr == IntPtr.Zero || length == 0 || length > 1024)
                return false;
            var bytes = new byte[length];
            try
            {
                Marshal.Copy(dataPtr, bytes, 0, (int)length);
                var text = Encoding.UTF8.GetString(bytes);
                if (serviceName == MacServiceName && !IsValidCredential(text)) return false;
                credential = text;
                return true;
            }
            finally
            {
                CryptographicOperations.ZeroMemory(bytes);
            }
        }
        finally
        {
            if (dataPtr != IntPtr.Zero) SecKeychainItemFreeContent(IntPtr.Zero, dataPtr);
            if (itemRef != IntPtr.Zero) CFRelease(itemRef);
        }
    }

    private static void RemoveMac(Guid hostId, string serviceName = MacServiceName)
    {
        var service = Encoding.UTF8.GetBytes(serviceName);
        var account = Encoding.UTF8.GetBytes(hostId.ToString("D"));
        int status = SecKeychainFindGenericPassword(IntPtr.Zero, (uint)service.Length, service,
            (uint)account.Length, account, out _, out var data, out var item);
        try
        {
            if (status == -25300) return; // errSecItemNotFound
            if (status == 0) status = SecKeychainItemDelete(item);
            if (status != 0) throw new InvalidOperationException($"无法删除 macOS 钥匙串条目（状态 {status}）。");
        }
        finally
        {
            if (data != IntPtr.Zero) SecKeychainItemFreeContent(IntPtr.Zero, data);
            if (item != IntPtr.Zero) CFRelease(item);
        }
    }

    private const string SecurityFramework = "/System/Library/Frameworks/Security.framework/Security";
    private const string CoreFoundationFramework = "/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation";

    [DllImport(SecurityFramework)]
    private static extern int SecKeychainAddGenericPassword(
        IntPtr keychain,
        uint serviceNameLength, byte[] serviceName,
        uint accountNameLength, byte[] accountName,
        uint passwordLength, byte[] passwordData,
        out IntPtr itemRef);

    [DllImport(SecurityFramework)]
    private static extern int SecKeychainFindGenericPassword(
        IntPtr keychainOrArray,
        uint serviceNameLength, byte[] serviceName,
        uint accountNameLength, byte[] accountName,
        out uint passwordLength, out IntPtr passwordData, out IntPtr itemRef);

    [DllImport(SecurityFramework)]
    private static extern int SecKeychainItemDelete(IntPtr itemRef);

    [DllImport(SecurityFramework)]
    private static extern int SecKeychainItemModifyAttributesAndData(IntPtr item, IntPtr attributes, uint length, byte[] data);

    [DllImport(SecurityFramework)]
    private static extern int SecKeychainItemFreeContent(IntPtr attrList, IntPtr data);

    [DllImport(CoreFoundationFramework)]
    private static extern void CFRelease(IntPtr cf);
}
