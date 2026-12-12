using System.Security.Cryptography;
using System.Text.Json;
using Microsoft.Win32;
using PiuLink.Rendezvous;

namespace PiuLink.Host.Services;

internal sealed record PastInvite(string Link, DateTimeOffset Created);

internal static class InvitePreferences
{
    private const string Key = @"Software\ATIPiu Labs\PiuLink Host";
    private static string _tempPassword = DeviceIdProtocol.GenerateTempPassword();

    internal static string Service
    {
        get { using var key = Registry.CurrentUser.OpenSubKey(Key); return HostInvite.NormalizeService(key?.GetValue("InviteService") as string ?? HostInvite.Base); }
        set { using var key = Registry.CurrentUser.CreateSubKey(Key); key.SetValue("InviteService", HostInvite.NormalizeService(value)); }
    }

    /// <summary>
    /// 读取或设置 DPAPI 加密存储的长期固定密码（留空表示关闭固定密码）
    /// </summary>
    internal static string FixedPassword
    {
        get
        {
            using var key = Registry.CurrentUser.OpenSubKey(Key);
            if (key?.GetValue("FixedPassword") is not byte[] bytes || bytes.Length == 0) return "";
            try { return System.Text.Encoding.UTF8.GetString(ProtectedData.Unprotect(bytes, null, DataProtectionScope.CurrentUser)); }
            catch { return ""; }
        }
        set
        {
            var trimmed = (value ?? "").Trim();
            using var key = Registry.CurrentUser.CreateSubKey(Key);
            if (trimmed.Length == 0)
            {
                key.DeleteValue("FixedPassword", false);
                return;
            }
            var encrypted = ProtectedData.Protect(System.Text.Encoding.UTF8.GetBytes(trimmed), null, DataProtectionScope.CurrentUser);
            key.SetValue("FixedPassword", encrypted, RegistryValueKind.Binary);
        }
    }

    /// <summary>
    /// 获取当前进程生命周期内的 6 位临时密码
    /// </summary>
    internal static string TempPassword => _tempPassword;

    /// <summary>
    /// 重新生成 6 位随机临时密码
    /// </summary>
    /// <returns>新生成的 6 位临时密码</returns>
    internal static string RefreshTempPassword()
    {
        _tempPassword = DeviceIdProtocol.GenerateTempPassword();
        return _tempPassword;
    }

    /// <summary>
    /// 判断本机是否已启用固定密码或临时密码鉴权
    /// </summary>
    internal static bool HasActivePassword => !string.IsNullOrWhiteSpace(FixedPassword) || !string.IsNullOrWhiteSpace(_tempPassword);

    internal static List<PastInvite> History()
    {
        using var key = Registry.CurrentUser.OpenSubKey(Key);
        if (key?.GetValue("InviteHistory") is not byte[] bytes) return [];
        return JsonSerializer.Deserialize<List<PastInvite>>(ProtectedData.Unprotect(bytes, null, DataProtectionScope.CurrentUser)) ?? [];
    }
    internal static void Remember(string link)
    {
        var items = History();
        if (items.Any(i => i.Link == link)) return;
        items.Insert(0, new(link, DateTimeOffset.Now));
        using var key = Registry.CurrentUser.CreateSubKey(Key);
        key.SetValue("InviteHistory", ProtectedData.Protect(JsonSerializer.SerializeToUtf8Bytes(items.Take(20)), null,
            DataProtectionScope.CurrentUser), RegistryValueKind.Binary);
    }
    internal static void ClearHistory()
    {
        using var key = Registry.CurrentUser.OpenSubKey(Key, true);
        key?.DeleteValue("InviteHistory", false);
    }
}
