using System.Net.Security;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Xml.Linq;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;

namespace PiuLink.Client.Core.Streaming;

public sealed record GameStreamHostInfo(string AppVersion, string? GfeVersion, int HttpsPort, int CodecSupport, int CurrentGame, bool IsPaired, string? MacAddress, bool SupportsPiuLinkControl);
public sealed record GameStreamLaunch(string Address, string AppVersion, string? GfeVersion, string? SessionUrl,
    int CodecSupport, byte[] RemoteInputKey, byte[] RemoteInputIv);

public sealed class GameStreamHttpClient
{
    internal static readonly System.Collections.Concurrent.ConcurrentDictionary<string, string> PreparedRequests = new();
    private readonly HostEndpoint _endpoint;
    private readonly GameStreamIdentity _identity;
    private byte[]? _serverCertificate;
    public GameStreamHttpClient(HostEndpoint endpoint, GameStreamIdentity identity) { _endpoint = endpoint; _identity = identity; LoadServerCertificate(); }
    private string ServerCertPath => Path.Combine(_identity.Directory, Sanitize(_endpoint.Host) + "-server.cer");

    public HttpClient CreateCompanionClient()
    {
        EnsureCertificate();
        var pinned = _serverCertificate!;
        var handler = new HttpClientHandler { UseProxy = false, AllowAutoRedirect = false };
        handler.ClientCertificates.Add(_identity.Certificate);
        handler.ServerCertificateCustomValidationCallback = (_, certificate, _, _) => certificate != null &&
            CryptographicOperations.FixedTimeEquals(certificate.RawData, pinned);
        return new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(25) };
    }

    public async Task<string> GetPublicServerInfoAsync(CancellationToken token) => await GetAsync(false, _endpoint.Port, "serverinfo", null, token);
    public static GameStreamHostInfo ParseServerInfo(string xml, int httpPort = HostEndpoint.DefaultSunshineHttpPort) => new(
        Value(xml, "appversion"), Optional(xml, "GfeVersion"),
        int.TryParse(Optional(xml, "HttpsPort"), out var hp) && hp is > 0 and <= ushort.MaxValue
            ? hp : HostEndpoint.StandardHttpsPort(httpPort) ?? throw new InvalidDataException("Host is missing a valid HTTPS port."),
        int.TryParse(Optional(xml, "ServerCodecModeSupport"), out var codecs) ? codecs : 1,
        int.TryParse(Optional(xml, "currentgame"), out var game) ? game : 0, Optional(xml, "PairStatus") == "1",
        Optional(xml, "mac") is { } mac && mac != "00:00:00:00:00:00" ? mac : null,
        Optional(xml, "piulink_control") == "1");

    public async Task<GameStreamHostInfo> GetHostInfoAsync(CancellationToken token) =>
        ParseServerInfo(await GetPublicServerInfoAsync(token), _endpoint.Port);

    public async Task<IReadOnlyList<(int Id, string Name)>> GetAppsAsync(CancellationToken token) =>
        ParseAppList(await GetRawAppListAsync(token));

    internal static IReadOnlyList<(int Id, string Name)> ParseAppList(string xml)
    {
        var doc = XDocument.Parse(xml);
        return doc.Descendants("App").Select(a => ((int?)a.Element("ID") ?? 0, (string?)a.Element("AppTitle") ?? ""))
            .Where(a => a.Item1 != 0 && a.Item2.Length != 0).ToArray();
    }

    public async Task<string> GetRawAppListAsync(CancellationToken token)
    {
        EnsureCertificate();
        return await GetAsync(true, (await HostInfo(token)).HttpsPort, "applist", null, token);
    }

    public Task<GameStreamLaunch> LaunchDesktopAsync(int width, int height, int fps, CancellationToken token) =>
        LaunchAppAsync("Desktop", width, height, fps, false, token);

    public async Task<GameStreamLaunch> LaunchAppAsync(string appName, int width, int height, int fps, bool enableHdr,
        CancellationToken token, bool playAudioOnHost = false)
    {
        EnsureCertificate();
        var info = await HostInfo(token);
        var apps = await GetAppsAsync(token);
        var app = apps.FirstOrDefault(a => a.Name.Equals(appName, StringComparison.OrdinalIgnoreCase));
        if (app.Id == 0) throw new InvalidOperationException($"Sunshine did not advertise {appName}.");
        var key = RandomNumberGenerator.GetBytes(16); var iv = new byte[16]; RandomNumberGenerator.Fill(iv.AsSpan(0, 4));
        var hdr = enableHdr ? "&hdrMode=1&clientHdrCapVersion=0&clientHdrCapSupportedFlagsInUint32=0&clientHdrCapMetaDataId=NV_STATIC_METADATA_TYPE_1&clientHdrCapDisplayData=0x0x0x0x0x0x0x0x0x0x0" : "";
        var query = $"appid={app.Id}&mode={width}x{height}x{fps}&additionalStates=1&sops=1&rikey={Convert.ToHexString(key)}&rikeyid={System.Buffers.Binary.BinaryPrimitives.ReadInt32BigEndian(iv.AsSpan(0, 4))}{hdr}&localAudioPlayMode={(playAudioOnHost ? 1 : 0)}&surroundAudioInfo=196610&remoteControllersBitmap=1&gcmap=1&gcpersist=1&piulinkPrepared={PreparedRequests.GetValueOrDefault(_endpoint.Host, "")}";
        var verb = info.CurrentGame == app.Id ? "resume" : "launch";
        var xml = await GetAsync(true, info.HttpsPort, verb, query, token);
        var success = Optional(xml, verb == "launch" ? "gamesession" : "resume");
        if (success is null || success == "0") throw new InvalidOperationException($"Sunshine {verb} rejected the {appName} session.");
        return new(_endpoint.Host, info.AppVersion, info.GfeVersion, Optional(xml, "sessionUrl0"), info.CodecSupport, key, iv);
    }

    public async Task<bool> QuitAppAsync(CancellationToken token)
    {
        EnsureCertificate();
        var info = await HostInfo(token);
        var xml = await GetAsync(true, info.HttpsPort, "cancel", null, token);
        return IsQuitAccepted(xml);
    }

    public async Task TriggerAutoUnlockAsync(string credential, CancellationToken token)
    {
        if (string.IsNullOrEmpty(credential)) return;
        try
        {
            EnsureCertificate();
            var info = await HostInfo(token).ConfigureAwait(false);
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
            deadline.CancelAfter(TimeSpan.FromMilliseconds(2500));
            using var handler = new HttpClientHandler { UseProxy = false, AllowAutoRedirect = false };
            handler.ClientCertificates.Add(_identity.Certificate);
            var pinnedCertificate = _serverCertificate;
            handler.ServerCertificateCustomValidationCallback = (_, cert, _, _) =>
                cert is not null && pinnedCertificate is not null && CryptographicOperations.FixedTimeEquals(cert.RawData, pinnedCertificate);
            using var client = new HttpClient(handler) { Timeout = TimeSpan.FromMilliseconds(2500) };
            var query = $"uniqueid={Uri.EscapeDataString(_identity.UniqueId)}&uuid={Guid.NewGuid():N}";
            var uri = new UriBuilder("https", _endpoint.Host, info.HttpsPort, "piulink/auto-unlock") { Query = query }.Uri;
            var payload = System.Text.Json.JsonSerializer.Serialize(new { credential });
            using var content = new StringContent(payload, Encoding.UTF8, "application/json");
            using var response = await client.PostAsync(uri, content, deadline.Token).ConfigureAwait(false);
            if (response.StatusCode == System.Net.HttpStatusCode.NotFound && info.HttpsPort != 48011)
            {
                using var fallbackDeadline = CancellationTokenSource.CreateLinkedTokenSource(token);
                fallbackDeadline.CancelAfter(TimeSpan.FromMilliseconds(1500));
                var companionUri = new UriBuilder("https", _endpoint.Host, 48011, "piulink/auto-unlock").Uri;
                using var companionContent = new StringContent(payload, Encoding.UTF8, "application/json");
                using var _ = await client.PostAsync(companionUri, companionContent, fallbackDeadline.Token).ConfigureAwait(false);
            }
        }
        catch
        {
            // Best-effort only; never log unlock credentials.
        }
    }

    internal static bool IsQuitAccepted(string xml) => Optional(xml, "cancel") == "1";

    internal static void EnsureXmlStatusOk(string body)
    {
        var doc = XDocument.Parse(body);
        var status = doc.Root?.Attribute("status_code")?.Value;
        if (status is not null && status != "200")
            throw new IOException($"Sunshine returned {status}: {doc.Root?.Attribute("status_message")?.Value}");
    }

    private async Task<GameStreamHostInfo> HostInfo(CancellationToken token) => ParseServerInfo(await GetPublicServerInfoAsync(token), _endpoint.Port);
    private async Task<string> GetAsync(bool tls, int port, string command, string? args, CancellationToken token)
    {
        using var handler = new HttpClientHandler { UseProxy = false, AllowAutoRedirect = false };
        handler.ClientCertificates.Add(_identity.Certificate);
        var pinnedCertificate = _serverCertificate;
        handler.ServerCertificateCustomValidationCallback = (_, cert, _, _) => !tls || (cert is not null && pinnedCertificate is not null && CryptographicOperations.FixedTimeEquals(cert.RawData, pinnedCertificate));
        using var client = new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(8) };
        var query = $"uniqueid={Uri.EscapeDataString(_identity.UniqueId)}&uuid={Guid.NewGuid():N}" + (args is null ? "" : "&" + args);
        using var response = await client.GetAsync(new UriBuilder(tls ? "https" : "http", _endpoint.Host, port, command) { Query = query }.Uri, token);
        var body = await response.Content.ReadAsStringAsync(token);
        response.EnsureSuccessStatusCode();
        EnsureXmlStatusOk(body);
        return body;
    }
    private void LoadServerCertificate()
    {
        if (!File.Exists(ServerCertPath)) return;
        using var certificate = new X509Certificate2(File.ReadAllBytes(ServerCertPath));
        _serverCertificate = certificate.RawData;
    }
    private void EnsureCertificate() { if (_serverCertificate is null) throw new InvalidOperationException("Host is not paired with this PiuLink identity."); }
    private static string Sanitize(string value) => string.Concat(value.Select(c => char.IsLetterOrDigit(c) || c is '.' or '-' ? c : '_'));
    private static string Value(string xml, string name) => Optional(xml, name) ?? throw new IOException($"Sunshine response is missing {name}.");
    private static string? Optional(string xml, string name) => XDocument.Parse(xml).Descendants(name).FirstOrDefault()?.Value;
}
