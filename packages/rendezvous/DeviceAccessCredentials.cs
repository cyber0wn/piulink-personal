using System.IO;
using System.Net;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Net.Http.Json;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;

namespace PiuLink.Rendezvous;

/// <summary>
/// 提供 RustDesk 风格的 9 位设备 ID 派生、双模式密码摘要计算及服务端注册/解析接口
/// </summary>
public static partial class DeviceIdProtocol
{
    [GeneratedRegex("^[1-9][0-9]{8}$")]
    private static partial Regex DeviceIdPattern();

    /// <summary>
    /// 清理空格与短横线并校验 9 位设备 ID（首位不为 0）
    /// </summary>
    /// <param name="raw">用户输入的原始设备 ID 文本</param>
    /// <returns>规范化后的 9 位纯数字设备 ID</returns>
    public static string NormalizeDeviceId(string raw)
    {
        var cleaned = raw.Trim().Replace(" ", "").Replace("-", "");
        if (!DeviceIdPattern().IsMatch(cleaned))
            throw new FormatException("请输入 9 位数字设备 ID。");
        return cleaned;
    }

    /// <summary>
    /// 将 9 位设备 ID 格式化为 3-3-3 空格分组展示（如 384 912 605）
    /// </summary>
    /// <param name="deviceId">9 位设备 ID</param>
    /// <returns>格式化后的展示字符串</returns>
    public static string FormatDeviceId(string deviceId)
    {
        var clean = NormalizeDeviceId(deviceId);
        return $"{clean[..3]} {clean[3..6]} {clean[6..9]}";
    }

    /// <summary>
    /// 基于 Host 持有者凭据与 HostId 确定性派生 9 位数字设备 ID（与 Go/Rust 算法一致）
    /// </summary>
    /// <param name="owner">64 位十六进制持有者凭据</param>
    /// <param name="hostId">Host 的 UUID</param>
    /// <returns>9 位纯数字设备 ID</returns>
    public static string DeriveDeviceId(string owner, Guid hostId)
    {
        // 1. 计算 SHA-256 摘要
        var hash = SHA256.HashData(Encoding.ASCII.GetBytes($"piulink-device-id-v1\n{owner}\n{hostId:D}"));
        // 2. 取前 8 字节大端无符号整数映射到 [100000000, 999999999]
        ulong num = 0;
        for (int i = 0; i < 8; i++)
            num = (num << 8) | hash[i];
        ulong id = 100_000_000UL + (num % 900_000_000UL);
        return id.ToString("D9");
    }

    /// <summary>
    /// 计算指定设备 ID 与密码模式（fixed 或 temp）的 SHA-256 校验摘要
    /// </summary>
    /// <param name="deviceId">9 位设备 ID</param>
    /// <param name="mode">密码模式（fixed 或 temp）</param>
    /// <param name="password">明文密码</param>
    /// <returns>64 位小写十六进制摘要</returns>
    public static string ComputePasswordVerifier(string deviceId, string mode, string password)
    {
        var cleanId = NormalizeDeviceId(deviceId);
        var hash = SHA256.HashData(Encoding.UTF8.GetBytes($"piulink-pwd-v1\n{cleanId}\n{mode}\n{password}"));
        return Convert.ToHexString(hash).ToLowerInvariant();
    }

    /// <summary>
    /// 生成 6 位随机数字临时密码
    /// </summary>
    /// <returns>6 位随机数字字符串</returns>
    public static string GenerateTempPassword()
    {
        int value = RandomNumberGenerator.GetInt32(100_000, 1_000_000);
        return value.ToString("D6");
    }

    /// <summary>
    /// Host 向自建信令服务注册或续期 9 位设备 ID 与双模式密码摘要
    /// </summary>
    /// <param name="serviceBase">信令服务基础 URL</param>
    /// <param name="owner">Host 持有者凭据</param>
    /// <param name="deviceId">9 位设备 ID（为空时由服务端派生）</param>
    /// <param name="hostId">Host UUID</param>
    /// <param name="addresses">候选 IP 列表</param>
    /// <param name="fixedPassword">可选固定密码（空表示未启用）</param>
    /// <param name="tempPassword">可选临时密码（空表示未启用）</param>
    /// <param name="hostKey">可选 Host 公钥指纹</param>
    /// <param name="token">取消令牌</param>
    /// <returns>服务端确认的注册结果</returns>
    public static async Task<DeviceRegisterResult> RegisterAsync(
        string serviceBase,
        string owner,
        string? deviceId,
        Guid hostId,
        IEnumerable<IPAddress> addresses,
        string? fixedPassword,
        string? tempPassword,
        string? hostKey = null,
        CancellationToken token = default)
    {
        // 1. 确定设备 ID 并仅计算密码摘要（不上传明文密码）
        var resolvedId = string.IsNullOrWhiteSpace(deviceId)
            ? DeriveDeviceId(owner, hostId)
            : NormalizeDeviceId(deviceId);
        var fixedVerifier = string.IsNullOrWhiteSpace(fixedPassword)
            ? ""
            : ComputePasswordVerifier(resolvedId, "fixed", fixedPassword.Trim());
        var tempVerifier = string.IsNullOrWhiteSpace(tempPassword)
            ? ""
            : ComputePasswordVerifier(resolvedId, "temp", tempPassword.Trim());
        if (fixedVerifier.Length == 0 && tempVerifier.Length == 0)
            throw new InvalidOperationException("请至少启用固定密码或临时密码中的一种。");

        // 2. 组装并发送注册请求
        var normalizedBase = HostInvite.NormalizeService(serviceBase);
        using var req = new HttpRequestMessage(HttpMethod.Post, $"{normalizedBase}v1/device/register");
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", owner);
        req.Content = JsonContent.Create(new DeviceRegisterPayload(
            resolvedId,
            hostId.ToString("D"),
            addresses.Where(HostInvite.IsCandidate).Select(a => a.ToString()).Distinct().Take(12).ToArray(),
            hostKey ?? "",
            fixedVerifier,
            tempVerifier));

        using var resp = await HostInvite.DirectoryClient.SendAsync(req, token).ConfigureAwait(false);
        resp.EnsureSuccessStatusCode();
        return await resp.Content.ReadFromJsonAsync<DeviceRegisterResult>(cancellationToken: token).ConfigureAwait(false)
            ?? throw new InvalidDataException("服务端返回了空的设备注册响应。");
    }

    /// <summary>
    /// 客户端使用 9 位设备 ID 与密码解析目标 Host 信息并获取免弹窗票据
    /// </summary>
    /// <param name="serviceBase">信令服务基础 URL</param>
    /// <param name="rawDeviceId">用户输入的 9 位设备 ID</param>
    /// <param name="password">用户输入的固定或临时密码</param>
    /// <param name="token">取消令牌</param>
    /// <returns>包含 HostInvite、中继状态与免弹窗授权票据的解析结果</returns>
    public static async Task<DeviceResolveResult> ResolveAsync(
        string serviceBase,
        string rawDeviceId,
        string password,
        CancellationToken token = default)
    {
        // 1. 规范化 ID 并本地计算双模式密码摘要
        var deviceId = NormalizeDeviceId(rawDeviceId);
        var pwd = password.Trim();
        if (pwd.Length == 0)
            throw new FormatException("请输入连接密码。");

        var normalizedBase = HostInvite.NormalizeService(serviceBase);
        using var req = new HttpRequestMessage(HttpMethod.Post, $"{normalizedBase}v1/device/resolve");
        req.Content = JsonContent.Create(new DeviceResolvePayload(
            deviceId,
            ComputePasswordVerifier(deviceId, "fixed", pwd),
            ComputePasswordVerifier(deviceId, "temp", pwd)));

        // 2. 请求解析并按状态码抛出清晰错误提示
        using var resp = await HostInvite.DirectoryClient.SendAsync(req, token).ConfigureAwait(false);
        if (resp.StatusCode == HttpStatusCode.Unauthorized)
            throw new UnauthorizedAccessException("连接密码错误。");
        if (resp.StatusCode == HttpStatusCode.NotFound)
            throw new KeyNotFoundException("目标设备未在线或设备 ID 不存在。");
        if (resp.StatusCode == HttpStatusCode.TooManyRequests)
            throw new InvalidOperationException("密码错误次数过多，请稍后再试。");
        resp.EnsureSuccessStatusCode();

        var dto = await resp.Content.ReadFromJsonAsync<DeviceResolveDto>(cancellationToken: token).ConfigureAwait(false)
            ?? throw new InvalidDataException("服务端返回了空的设备解析响应。");
        var invite = new HostInvite(dto.Room, Guid.Parse(dto.HostId), normalizedBase,
            string.IsNullOrEmpty(dto.HostKey) ? null : dto.HostKey);
        return new DeviceResolveResult(
            dto.DeviceId,
            invite,
            dto.Addresses,
            dto.AuthMode,
            dto.AccessGrant,
            dto.RelayAddr,
            dto.RelayEnabled);
    }

    private sealed record DeviceRegisterPayload(
        [property: JsonPropertyName("deviceId")] string DeviceId,
        [property: JsonPropertyName("hostId")] string HostId,
        [property: JsonPropertyName("addresses")] string[] Addresses,
        [property: JsonPropertyName("hostKey")] string HostKey,
        [property: JsonPropertyName("fixedVerifier")] string FixedVerifier,
        [property: JsonPropertyName("tempVerifier")] string TempVerifier);

    private sealed record DeviceResolvePayload(
        [property: JsonPropertyName("deviceId")] string DeviceId,
        [property: JsonPropertyName("fixedVerifier")] string FixedVerifier,
        [property: JsonPropertyName("tempVerifier")] string TempVerifier);

    private sealed record DeviceResolveDto(
        [property: JsonPropertyName("deviceId")] string DeviceId,
        [property: JsonPropertyName("room")] string Room,
        [property: JsonPropertyName("hostId")] string HostId,
        [property: JsonPropertyName("addresses")] string[] Addresses,
        [property: JsonPropertyName("hostKey")] string? HostKey,
        [property: JsonPropertyName("authMode")] string AuthMode,
        [property: JsonPropertyName("accessGrant")] string AccessGrant,
        [property: JsonPropertyName("relayAddr")] string? RelayAddr,
        [property: JsonPropertyName("relayEnabled")] bool RelayEnabled);
}

public sealed record DeviceRegisterResult(
    [property: JsonPropertyName("deviceId")] string DeviceId,
    [property: JsonPropertyName("room")] string Room,
    [property: JsonPropertyName("relayAddr")] string? RelayAddr,
    [property: JsonPropertyName("relayEnabled")] bool RelayEnabled);

public sealed record DeviceResolveResult(
    string DeviceId,
    HostInvite Invite,
    string[] Addresses,
    string AuthMode,
    string AccessGrant,
    string? RelayAddr,
    bool RelayEnabled);
