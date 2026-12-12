using System.Globalization;
using System.Net;
using System.Security.Authentication;
using System.Security.Cryptography.X509Certificates;
using System.Xml;
using System.Xml.Linq;
using PiuLink.Client.Core.Networking;
using PiuLink.Rendezvous;

namespace PiuLink.Client.Core.Streaming;

public sealed class GameStreamRouteIdentityMismatchException(string message) : AuthenticationException(message);

/// <summary>Uses the same paired Host certificate and client identity as the packaged Qt engine.</summary>
public sealed class GameStreamSessionControl : IDisposable
{
    private readonly string _hostId;
    private readonly int? _httpsPort;
    private readonly string? _pinnedFingerprint;
    private string? _preparedRequest;

    internal GameStreamSessionControl(HostEndpoint endpoint, string hostId, int? httpsPort, HttpClient client,
        int companionPort = HostCompanionClient.DefaultPort, string? pinnedFingerprint = null)
    {
        _pinnedFingerprint = pinnedFingerprint;
        Endpoint = endpoint;
        _hostId = hostId;
        _httpsPort = httpsPort;
        Client = client;
        CompanionPort = companionPort;
    }

    internal HttpClient Client { get; }
    internal HostEndpoint Endpoint { get; }
    internal int CompanionPort { get; }
    internal void RememberPreparedRequest(string id) => Interlocked.Exchange(ref _preparedRequest, id);
    internal string? TakePreparedRequest() => Interlocked.Exchange(ref _preparedRequest, null);

    public static async Task<GameStreamSessionControl> ConnectAsync(HostEndpoint endpoint, CancellationToken token)
    {
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(token);
        timeout.CancelAfter(TimeSpan.FromSeconds(5));
        var advertised = await QtCompanionIdentity.ReadIdentityAdvertisementAsync(endpoint, timeout.Token).ConfigureAwait(false);
        var client = QtCompanionIdentity.CreateClient(advertised.Id, out var fingerprint);
        return new(endpoint, advertised.Id, advertised.HttpsPort, client, advertised.CompanionPort, fingerprint);
    }

    public static Task<Guid?> FindMacPairedHostAsync(HostEndpoint endpoint, CancellationToken token) =>
        OperatingSystem.IsMacOS() ? Task.Run(() => UnixQtIdentity.FindMacPairedHost(endpoint), token) : Task.FromResult<Guid?>(null);

    /// <summary>Verifies a route against an existing identity without creating, pairing, or changing any device.</summary>
    public static Task<Guid> VerifyPairedRouteAsync(HostEndpoint endpoint, Guid? expectedHostId, string? expectedHostKey,
        CancellationToken token) => VerifyPairedRouteAsync(endpoint, expectedHostId, expectedHostKey,
        hostId => QtCompanionIdentity.ReadIdentity(hostId, true), token);

    internal static async Task<Guid> VerifyPairedRouteAsync(HostEndpoint endpoint, Guid? expectedHostId, string? expectedHostKey,
        Func<string, (X509Certificate2 Certificate, byte[]? Pin)> readIdentity, CancellationToken token)
    {
        if (expectedHostId is null && expectedHostKey is null)
            throw new ArgumentException("无已保存的主机身份。");
        if (expectedHostKey != null && !DeviceProof.IsFingerprint(expectedHostKey))
            throw new AuthenticationException("已保存的主机公钥无效。");
        var advertised = await QtCompanionIdentity.ReadIdentityAdvertisementAsync(endpoint, token).ConfigureAwait(false);
        if (!Guid.TryParse(advertised.Id, out var advertisedId) || advertisedId == Guid.Empty ||
            (expectedHostId.HasValue && expectedHostId.Value != advertisedId))
            throw new GameStreamRouteIdentityMismatchException("连接地址返回了不同的主机标识。");

        var (certificate, pin) = readIdentity(advertised.Id);
        using (certificate)
        {
            if (pin == null) throw new AuthenticationException("找不到该主机的配对证书。");
            if (expectedHostKey != null)
            {
                using var previous = new X509Certificate2(pin);
                if (!string.Equals(DeviceAccessProtocol.HostKey(previous), expectedHostKey, StringComparison.OrdinalIgnoreCase))
                    throw new AuthenticationException("配对证书与已保存的主机公钥不一致。");
            }
            using var control = new GameStreamSessionControl(endpoint, advertised.Id, advertised.HttpsPort,
                new HttpClient(QtCompanionIdentity.CreateHandler(certificate, pin)), advertised.CompanionPort);
            var info = await control.ReadServerInfoAsync(token).ConfigureAwait(false);
            if (!Guid.TryParse(info.Element("uniqueid")?.Value, out var authenticatedId) || authenticatedId != advertisedId)
                throw new GameStreamRouteIdentityMismatchException("主机的已验证标识与当前线路不一致。");
            if (info.Element("PairStatus")?.Value != "1")
                throw new AuthenticationException("主机没有确认原有的配对身份。");
            return advertisedId;
        }
    }

    public async Task<IReadOnlyList<string>> ListAppsAsync(CancellationToken token)
    {
        int port = _httpsPort ?? HostEndpoint.StandardHttpsPort(Endpoint.Port)
            ?? throw new IOException("Host 未公布有效的 HTTPS 应用列表端口。");
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(8));
        using var response = await SendRequestAsync(port, "applist", deadline.Token).ConfigureAwait(false);
        var xml = await ReadSuccessXmlAsync(response, deadline.Token).ConfigureAwait(false);
        return GameStreamHttpClient.ParseAppList(xml).Select(app => app.Name)
            .Distinct(StringComparer.OrdinalIgnoreCase).Order(StringComparer.OrdinalIgnoreCase).ToArray();
    }

    public async Task<string?> ReadWakeAddressAsync(CancellationToken token)
    {
        var root = await ReadServerInfoAsync(token).ConfigureAwait(false);
        if (root.Element("PairStatus")?.Value != "1" ||
            !string.Equals(root.Element("uniqueid")?.Value, _hostId, StringComparison.OrdinalIgnoreCase))
            throw new IOException("Host 没有确认当前配对身份。");
        return root.Element("mac")?.Value;
    }

    internal async Task<XElement> ReadServerInfoAsync(CancellationToken token)
    {
        int port = _httpsPort ?? HostEndpoint.StandardHttpsPort(Endpoint.Port)
            ?? throw new IOException("Host 未公布有效的 HTTPS 控制端口。");
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(5));
        using var response = await SendRequestAsync(port, "serverinfo", deadline.Token).ConfigureAwait(false);
        var xml = await ReadSuccessXmlAsync(response, deadline.Token).ConfigureAwait(false);
        return XDocument.Parse(xml).Root ?? throw new IOException("Host 没有返回有效的串流状态。");
    }

    public async Task QuitAsync(CancellationToken token)
    {
        int port = _httpsPort ?? throw new IOException("Host 未公布有效的 HTTPS 控制端口。");
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(10));
        // Only send cancel once. A lost response can still mean the Host received it.
        await SendCancelAsync(port, deadline.Token).ConfigureAwait(false);
        while (true)
        {
            using (var response = await SendRequestAsync(port, "serverinfo", deadline.Token).ConfigureAwait(false))
            {
                var status = await ReadSuccessXmlAsync(response, deadline.Token).ConfigureAwait(false);
                if (IsIdle(status, _hostId)) return;
            }
            await Task.Delay(150, deadline.Token).ConfigureAwait(false);
        }
    }

    private async Task<bool> ConfirmsPairedHostAsync(Guid id, CancellationToken token)
    {
        if (!Guid.TryParse(_hostId, out var advertised) || advertised != id || _pinnedFingerprint == null) return false;
        var root = await ReadServerInfoAsync(token).ConfigureAwait(false);
        return Guid.TryParse(root.Element("uniqueid")?.Value, out var authenticated) && authenticated == id &&
            root.Element("PairStatus")?.Value == "1";
    }

    public async Task SaveMacUnlockCredentialAsync(Guid profile, Guid host, string credential, CancellationToken token)
    {
        if (!await ConfirmsPairedHostAsync(host, token).ConfigureAwait(false))
            throw new AuthenticationException("当前线路未能验证原配对主机。");
        Storage.UnlockCredentialStore.SaveBoundMac(profile, host, _pinnedFingerprint!, credential);
    }

    public static async Task TriggerSavedMacUnlockAsync(HostEndpoint endpoint, Guid profile, CancellationToken token)
    {
        try
        {
            var saved = Storage.UnlockCredentialStore.ReadBoundMac(profile);
            if (saved == null) return;
            using var control = await ConnectAsync(endpoint, token).ConfigureAwait(false);
            await control.TriggerBoundUnlockAsync(saved, token).ConfigureAwait(false);
        }
        catch (Exception error) when (error is IOException or HttpRequestException or AuthenticationException or OperationCanceledException or TimeoutException or FormatException or XmlException or System.Security.Cryptography.CryptographicException) { }
    }

    internal async Task TriggerBoundUnlockAsync(Storage.UnlockCredentialStore.BoundCredential saved, CancellationToken token)
    {
        if (!string.Equals(saved.Fingerprint, _pinnedFingerprint, StringComparison.OrdinalIgnoreCase) ||
            !await ConfirmsPairedHostAsync(saved.HostId, token).ConfigureAwait(false)) return;
        await TriggerAutoUnlockBestEffortAsync(saved.Value, token).ConfigureAwait(false);
    }

    public async Task TriggerAutoUnlockBestEffortAsync(string credential, CancellationToken token)
    {
        if (string.IsNullOrEmpty(credential)) return;
        int? port = _httpsPort ?? HostEndpoint.StandardHttpsPort(Endpoint.Port);
        if (port is null) return;
        try
        {
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
            deadline.CancelAfter(TimeSpan.FromMilliseconds(2500));
            var uri = new UriBuilder("https", Endpoint.Host, port.Value, "piulink/auto-unlock")
            {
                Query = $"uniqueid=0123456789ABCDEF&uuid={Guid.NewGuid():N}"
            }.Uri;
            var payload = System.Text.Json.JsonSerializer.Serialize(new { credential });
            using var content = new StringContent(payload, System.Text.Encoding.UTF8, "application/json");
            using var request = new HttpRequestMessage(HttpMethod.Post, uri) { Content = content };
            request.Headers.ConnectionClose = true;
            using var _ = await Client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, deadline.Token).ConfigureAwait(false);
        }
        catch
        {
            // Best-effort only; never surface or log unlock credentials.
        }
    }

    public static async Task TriggerAutoUnlockForEndpointAsync(HostEndpoint endpoint, string credential, CancellationToken token)
    {
        if (string.IsNullOrEmpty(credential)) return;
        try
        {
            using var control = await ConnectAsync(endpoint, token).ConfigureAwait(false);
            await control.TriggerAutoUnlockBestEffortAsync(credential, token).ConfigureAwait(false);
        }
        catch
        {
            // Best-effort only.
        }
    }

    private async Task SendCancelAsync(int port, CancellationToken token)
    {
        using var response = await SendRequestAsync(port, "cancel", token).ConfigureAwait(false);
        var status = response.StatusCode;
        if (!response.IsSuccessStatusCode && status != HttpStatusCode.ServiceUnavailable)
            response.EnsureSuccessStatusCode();
        var xml = await QtCompanionIdentity.ReadXmlBodyAsync(response, token).ConfigureAwait(false);
        // GameStream carries its own status in XML even when the HTTP envelope is 200.
        if (status is (HttpStatusCode.OK or HttpStatusCode.ServiceUnavailable) && IsPendingCancel(xml))
            return;
        response.EnsureSuccessStatusCode();
        GameStreamHttpClient.EnsureXmlStatusOk(xml);
        if (!GameStreamHttpClient.IsQuitAccepted(xml))
            throw new IOException("Host 未接受结束串流的请求。");
    }

    private async Task<HttpResponseMessage> SendRequestAsync(int port, string command, CancellationToken token)
    {
        var uri = new UriBuilder("https", Endpoint.Host, port, command)
        {
            Query = $"uniqueid=0123456789ABCDEF&uuid={Guid.NewGuid():N}"
        }.Uri;
        using var request = new HttpRequestMessage(HttpMethod.Get, uri);
        request.Headers.ConnectionClose = true;
        return await Client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, token).ConfigureAwait(false);
    }

    private static async Task<string> ReadSuccessXmlAsync(HttpResponseMessage response, CancellationToken token)
    {
        response.EnsureSuccessStatusCode();
        var xml = await QtCompanionIdentity.ReadXmlBodyAsync(response, token).ConfigureAwait(false);
        GameStreamHttpClient.EnsureXmlStatusOk(xml);
        return xml;
    }

    private static bool IsPendingCancel(string xml)
    {
        try
        {
            var root = XDocument.Parse(xml).Root;
            return root?.Name == "root" && (string?)root.Attribute("status_code") == "503" &&
                   root.Element("cancel")?.Value == "0" && root.Element("cancelpending")?.Value == "1";
        }
        catch (XmlException) { return false; }
    }

    private static bool IsIdle(string xml, string hostId)
    {
        var root = XDocument.Parse(xml).Root;
        if (root?.Element("PairStatus")?.Value != "1" ||
            !string.Equals(root.Element("uniqueid")?.Value, hostId, StringComparison.OrdinalIgnoreCase))
            throw new IOException("Host 没有确认当前配对身份。");
        var state = root.Element("state")?.Value;
        if (!int.TryParse(root.Element("currentgame")?.Value, NumberStyles.None, CultureInfo.InvariantCulture, out int game) ||
            state is null || (!state.EndsWith("_SERVER_FREE", StringComparison.Ordinal) &&
                !state.EndsWith("_SERVER_BUSY", StringComparison.Ordinal)))
            throw new IOException("Host 未返回有效的串流状态。");
        return game == 0 && state.EndsWith("_SERVER_FREE", StringComparison.Ordinal);
    }

    public void Dispose() => Client.Dispose();
}
