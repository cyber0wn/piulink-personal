using System.Net.Sockets;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using Microsoft.Win32;

namespace PiuLink.Client.Core.Streaming;

/// <summary>Use the same locally stored identity and pinned Host certificate as the packaged Qt streamer.</summary>
internal static class QtCompanionIdentity
{
    internal static async Task<string> ReadHostIdAsync(Networking.HostEndpoint endpoint, CancellationToken token)
        => (await ReadIdentityAdvertisementAsync(endpoint, token)).Id;

    internal static async Task<(string Id, bool DeviceAccess, int? HttpsPort, int CompanionPort)> ReadIdentityAdvertisementAsync(Networking.HostEndpoint endpoint, CancellationToken token)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(5));
        try
        {
            using var discovery = new HttpClient(new HttpClientHandler { UseProxy = false, AllowAutoRedirect = false }) { Timeout = Timeout.InfiniteTimeSpan };
            using var response = await FetchAdvertisementAsync(discovery,
                new UriBuilder("http", endpoint.Host, endpoint.Port, "serverinfo").Uri, deadline.Token);
            response.EnsureSuccessStatusCode();
            var document = System.Xml.Linq.XDocument.Parse(await ReadXmlBodyAsync(response, deadline.Token));
            var hostId = document.Descendants("uniqueid").FirstOrDefault()?.Value;
            if (string.IsNullOrEmpty(hostId)) throw new IOException("Host did not advertise a device identity.");
            static int? ReadPort(System.Xml.Linq.XDocument document, string field)
            {
                var value = document.Descendants(field).FirstOrDefault()?.Value;
                return int.TryParse(value, System.Globalization.NumberStyles.Integer,
                    System.Globalization.CultureInfo.InvariantCulture, out int port) && port is > 0 and <= ushort.MaxValue ? port : null;
            }
            // Ports are routing hints on the same host. The protected connection still proves the stored certificate.
            return (hostId, document.Descendants("PiuLinkDeviceAccess").FirstOrDefault()?.Value == "1",
                ReadPort(document, "HttpsPort"),
                ReadPort(document, "PiuLinkCompanionPort") ?? Networking.HostCompanionClient.DefaultPort);
        }
        catch (OperationCanceledException error) when (!token.IsCancellationRequested)
        {
            throw new TimeoutException("读取主机信息超时。请确认对方已打开 PiuLink，然后重新连接。", error);
        }
    }

    internal static async Task<HttpResponseMessage> FetchAdvertisementAsync(HttpClient client, Uri uri, CancellationToken token)
    {
        try
        {
            return await client.GetAsync(uri, HttpCompletionOption.ResponseHeadersRead, token).ConfigureAwait(false);
        }
        catch (HttpRequestException error) when (OperatingSystem.IsMacOS() &&
            error.InnerException is SocketException { SocketErrorCode: SocketError.HostUnreachable })
        {
            // After an update, macOS may refresh the allowed app's network identity after the first SYN.
            await Task.Delay(TimeSpan.FromMilliseconds(350), token).ConfigureAwait(false);
            return await client.GetAsync(uri, HttpCompletionOption.ResponseHeadersRead, token).ConfigureAwait(false);
        }
    }

    internal static async Task<string> ReadXmlBodyAsync(HttpResponseMessage response, CancellationToken token)
    {
        await using var input = await response.Content.ReadAsStreamAsync(token);
        using var data = new MemoryStream(); var buffer = new byte[4096]; int count;
        while ((count = await input.ReadAsync(buffer, token)) > 0) {
            if (data.Length + count > 32768) throw new IOException("Host XML response is too large.");
            data.Write(buffer, 0, count);
        }
        return System.Text.Encoding.UTF8.GetString(data.GetBuffer(), 0, (int)data.Length);
    }

    internal static HttpClient CreateClient(string hostId) => CreateClient(hostId, out _);

    internal static HttpClient CreateClient(string hostId, out string? fingerprint)
    {
        var (certificate, pin) = ReadIdentity(hostId, true);
        fingerprint = pin is null ? null : Convert.ToHexString(SHA256.HashData(pin));
        return new PairedClient(CreateHandler(certificate, pin), certificate) { Timeout = TimeSpan.FromSeconds(25) };
    }

    internal static HttpClientHandler CreateHandler(X509Certificate2 certificate, byte[]? pin)
    {
        var handler = new HttpClientHandler { UseProxy = false, AllowAutoRedirect = false };
        handler.ClientCertificates.Add(certificate);
        handler.ServerCertificateCustomValidationCallback = (_, peer, _, _) => peer != null && pin != null &&
            CryptographicOperations.FixedTimeEquals(peer.RawData, pin);
        return handler;
    }

    internal static (X509Certificate2 Certificate, byte[]? Pin) ReadIdentity(string hostId, bool requirePair)
    {
        if (!OperatingSystem.IsWindows()) return UnixQtIdentity.Read(hostId, requirePair);
        for (int attempt = 0; ; attempt++)
        {
            try { return ReadWindowsIdentity(hostId, requirePair); }
            // Qt can replace the hosts registry tree while it writes its settings.
            catch (IOException error) when ((error.HResult & 0xffff) == 1018 && attempt < 2)
            {
                Thread.Sleep(20);
            }
        }
    }

    [System.Runtime.Versioning.SupportedOSPlatform("windows")]
    private static (X509Certificate2 Certificate, byte[]? Pin) ReadWindowsIdentity(string hostId, bool requirePair)
    {
        var location = new MoonlightQtEngineLocator().Locate();
        if (location.ExecutablePath != null && File.Exists(Path.Combine(Path.GetDirectoryName(location.ExecutablePath)!, "portable.dat")))
            throw new IOException("便携 Qt 配置不受当前客户端支持，请使用完整安装包。");
        using var settings = Registry.CurrentUser.OpenSubKey(@"Software\Moonlight Game Streaming Project\Moonlight");
        using var hosts = settings?.OpenSubKey("hostsbackup") ?? settings?.OpenSubKey("hosts");
        var pinnedHosts = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        foreach (var name in hosts?.GetSubKeyNames() ?? []) {
            using var entry = hosts!.OpenSubKey(name);
            if (entry == null) throw new IOException("Qt 配对记录正在更新，请重试。", unchecked((int)0x800703FA));
            var uuid = entry.GetValue("uuid") as string;
            if (!string.Equals(uuid, hostId, StringComparison.OrdinalIgnoreCase)) continue;
            var pem = Pem(entry.GetValue("srvcert"));
            if (!string.IsNullOrEmpty(uuid) && !string.IsNullOrEmpty(pem))
            {
                if (pinnedHosts.TryGetValue(uuid, out var existingPem) && !string.Equals(existingPem, pem, StringComparison.Ordinal))
                    throw new IOException("该 Host 存在冲突的证书记录，请清理并重新配对。");
                pinnedHosts[uuid] = pem;
            }
        }
        if (requirePair && pinnedHosts.Count != 1) throw new IOException("该地址未绑定到唯一的已配对 Host，请刷新并重新配对。");
        using var pinned = pinnedHosts.Count == 1 ? X509Certificate2.CreateFromPem(pinnedHosts.Values.Single()) : null;
        var pemKey = Pem(settings?.GetValue("key"));
        var pemCert = Pem(settings?.GetValue("certificate"));
        if (string.IsNullOrEmpty(pemKey) || string.IsNullOrEmpty(pemCert)) {
            if (requirePair || pinned != null) throw new IOException("未找到已配对设备的身份密钥。");
            using var fresh = GameStreamIdentity.LoadOrCreate();
            return (new X509Certificate2(fresh.Certificate.Export(X509ContentType.Pkcs12)), null);
        }
        using var identity = X509Certificate2.CreateFromPem(pemCert, pemKey);
        var certificate = new X509Certificate2(identity.Export(X509ContentType.Pkcs12), (string?)null, X509KeyStorageFlags.UserKeySet);
        return (certificate, pinned?.RawData);
    }

    private static string Pem(object? value)
    {
        var text = value is byte[] bytes ? System.Text.Encoding.UTF8.GetString(bytes) : value as string ?? "";
        return text.StartsWith("@ByteArray(", StringComparison.Ordinal) && text.EndsWith(')') ? text[11..^1] : text;
    }

    private sealed class PairedClient(HttpMessageHandler handler, X509Certificate2 certificate) : HttpClient(handler)
    {
        protected override void Dispose(bool disposing) { base.Dispose(disposing); if (disposing) certificate.Dispose(); }
    }
}
