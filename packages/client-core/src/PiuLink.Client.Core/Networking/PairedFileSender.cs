using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.Json;
using PiuLink.Client.Core.Streaming;
using PiuLink.Host.Services;
using PiuLink.Rendezvous;

namespace PiuLink.Client.Core.Networking;

public sealed class PairedFileSender : IDisposable
{
    private readonly HostEndpoint endpoint;
    private readonly X509Certificate2 identity;
    private readonly string fingerprint;
    private readonly string deviceId;
    private readonly string transferToken;
    private readonly int port;
    private readonly CancellationToken routeClosed;
    public bool SupportsDirectoryTransfer { get; }

    private PairedFileSender(HostEndpoint endpoint, X509Certificate2 identity, byte[] hostPin,
        string deviceId, string transferToken, int port, CancellationToken routeClosed, bool supportsDirectoryTransfer)
    {
        this.endpoint = endpoint;
        this.identity = identity;
        fingerprint = Convert.ToHexString(SHA256.HashData(hostPin));
        this.deviceId = deviceId;
        this.transferToken = transferToken;
        this.port = port;
        this.routeClosed = routeClosed;
        SupportsDirectoryTransfer = supportsDirectoryTransfer;
    }

    public sealed class InviteRoute
    {
        private readonly Guid hostId;
        private readonly HostEndpoint endpoint;
        private readonly int localPort;
        private readonly byte[] hostCertificate;
        private readonly CancellationToken closed;

        internal InviteRoute(Guid hostId, HostEndpoint endpoint, int localPort, byte[] hostCertificate,
            CancellationToken closed)
        {
            this.hostId = hostId;
            this.endpoint = endpoint;
            this.localPort = localPort;
            this.hostCertificate = hostCertificate;
            this.closed = closed;
        }

        public Task<PairedFileSender> ConnectAsync(string deviceName, CancellationToken token) =>
            ConnectCoreAsync(endpoint, deviceName, localPort, HostCompanionClient.DefaultPort, hostId.ToString("D"), hostCertificate, closed, token);
    }

    public static Task<InviteRoute> GetInviteRouteAsync(HostEndpoint endpoint, string inviteLink, CancellationToken token)
    {
        if (HostInvite.Parse(inviteLink) is not { IsDirectOnly: false } invite)
            throw new IOException("邀请链接已失效。请使用当前邀请重新连接。");
        return DirectInviteClient.GetFileRouteAsync(invite, endpoint, token);
    }

    public static async Task<PairedFileSender> ConnectAsync(HostEndpoint endpoint, string deviceName, CancellationToken token)
    {
        var advertisement = await QtCompanionIdentity.ReadIdentityAdvertisementAsync(endpoint, token).ConfigureAwait(false);
        return await ConnectCoreAsync(endpoint, deviceName, null, advertisement.CompanionPort, advertisement.Id, null, default, token)
            .ConfigureAwait(false);
    }

    private static async Task<PairedFileSender> ConnectCoreAsync(HostEndpoint endpoint, string deviceName, int? tunnelPort, int companionPort,
        string hostId, byte[]? expectedHostCertificate, CancellationToken routeClosed, CancellationToken token)
    {
        ThrowIfRouteClosed(routeClosed);
        using var operation = CancellationTokenSource.CreateLinkedTokenSource(token, routeClosed);
        var (identity, hostPin) = QtCompanionIdentity.ReadIdentity(hostId, requirePair: true);
        try
        {
            if (hostPin is null) throw new IOException("无法确认主机证书。请重新配对。");
            if (expectedHostCertificate != null && !CryptographicOperations.FixedTimeEquals(hostPin, expectedHostCertificate))
                throw new IOException("邀请主机与本机保存的配对证书不符。");
            string deviceId = FileTransferTls.Fingerprint(identity);
            using var companion = new HttpClient(QtCompanionIdentity.CreateHandler(identity, hostPin));
            var grant = await RegisterWithCapabilityAsync(companion, endpoint, deviceId, deviceName, operation.Token,
                companionPort, requireStandardPort: tunnelPort.HasValue).ConfigureAwait(false);
            ThrowIfRouteClosed(routeClosed);
            return new PairedFileSender(endpoint, identity, hostPin, deviceId, grant.Token, tunnelPort ?? grant.Port, routeClosed, grant.DirectoryV1);
        }
        catch
        {
            identity.Dispose();
            if (!token.IsCancellationRequested) ThrowIfRouteClosed(routeClosed);
            throw;
        }
    }

    private static void ThrowIfRouteClosed(CancellationToken routeClosed)
    {
        if (routeClosed.IsCancellationRequested)
            throw new IOException("邀请连接已断开。请重新连接后再发送。");
    }

    internal sealed record TransferGrant(string Token, bool DirectoryV1, int Port);

    internal static async Task<string> RegisterAsync(HttpClient companion, HostEndpoint endpoint, string deviceId,
        string deviceName, CancellationToken token) =>
        (await RegisterWithCapabilityAsync(companion, endpoint, deviceId, deviceName, token).ConfigureAwait(false)).Token;

    internal static async Task<TransferGrant> RegisterWithCapabilityAsync(HttpClient companion, HostEndpoint endpoint, string deviceId,
        string deviceName, CancellationToken token, int companionPort = HostCompanionClient.DefaultPort, bool requireStandardPort = true)
    {
        var name = string.Concat(deviceName.Where(character => !char.IsControl(character))).Trim();
        if (name.Length > 80) name = name[..(char.IsHighSurrogate(name[79]) ? 79 : 80)];
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(10));
        var uri = new UriBuilder("https", endpoint.Host, companionPort, "/v1/transfer/pair").Uri;
        var body = JsonSerializer.Serialize(new { deviceId, deviceName = name.Length > 0 ? name : "PiuLink", transport = "tls-v2" });
        using var request = new HttpRequestMessage(HttpMethod.Post, uri)
        {
            Content = new StringContent(body, Encoding.UTF8, "application/json")
        };
        using var response = await companion.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, deadline.Token)
            .ConfigureAwait(false);
        if (response.StatusCode is HttpStatusCode.NotFound or HttpStatusCode.Conflict)
            throw new IOException("对方的 PiuLink Host 不支持此文件传输协议。");
        if (response.StatusCode is HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden)
            throw new IOException("主机没有授予文件传输权限。请确认设备已配对。");
        response.EnsureSuccessStatusCode();
        await using var input = await response.Content.ReadAsStreamAsync(deadline.Token).ConfigureAwait(false);
        var buffer = new byte[4097];
        int bytes = await input.ReadAtLeastAsync(buffer.AsMemory(), buffer.Length, false, deadline.Token)
            .ConfigureAwait(false);
        if (bytes == buffer.Length) throw new IOException("主机的文件授权响应过大。");
        try
        {
            using var json = JsonDocument.Parse(buffer.AsMemory(0, bytes));
            var root = json.RootElement;
            var transferPort = root.GetProperty("port").GetInt32();
            if (root.GetProperty("status").GetString() == "ready" &&
                root.GetProperty("transport").GetString() == "tls-v2" &&
                transferPort is >= 1 and <= 65535 && (!requireStandardPort || transferPort == FileTransferSender.TransferPort) &&
                root.GetProperty("token").GetString() is { Length: >= 32 and <= 128 } secret &&
                secret.All(character => character is >= '!' and <= '~'))
                return new(secret, root.TryGetProperty("directoryV1", out var directories) &&
                    directories.ValueKind == JsonValueKind.True, transferPort);
        }
        catch (Exception error) when (error is JsonException or KeyNotFoundException or InvalidOperationException or FormatException)
        {
            throw new IOException("主机返回了无效的文件授权。", error);
        }
        throw new IOException("主机返回了无效的文件授权。");
    }

    public Task SendAsync(string path, IProgress<(long Sent, long Total)>? progress, CancellationToken token) =>
        SendPayloadAsync(path, Path.GetFileName(path), directory: false, progress, token);

    public async Task SendDirectoryAsync(string absoluteFolder, Func<string, string, CancellationToken, Task> pack,
        IProgress<(long Sent, long Total)>? progress, CancellationToken token)
    {
        if (!SupportsDirectoryTransfer)
            throw new IOException("所选主机尚未开放文件夹接收。");
        string name = Path.GetFileName(Path.TrimEndingDirectorySeparator(absoluteFolder));
        if (!Path.IsPathFullyQualified(absoluteFolder) || string.IsNullOrWhiteSpace(name) ||
            name is "." or ".." || name.Contains('\\') || name.Any(char.IsControl))
            throw new IOException("文件夹名称无效。");
        ArgumentNullException.ThrowIfNull(pack);
        ThrowIfRouteClosed(routeClosed);
        using var operation = CancellationTokenSource.CreateLinkedTokenSource(token, routeClosed);
        operation.Token.ThrowIfCancellationRequested();
        var scratch = Directory.CreateTempSubdirectory("piulink-folder-");
        string archive = Path.Combine(scratch.FullName, "directory.bin");
        try
        {
            await pack(absoluteFolder, archive, operation.Token).ConfigureAwait(false);
            await SendPayloadAsync(archive, name, directory: true, progress, token).ConfigureAwait(false);
        }
        catch (OperationCanceledException error) when (!token.IsCancellationRequested && routeClosed.IsCancellationRequested)
        {
            throw new IOException("邀请连接已断开。请重新连接后再发送。", error);
        }
        finally
        {
            try { scratch.Delete(recursive: true); }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException) { }
        }
    }

    private async Task SendPayloadAsync(string path, string name, bool directory,
        IProgress<(long Sent, long Total)>? progress, CancellationToken token)
    {
        ThrowIfRouteClosed(routeClosed);
        using var operation = CancellationTokenSource.CreateLinkedTokenSource(token, routeClosed);
        await using var input = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read, 65536,
            FileOptions.Asynchronous | FileOptions.SequentialScan);
        long size = input.Length;
        if (size > (directory ? FileTransferSender.MaximumDirectoryBytes : FileTransferSender.MaximumFileBytes))
            throw new IOException(directory ? "单个文件夹不能超过 16 GiB。" : "文件不能超过 2 GiB。");
        using var socket = new TcpClient();
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(operation.Token);
        try
        {
            deadline.CancelAfter(TimeSpan.FromSeconds(4));
            await socket.ConnectAsync(endpoint.Host, port, deadline.Token).ConfigureAwait(false);
            socket.NoDelay = true;
            using var stream = FileTransferTls.Create(socket.GetStream(), fingerprint, _ => true);
            deadline.CancelAfter(TimeSpan.FromSeconds(10));
            await FileTransferTls.ConnectAsync(stream, identity, endpoint.Host, deadline.Token).ConfigureAwait(false);
            await FileTransferSender.SendPayloadAsync(stream, input, size, name, deviceId, transferToken,
                operation.Token, progress, directory: directory).ConfigureAwait(false);
        }
        catch (Exception error) when (!token.IsCancellationRequested && routeClosed.IsCancellationRequested &&
            error is OperationCanceledException or IOException or SocketException or System.Security.Authentication.AuthenticationException)
        {
            throw new IOException("邀请连接已断开。请重新连接后再发送。", error);
        }
    }

    public void Dispose() => identity.Dispose();
}
