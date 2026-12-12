using System.Net;
using System.Net.Http.Json;
using System.Net.Security;
using System.Net.Sockets;
using System.Security.Authentication;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text.Json;
using PiuLink.Client.Core.Streaming;

namespace PiuLink.Client.Core.Networking;

/// <summary>Uses the selected Host's existing GameStream identity for both directions.</summary>
public sealed class PairedFileTransfer : IAsyncDisposable
{
    internal const int StandardPort = 48012;
    internal const int DesktopPort = 48013;
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web);
    private readonly HostEndpoint _endpoint;
    private readonly int _companionPort;
    private readonly X509Certificate2 _identity;
    private readonly byte[] _hostPin;
    private readonly HttpClient _companion;
    private readonly string _deviceId;
    private readonly DirectInviteClient.FileRoute? _tunnel;
    private readonly CancellationTokenSource _stopping = new();
    private readonly SemaphoreSlim _prepare = new(1);
    private TcpListener? _listener;
    private Task? _receive;
    private int _disposed;

    private sealed record BindReply(string? Token, int Port, string? Transport, int? ReceiverPort);

    internal PairedFileTransfer(HostEndpoint endpoint, X509Certificate2 identity, byte[] hostPin,
        HttpClient? companion = null, DirectInviteClient.FileRoute? tunnel = null, int companionPort = HostCompanionClient.DefaultPort)
    {
        NativeFileTransfer.CheckAvailable();
        _endpoint = endpoint;
        _companionPort = companionPort;
        _identity = identity;
        _hostPin = hostPin;
        _tunnel = tunnel;
        _deviceId = "windows-" + Convert.ToHexString(SHA256.HashData(_identity.RawData));
        if (companion != null)
        {
            _companion = companion;
            return;
        }
        var handler = new HttpClientHandler { AllowAutoRedirect = false, UseProxy = false };
        handler.ClientCertificates.Add(_identity);
        handler.ServerCertificateCustomValidationCallback = (_, peer, _, _) => IsPairedHost(peer);
        _companion = new HttpClient(handler) { Timeout = Timeout.InfiniteTimeSpan };
    }

    public static async Task<PairedFileTransfer> OpenAsync(HostEndpoint endpoint, CancellationToken token)
    {
        var advertisement = await QtCompanionIdentity.ReadIdentityAdvertisementAsync(endpoint, token).ConfigureAwait(false);
        var hostId = advertisement.Id;
        DirectInviteClient.FileRoute? tunnel = null;
        if (IPAddress.TryParse(endpoint.Host, out var address) && IPAddress.IsLoopback(address))
        {
            tunnel = await DirectInviteClient.ActiveFileRouteAsync(endpoint, hostId, token).ConfigureAwait(false)
                ?? throw new IOException("当前 P2P 通道未提供文件接口。请重新打开邀请，或使用主机的局域网地址。");
        }
        var (identity, pin) = QtCompanionIdentity.ReadIdentity(hostId, requirePair: true);
        try
        {
            if (pin is not { Length: > 0 } || !identity.HasPrivateKey)
                throw new IOException("请先完成此主机的串流配对。");
            return new PairedFileTransfer(endpoint, identity, pin, tunnel: tunnel,
                companionPort: tunnel is null ? advertisement.CompanionPort : HostCompanionClient.DefaultPort);
        }
        catch
        {
            identity.Dispose();
            throw;
        }
    }

    /// <summary>Send each file once and require the Host's saved acknowledgement.</summary>
    public async Task SendAsync(IReadOnlyList<string> paths, CancellationToken token, IProgress<FileSendProgress>? progress = null)
    {
        ArgumentNullException.ThrowIfNull(paths);
        if (paths.Count == 0) return;
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(token, _stopping.Token);
        await _prepare.WaitAsync(linked.Token).ConfigureAwait(false);
        try
        {
            var peer = await BindAsync(null, linked.Token).ConfigureAwait(false);
            for (int index = 0; index < paths.Count; index++)
            {
                linked.Token.ThrowIfCancellationRequested();
                string path = paths[index];
                using var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read, 65536,
                    FileOptions.Asynchronous | FileOptions.SequentialScan);
                var name = Path.GetFileName(path);
                var length = file.Length;
                var header = FileTransferPayload.EncodeHeader(_deviceId, peer.Token!, name, length);
                try
                {
                    using var socket = new TcpClient();
                    using var handshake = CancellationTokenSource.CreateLinkedTokenSource(linked.Token);
                    handshake.CancelAfter(TimeSpan.FromSeconds(10));
                    // An invitation tunnel forwards the standard Host port.
                    if (_tunnel != null && peer.Port != StandardPort)
                        throw new IOException("主机的文件传输端口与当前邀请通道不兼容。");
                    await socket.ConnectAsync(_endpoint.Host, _tunnel?.Port ?? peer.Port, handshake.Token).ConfigureAwait(false);
                    socket.NoDelay = true;
                    using var tls = OpenTls(socket);
                    await tls.AuthenticateAsClientAsync(new SslClientAuthenticationOptions {
                        TargetHost = _endpoint.Host,
                        ClientCertificates = new X509CertificateCollection { _identity },
                        LocalCertificateSelectionCallback = (_, _, _, _, _) => _identity,
                        EnabledSslProtocols = SslProtocols.Tls12 | SslProtocols.Tls13,
                        CertificateRevocationCheckMode = X509RevocationMode.NoCheck
                    }, handshake.Token).ConfigureAwait(false);
                    var fileNumber = index + 1;
                    await FileTransferPayload.SendAsync(tls, file, header, length, linked.Token,
                        (sent, saved) => progress?.Report(new(fileNumber, paths.Count, name, sent, length, saved))).ConfigureAwait(false);
                }
                finally { CryptographicOperations.ZeroMemory(header); }
            }
        }
        finally { _prepare.Release(); }
    }

    /// <summary>Allow the selected Host to push files to the specified folder while this session stays open.</summary>
    public async Task<int> StartReceiverAsync(string inbox, IProgress<string> saved, CancellationToken token)
    {
        if (_tunnel is { CanReceive: false })
            throw new IOException("当前 P2P 通道允许发送到主机。要接收主机推送，请更新主机或连接局域网地址。");
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(token, _stopping.Token);
        await _prepare.WaitAsync(linked.Token).ConfigureAwait(false);
        try
        {
            if (_listener != null) return ((IPEndPoint)_listener.LocalEndpoint).Port;
            Directory.CreateDirectory(inbox);
            var listener = ListenReceiver();
            try
            {
                var port = ((IPEndPoint)listener.LocalEndpoint).Port;
                var peer = await BindAsync(port, linked.Token).ConfigureAwait(false);
                if (_tunnel == null && (peer.ReceiverPort ?? StandardPort) != port)
                    throw new IOException("本机的标准接收端口正在使用。请更新对方的 PiuLink Host 以启用 Windows 文件接收。");
                _listener = listener;
                _receive = ReceiveAsync(listener, inbox, peer.Token!, saved, _stopping.Token);
                return port;
            }
            catch
            {
                listener.Stop();
                throw;
            }
        }
        finally { _prepare.Release(); }
    }

    private TcpListener ListenReceiver()
    {
        if (_tunnel != null) return Listen(DesktopPort);
        try { return Listen(StandardPort); }
        catch (SocketException error) when (error.SocketErrorCode is SocketError.AddressAlreadyInUse or SocketError.AccessDenied)
        { return Listen(DesktopPort); }
    }

    private static TcpListener Listen(int port)
    {
        var listener = TcpListener.Create(port);
        try
        {
            listener.ExclusiveAddressUse = true;
            listener.Start(backlog: 4);
            return listener;
        }
        catch
        {
            listener.Stop();
            throw;
        }
    }

    private async Task<BindReply> BindAsync(int? receiverPort, CancellationToken token)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(25));
        var path = new UriBuilder("https", _endpoint.Host, _companionPort, "/v1/transfer/pair").Uri;
        // The paired streaming certificate proves the authorization. No separate token or private
        // key is written to disk, and opening this dialog does not ask the Host for approval.
        var payload = new Dictionary<string, object> {
            ["deviceId"] = _deviceId, ["deviceName"] = Environment.MachineName,
            ["refreshOnly"] = true, ["transport"] = "tls-v2"
        };
        if (receiverPort.HasValue) payload.Add("receiverPort", receiverPort.Value);
        using var request = new HttpRequestMessage(HttpMethod.Post, path) {
            Version = HttpVersion.Version11, VersionPolicy = HttpVersionPolicy.RequestVersionExact,
            Content = JsonContent.Create(payload, options: Json)
        };
        // The companion HTTP reader requires Content-Length, not chunked transfer encoding.
        await request.Content.LoadIntoBufferAsync(4096).ConfigureAwait(false);
        using var response = await _companion.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, deadline.Token)
            .ConfigureAwait(false);
        if (response.StatusCode == HttpStatusCode.Forbidden)
            throw new IOException("主机拒绝文件传输。请确认此电脑的串流配对仍有效。");
        if (!response.IsSuccessStatusCode)
            throw new IOException($"主机文件传输服务不可用（HTTP {(int)response.StatusCode}）。");
        await using var body = await response.Content.ReadAsStreamAsync(deadline.Token).ConfigureAwait(false);
        using var buffer = new MemoryStream(capacity: 1024);
        var block = new byte[1024];
        while (true)
        {
            var count = await body.ReadAsync(block, deadline.Token).ConfigureAwait(false);
            if (count == 0) break;
            if (buffer.Length + count > 8192) throw new IOException("主机的文件传输响应过大。");
            buffer.Write(block, 0, count);
        }
        var reply = JsonSerializer.Deserialize<BindReply>(buffer.ToArray(), Json);
        if (reply is not { Transport: "tls-v2", Port: >= 1 and <= 65535, Token: { } issued } ||
            !FileTransferPayload.HasValidTokenLength(issued) || reply.ReceiverPort is not (null or StandardPort or DesktopPort))
            throw new IOException("主机未返回有效的加密文件传输授权。");
        return reply;
    }

    private async Task ReceiveAsync(TcpListener listener, string inbox, string secret, IProgress<string> saved, CancellationToken token)
    {
        var active = new List<Task>(4);
        try
        {
            while (true)
            {
                active.RemoveAll(task => task.IsCompleted);
                if (active.Count == 4)
                {
                    await Task.WhenAny(active).WaitAsync(token).ConfigureAwait(false);
                    continue;
                }
                var socket = await listener.AcceptTcpClientAsync(token).ConfigureAwait(false);
                active.Add(ReceiveOneAsync(socket, inbox, secret, saved, token));
            }
        }
        catch (Exception error) when (token.IsCancellationRequested &&
            error is (OperationCanceledException or SocketException or ObjectDisposedException or InvalidOperationException)) { }
        finally { await Task.WhenAll(active).ConfigureAwait(false); }
    }

    private async Task ReceiveOneAsync(TcpClient client, string inbox, string secret, IProgress<string> saved, CancellationToken token)
    {
        using (client)
        using (var tls = OpenTls(client))
        using (var deadline = CancellationTokenSource.CreateLinkedTokenSource(token))
        {
            deadline.CancelAfter(TimeSpan.FromSeconds(10));
            try
            {
                await tls.AuthenticateAsServerAsync(new SslServerAuthenticationOptions {
                    ServerCertificate = _identity, ClientCertificateRequired = true,
                    EnabledSslProtocols = SslProtocols.Tls12 | SslProtocols.Tls13,
                    CertificateRevocationCheckMode = X509RevocationMode.NoCheck
                }, deadline.Token).ConfigureAwait(false);
                await FileTransferPayload.ReceiveAsync(tls, inbox, _deviceId, secret, token, saved).ConfigureAwait(false);
            }
            catch (Exception error) when (error is IOException or AuthenticationException or OperationCanceledException or
                UnauthorizedAccessException or SocketException) { /* The peer receives a failure ACK or an interrupted connection. */ }
        }
    }

    private SslStream OpenTls(TcpClient client) =>
        new(client.GetStream(), leaveInnerStreamOpen: false, (_, peer, _, _) => IsPairedHost(peer));

    private bool IsPairedHost(X509Certificate? peer) =>
        peer != null && CryptographicOperations.FixedTimeEquals(peer.GetRawCertData(), _hostPin);

    public async ValueTask DisposeAsync()
    {
        if (Interlocked.Exchange(ref _disposed, 1) != 0) return;
        _stopping.Cancel();
        await _prepare.WaitAsync().ConfigureAwait(false);
        try
        {
            _listener?.Stop();
            if (_receive != null) await _receive.ConfigureAwait(false);
        }
        finally
        {
            _companion.Dispose();
            _identity.Dispose();
            _stopping.Dispose();
            _prepare.Release();
            _prepare.Dispose();
        }
    }
}

public sealed record FileSendProgress(int Number, int TotalFiles, string Name, long BytesSent, long Size, bool Saved);
