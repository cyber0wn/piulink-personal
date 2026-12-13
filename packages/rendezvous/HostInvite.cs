using System.Net;
using System.IO;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Net.Http.Json;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Xml.Linq;

namespace PiuLink.Rendezvous;

public sealed record HostInvite(string Room, Guid HostId, string ServiceBase = HostInvite.Base,
    string? HostKey = null, string? AccessSecret = null, string? LocalHints = null)
{
    public const string Base = "https://atipiu.org:8443/piulink/";
    public string Link => $"{ServiceBase}join#{Room}.{HostId:D}" +
        (HostKey is null ? "" : $".{HostKey}.{AccessSecret}.{LocalHints}");
    public bool IsDirectOnly => LocalHints?.Split('~').Any(hint => ParseHint(hint) is { Port: > 0 }) == true;

    public override string ToString() => HostId.ToString("D");
    public static string NormalizeService(string value)
    {
        value = value.Trim();
        // 允许直接输入 IP:端口（无协议头时默认补 http:// 方便纯 IP 部署）
        if (!value.Contains("://", StringComparison.Ordinal) && value.Length > 0)
            value = "http://" + value;
        if (!Uri.TryCreate(value, UriKind.Absolute, out var uri) ||
            (uri.Scheme != "https" && uri.Scheme != "http") ||
            string.IsNullOrEmpty(uri.Host) || uri.UserInfo.Length != 0 || value.IndexOfAny(['?', '#', '\\', '@']) >= 0 ||
            uri.AbsolutePath.TrimEnd('/') is not ("" or "/piulink"))
            throw new FormatException("请填写有效的 HTTP 或 HTTPS 服务地址，例如 http://1.2.3.4:5086/piulink/。");
        return uri.GetLeftPart(UriPartial.Authority) + "/piulink/";
    }
    internal static readonly HttpClient DirectoryClient = new(new HttpClientHandler { AllowAutoRedirect = false })
        { Timeout = TimeSpan.FromSeconds(10), MaxResponseContentBufferSize = 4096 };
    private static readonly HttpClient Direct = new(new HttpClientHandler { AllowAutoRedirect = false, UseProxy = false })
        { Timeout = TimeSpan.FromSeconds(3), MaxResponseContentBufferSize = 32768 };

    public static HostInvite? Parse(string input)
    {
        var value = input.Trim();
        if (!value.Contains("://", StringComparison.Ordinal)) return null;
        int marker = value.IndexOf("/piulink/join#", StringComparison.Ordinal);
        if (marker < 0) throw new FormatException("请输入完整的 Host 邀请链接。");
        var service = NormalizeService(value[..marker]);
        var authority = value[..marker];
        var fragment = value[(marker + "/piulink/join#".Length)..];
        // IPv4 hints contain dots. Split only the four fixed separators.
        var parts = fragment.Split('.', 5);
        if (new Uri(authority).AbsolutePath == "/" && parts.Length is 2 or 5 &&
            Regex.IsMatch(parts[0], "^[0-9a-f]{64}$") && Guid.TryParseExact(parts[1], "D", out var id))
        {
            if (parts.Length == 2) return new(parts[0], id, service);
            if (Regex.IsMatch(parts[2], "^[0-9A-F]{64}$") && Regex.IsMatch(parts[3], "^[0-9A-F]{64}$") &&
                parts[4].Length <= 192 && parts[4].Split('~').Length <= 4 &&
                (parts[4].Length == 0 || parts[4].Split('~').All(hint => ParseHint(hint) is not null)))
                return new(parts[0], id, service, parts[2], parts[3], parts[4]);
        }
        throw new FormatException("请输入从 PiuLink Host 复制的完整邀请链接。");
    }

    public static HostInvite FromOwner(string owner, Guid id, string serviceBase = Base) => new(
        Convert.ToHexString(SHA256.HashData(Encoding.ASCII.GetBytes($"{owner}\n{id:D}"))).ToLowerInvariant(), id, NormalizeService(serviceBase));

    public HostInvite WithDeviceAccess(string owner, string hostKey, IEnumerable<IPAddress> addresses, int? port = null)
    {
        var key = Convert.FromHexString(owner);
        try
        {
            var secret = Convert.ToHexString(HMACSHA256.HashData(key,
                Encoding.ASCII.GetBytes($"piulink-device-invite-v1\n{HostId:D}")));
            var customPort = port is >= 1024 and <= 65514 && port != 48989 ? port : null;
            var local = string.Join('~', addresses.Where(IsLocalHint).Distinct().Take(4).Select(address =>
                customPort is int p
                    ? (address.AddressFamily == AddressFamily.InterNetworkV6 ? $"[{address}]:{p}" : $"{address}:{p}")
                    : address.ToString()));
            return this with { HostKey = hostKey, AccessSecret = secret, LocalHints = local };
        }
        finally { CryptographicOperations.ZeroMemory(key); }
    }

    private static IPEndPoint? ParseHint(string hint)
    {
        if (hint.Length == 0 || hint.Contains('%') || hint.Any(char.IsWhiteSpace))
            return null;
        if (hint[0] != '[' && IPAddress.TryParse(hint, out var bareIp))
            return IsLocalHint(bareIp) ? new IPEndPoint(bareIp, 0) : null;

        bool bracketed = hint[0] == '[';
        int separator = hint.LastIndexOf(':');
        int addressEnd = bracketed ? separator - 1 : separator;
        if (addressEnd <= 0 || (bracketed && hint[addressEnd] != ']'))
            return null;
        string address = hint[(bracketed ? 1 : 0)..addressEnd];
        string portText = hint[(separator + 1)..];
        if (!portText.All(char.IsAsciiDigit) || !int.TryParse(portText, out int port) || port is < 1024 or > 65514 ||
            !IPAddress.TryParse(address, out var ip) || !IsLocalHint(ip) ||
            (bracketed ? ip.AddressFamily != AddressFamily.InterNetworkV6 :
                ip.AddressFamily != AddressFamily.InterNetwork || ip.ToString() != address))
            return null;
        return new IPEndPoint(ip, port);
    }

    private static bool IsLocalHint(IPAddress ip)
    {
        if (!IsCandidate(ip) || ip.IsIPv4MappedToIPv6) return false;
        var b = ip.GetAddressBytes();
        return ip.AddressFamily == AddressFamily.InterNetwork
            ? b[0] == 10 || (b[0] == 172 && b[1] is >= 16 and <= 31) ||
                (b[0] == 192 && b[1] == 168) || (b[0] == 100 && b[1] is >= 64 and <= 127)
            : (b[0] & 0xfe) == 0xfc;
    }
    internal HttpRequestMessage Post(string verb, string credential, int version = 1)
    {
        var message = new HttpRequestMessage(HttpMethod.Post, $"{ServiceBase}v{version}/{verb}");
        message.Headers.Authorization = new AuthenticationHeaderValue("Bearer", credential);
        return message;
    }

    public static bool IsCandidate(IPAddress ip)
    {
        if (ip.IsIPv4MappedToIPv6) ip = ip.MapToIPv4();
        if (IPAddress.IsLoopback(ip)) return false;
        var b = ip.GetAddressBytes();
        return ip.AddressFamily == AddressFamily.InterNetwork
            ? b[0] is > 0 and < 224 && !(b[0] == 169 && b[1] == 254)
            : ip.ScopeId == 0 && (b[0] >> 5 == 1 || (b[0] & 0xfe) == 0xfc);
    }

    public static Task<Guid> ReadHostIdAsync(IPAddress ip, CancellationToken token) =>
        ReadHostIdAsync(ip, (int?)null, token);

    public static async Task<Guid> ReadHostIdAsync(IPAddress ip, int? preferredPort, CancellationToken token)
    {
        foreach (int port in ProbePorts(preferredPort))
        {
            if (await TryReadHostIdAsync(Direct, new IPEndPoint(ip, port), token).ConfigureAwait(false) is { } id)
                return id;
        }
        throw new InvalidDataException("地址上的服务没有返回有效的 Sunshine 主机标识。");
    }

    public static async Task<Guid> ReadHostIdAsync(IPAddress ip, int port, CancellationToken token) =>
        await TryReadHostIdAsync(Direct, new IPEndPoint(ip, port), token).ConfigureAwait(false)
        ?? throw new InvalidDataException("地址上的服务没有返回有效的 Sunshine 主机标识。");

    private static async Task<Guid?> TryReadHostIdAsync(HttpClient client, IPEndPoint endpoint, CancellationToken token)
    {
        try
        {
            var url = new UriBuilder("http", endpoint.Address.ToString(), endpoint.Port, "serverinfo").Uri;
            var xml = XDocument.Parse(await client.GetStringAsync(url, token).ConfigureAwait(false));
            return xml.Root?.Attribute("status_code")?.Value == "200" &&
                Guid.TryParse(xml.Root.Element("uniqueid")?.Value, out var id) ? id : null;
        }
        catch (Exception ex) when (!token.IsCancellationRequested && ex is HttpRequestException or
            IOException or OperationCanceledException or System.Xml.XmlException)
        {
            return null;
        }
    }

    private static IEnumerable<int> ProbePorts(int? preferredPort) =>
        new[] { preferredPort ?? 48989, 48989, 47989 }.Distinct();

    internal async Task<IPEndPoint?> ProbeAsync(HttpClient client, IPAddress ip, int? preferredPort, CancellationToken token)
    {
        foreach (int port in ProbePorts(preferredPort))
        {
            var endpoint = new IPEndPoint(ip, port);
            if (await TryReadHostIdAsync(client, endpoint, token).ConfigureAwait(false) == HostId)
                return endpoint;
        }
        return null;
    }

    private async Task<IPEndPoint?> ProbeHintAsync(HttpClient client, IPEndPoint hint, int? preferredPort, CancellationToken token)
    {
        if (hint.Port == 0)
            return await ProbeAsync(client, hint.Address, preferredPort, token).ConfigureAwait(false);
        return await TryReadHostIdAsync(client, hint, token).ConfigureAwait(false) == HostId ? hint : null;
    }

    public Task<string> ResolveAsync(string? cached, CancellationToken token,
        Func<CancellationToken,Task<string>>? punch = null, int? preferredPort = null) =>
        ResolveWithClientsAsync(cached, token, Direct, DirectoryClient, punch, preferredPort);

    internal async Task<string> ResolveWithClientsAsync(string? cached, CancellationToken token,
        HttpClient direct, HttpClient directory, Func<CancellationToken,Task<string>>? punch = null, int? preferredPort = null)
    {
        token.ThrowIfCancellationRequested();
        var hints = string.IsNullOrEmpty(LocalHints)
            ? []
            : LocalHints.Split('~').Select(hint => ParseHint(hint) ??
                throw new FormatException("邀请包含无效的直连地址。")).ToArray();
        bool directOnly = hints.Any(hint => hint.Port != 0);
        IPEndPoint? previous = null;
        if (IPAddress.TryParse(cached?.Trim('[', ']'), out var previousIp))
            previous = new IPEndPoint(previousIp, 0);
        else if (cached is not null && IPEndPoint.TryParse(cached, out var explicitEndpoint))
            previous = explicitEndpoint;
        if (!directOnly && previous is not null && IsCandidate(previous.Address) &&
            await ProbeAsync(direct, previous.Address, previous.Port == 0 ? preferredPort : previous.Port, token)
                .ConfigureAwait(false) is { } matched)
            return matched.ToString();

        if (hints.Length > 0)
        {
            using var stopHints = CancellationTokenSource.CreateLinkedTokenSource(token);
            var pendingHints = hints.Select(hint => ProbeHintAsync(direct, hint, preferredPort, stopHints.Token)).ToList();
            try
            {
                while (pendingHints.Count > 0)
                {
                    var task = await Task.WhenAny(pendingHints).ConfigureAwait(false);
                    pendingHints.Remove(task);
                    if (await task.ConfigureAwait(false) is { } candidate)
                        return candidate.ToString();
                }
            }
            finally { stopHints.Cancel(); }
        }
        token.ThrowIfCancellationRequested();
        if (directOnly)
            throw new IOException("无法连接邀请中的主机地址和端口。请确认与主机处于同一局域网或虚拟组网。");

        Presence? info;
        try
        {
            using var request = Post("resolve", Room);
            using var response = await directory.SendAsync(request, token).ConfigureAwait(false);
            if (response.StatusCode == HttpStatusCode.NotFound)
                throw new HttpRequestException("邀请已关闭或 Host 离线。请在 Host 上检查邀请状态。", null, response.StatusCode);
            response.EnsureSuccessStatusCode();
            info = await response.Content.ReadFromJsonAsync<Presence>(cancellationToken: token).ConfigureAwait(false);
        }
        catch (Exception failure) when (punch != null && !token.IsCancellationRequested &&
            failure is OperationCanceledException or
                HttpRequestException { StatusCode: null or HttpStatusCode.RequestTimeout or HttpStatusCode.BadGateway
                    or HttpStatusCode.ServiceUnavailable or HttpStatusCode.GatewayTimeout })
        {
            // The address directory and the authenticated punch exchange use separate requests.
            return await punch(token).ConfigureAwait(false);
        }
        if (info?.HostId != HostId || info.Addresses is not { Length: > 0 and <= 13 })
            throw new InvalidDataException("邀请与服务返回的 Host 信息不符。");
        using var stop = CancellationTokenSource.CreateLinkedTokenSource(token);
        var pending = info.Addresses.Select(s => IPAddress.TryParse(s, out var ip) ? ip : null)
            .OfType<IPAddress>().Where(IsCandidate).Distinct().Select(ip => ProbeAsync(direct, ip, preferredPort, stop.Token)).ToList();
        try
        {
            while (pending.Count > 0)
            {
                var task = await Task.WhenAny(pending).ConfigureAwait(false);
                pending.Remove(task);
                if (await task.ConfigureAwait(false) is { } ip) return ip.ToString();
            }
        }
        finally { stop.Cancel(); }
        token.ThrowIfCancellationRequested();
        if (punch != null) return await punch(token).ConfigureAwait(false);
        throw new InvalidOperationException("Host 已登记，但当前网络无法直连。可使用同一局域网、虚拟组网或已可达的公网地址。");
    }

    internal sealed record Presence(Guid HostId, string[] Addresses);
}
