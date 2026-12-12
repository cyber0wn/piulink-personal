using System.Diagnostics;
using System.Net;
using System.Net.Http.Json;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.Json;
using PiuLink.Client.Core.Streaming;
using PiuLink.Host.Services;
using PiuLink.Rendezvous;

namespace PiuLink.Client.Core.Networking;

public sealed class PublicConnectionException(string message, Exception? inner = null, string? diagnosticReason = null) : IOException(message, inner)
{
    public string? DiagnosticReason { get; } = diagnosticReason;
}

internal static class DirectInviteClient
{
    internal sealed record FileRoute(int Port, bool CanReceive);
    private sealed record PathSession(Process Process, IPAddress Address, HostInvite Invite,
        int? FileTransferPort, byte[] HostCertificate)
    {
        internal CancellationTokenSource Closed { get; } = new();
        internal FileRoute? WindowsFiles { get; init; }
    }
    private static readonly SemaphoreSlim Gate = new(1);
    private static readonly Dictionary<Guid, PathSession> Sessions = new();

    private static async Task<JsonElement> RequestAsync(HostInvite invite, string verb, object? body, CancellationToken token)
    {
        using var message = invite.Post(verb, invite.Room, 2);
        if (body != null) message.Content = JsonContent.Create(body);
        HttpResponseMessage response;
        try { response = await HostInvite.DirectoryClient.SendAsync(message,token).ConfigureAwait(false); }
        catch (Exception failure) when (!token.IsCancellationRequested && failure is HttpRequestException or OperationCanceledException)
        {
            throw new PublicConnectionException("暂时无法访问邀请服务。请检查本机网络，然后重试。", failure);
        }
        using var reply = response;
        if (response.StatusCode == HttpStatusCode.NotFound)
            throw new PublicConnectionException("邀请已关闭、已过期或主机离线。请在被控电脑检查邀请状态。",
                new HttpRequestException(null, null, response.StatusCode));
        if (!response.IsSuccessStatusCode)
            throw new PublicConnectionException("邀请服务暂时无法处理这次跨网连接。请稍后再试。",
                new HttpRequestException(null, null, response.StatusCode));
        using var json = JsonDocument.Parse(await response.Content.ReadAsByteArrayAsync(token).ConfigureAwait(false));
        return json.RootElement.Clone();
    }

    internal static async Task<string?> ActiveAddressAsync(HostInvite invite, CancellationToken token)
    {
        await Gate.WaitAsync(token).ConfigureAwait(false);
        try {
            return Sessions.TryGetValue(invite.HostId, out var session) &&
                session.Invite == invite && !session.Process.HasExited ? new IPEndPoint(session.Address, HostEndpoint.DefaultSunshineHttpPort).ToString() : null;
        }
        finally { Gate.Release(); }
    }

    internal static async Task<PairedFileSender.InviteRoute> GetFileRouteAsync(
        HostInvite invite, HostEndpoint endpoint, CancellationToken token)
    {
        await Gate.WaitAsync(token).ConfigureAwait(false);
        try
        {
            if (!Sessions.TryGetValue(invite.HostId, out var active) || active.Invite != invite ||
                active.Closed.IsCancellationRequested || active.Process.HasExited ||
                endpoint.Port != HostEndpoint.DefaultSunshineHttpPort ||
                !IPAddress.TryParse(endpoint.Host, out var address) || !address.Equals(active.Address))
                throw new IOException("邀请连接已断开。请重新连接后再发送。");
            if (active.FileTransferPort is not int port)
                throw new IOException("当前邀请连接没有文件通道。请断开并重新连接邀请。");
            return new PairedFileSender.InviteRoute(invite.HostId, endpoint, port, active.HostCertificate,
                active.Closed.Token);
        }
        finally { Gate.Release(); }
    }

    internal static async Task<FileRoute?> ActiveFileRouteAsync(HostEndpoint endpoint, string hostId, CancellationToken token)
    {
        if (!Guid.TryParse(hostId, out var id) || !IPAddress.TryParse(endpoint.Host, out var address))
            return null;
        await Gate.WaitAsync(token).ConfigureAwait(false);
        try
        {
            return Sessions.TryGetValue(id, out var session) && session.Address.Equals(address) &&
                endpoint.Port == HostEndpoint.DefaultSunshineHttpPort && !session.Closed.IsCancellationRequested &&
                !session.Process.HasExited ? session.WindowsFiles : null;
        }
        finally { Gate.Release(); }
    }

    public static async Task<string> ConnectAsync(HostInvite invite, CancellationToken token,
        IProgress<InviteConnectionStage>? progress = null, Action<Func<Task>>? tunnelCreated = null)
    {
        if (invite.IsDirectOnly)
            throw new IOException("此邀请仅支持局域网或虚拟组网直连。");
        await Gate.WaitAsync(token).ConfigureAwait(false);
        try
        {
            if (Sessions.TryGetValue(invite.HostId, out var active) && !active.Process.HasExited) {
                if (active.Invite == invite) return new IPEndPoint(active.Address, HostEndpoint.DefaultSunshineHttpPort).ToString();
                throw new IOException("此 Host 的另一条邀请仍在使用，请先断开该 P2P 会话。");
            }
            if (OperatingSystem.IsMacOS() && Sessions.Values.Any(s => !s.Process.HasExited))
                throw new IOException("另一台 Host 正在使用本机 P2P 端口，请先断开该连接。");

            var hostId = invite.HostId.ToString("D");
            var (identity, pin) = QtCompanionIdentity.ReadIdentity(hostId, false);
            using var certificate = identity;
            progress?.Report(InviteConnectionStage.HostIdentity);
            var peerInfo = await RequestAsync(invite, "identity", null, token).ConfigureAwait(false);
            var der = Convert.FromBase64String(peerInfo.GetProperty("cert").GetString() ?? throw new IOException("P2P 服务响应不完整。"));
            if (pin != null && !CryptographicOperations.FixedTimeEquals(der,pin))
                throw new IOException("P2P 服务返回的 Host 证书与已保存的配对不符。");
            using var peer = new X509Certificate2(der);
            if (invite.HostKey is { } hostKey && DeviceAccessProtocol.HostKey(peer) != hostKey)
                throw new IOException("P2P 服务返回的 Host 证书与邀请中的主机标识不符。");
            var publicDirect = invite.HostKey is not null && peerInfo.TryGetProperty("publicDirect", out var status) &&
                status.ValueKind == JsonValueKind.String ? status.GetString() : null;
            if (publicDirect == "disabled")
                throw new PublicConnectionException("主机的公网入口未开启。请在对方电脑上开启「允许公网直连」，也可以连接到同一局域网后重试。", diagnosticReason: "rejected");
            using var rsa = peer.GetRSAPublicKey() ?? throw new IOException("Host 邀请证书无效。");
            using var signing = identity.GetRSAPrivateKey() ?? throw new IOException("客户端身份缺少签名密钥。");
            var secret = RandomNumberGenerator.GetBytes(32);
            try
            {
                var id = Guid.NewGuid().ToString("N");
                var time = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
                var wrapped = Convert.ToBase64String(rsa.Encrypt(secret,RSAEncryptionPadding.OaepSHA256));
                var signed = Encoding.ASCII.GetBytes($"piulink-punch-v2\n{invite.Room}\n{id}\n{time}\n{wrapped}");
                var offer = new {id,time,wrapped,cert=Convert.ToBase64String(identity.RawData),
                    signature=Convert.ToBase64String(signing.SignData(signed,HashAlgorithmName.SHA256,RSASignaturePadding.Pkcs1))};
                progress?.Report(InviteConnectionStage.RegisterPunch);
                var opened = await RequestAsync(invite, "open", offer, token).ConfigureAwait(false);
                var ticket = opened.GetProperty("ticket").GetString() ?? throw new IOException("P2P 服务响应不完整。");
                var tag = SHA256.HashData(Encoding.ASCII.GetBytes(hostId));
                // Darwin only binds 127.0.0.1 without a separately configured loopback alias.
                var address = OperatingSystem.IsMacOS() ? IPAddress.Loopback :
                    IPAddress.Parse($"127.{1+tag[0]%254}.{tag[1]}.{1+tag[2]%254}");
                var lease = new {serviceBase=invite.ServiceBase,leaseId=id,ticket,transportKey=Convert.ToBase64String(secret).TrimEnd('=').Replace('+','-').Replace('/','_'),
                    sourceClientId="source",hostClientId="host"};
                var config = OperatingSystem.IsMacOS()
                    ? JsonSerializer.Serialize(new {role="source",clientId="source",listenHost=address.ToString(),lease,ephemeralFilePort=true})
                    : JsonSerializer.Serialize(new {role="source",clientId="source",listenHost=address.ToString(),lease});
                progress?.Report(InviteConnectionStage.NegotiateTunnel);
                var session = await StartAsync(config,address,invite,der,publicDirect == "enabled",token,progress).ConfigureAwait(false);
                Sessions[invite.HostId] = session;
                _ = WatchAsync(invite.HostId,session);
                tunnelCreated?.Invoke(() => DisconnectAsync(invite, session));
                return new IPEndPoint(address, HostEndpoint.DefaultSunshineHttpPort).ToString();
            }
            finally { CryptographicOperations.ZeroMemory(secret); }
        }
        finally { Gate.Release(); }
    }

    internal static Task DisconnectAsync(HostInvite invite) => DisconnectAsync(invite, null);

    private static async Task DisconnectAsync(HostInvite invite, PathSession? expected)
    {
        await Gate.WaitAsync().ConfigureAwait(false);
        try {
            if (Sessions.TryGetValue(invite.HostId, out var active) && active.Invite == invite &&
                (expected is null || ReferenceEquals(active, expected))) {
                Sessions.Remove(invite.HostId);
                active.Closed.Cancel();
                active.Process.StandardInput.Close();
                try { await active.Process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(3)).ConfigureAwait(false); }
                catch (TimeoutException) { if (!active.Process.HasExited) active.Process.Kill(); }
            }
        }
        finally { Gate.Release(); }
    }

    private static async Task<PathSession> StartAsync(string config, IPAddress address, HostInvite invite, byte[] hostCertificate,
        bool publicEntryReportedEnabled, CancellationToken token, IProgress<InviteConnectionStage>? progress)
    {
        var exe = Path.Combine(AppContext.BaseDirectory, OperatingSystem.IsWindows() ? "piulink-direct.exe" : "piulink-direct");
        var start = new ProcessStartInfo(exe) {RedirectStandardInput=true,RedirectStandardOutput=true,
            UseShellExecute=false,CreateNoWindow=true};
        // Older sidecars ignore non-update arguments, so this feature request is
        // compatible without putting unsupported keys in their strict JSON schema.
        if (OperatingSystem.IsWindows()) start.ArgumentList.Add("--windows-file-transfer");
        var process = Process.Start(start) ?? throw new IOException("无法启动 P2P 传输服务。");
        try
        {
            using var startup = CancellationTokenSource.CreateLinkedTokenSource(token);
            startup.CancelAfter(TimeSpan.FromSeconds(35));
            await process.StandardInput.WriteLineAsync(config.AsMemory(),startup.Token).ConfigureAwait(false);
            await process.StandardInput.FlushAsync(startup.Token).ConfigureAwait(false);
            var line = await process.StandardOutput.ReadLineAsync(startup.Token).ConfigureAwait(false)
                ?? throw new IOException("P2P 传输服务已退出。");
            using var ready = JsonDocument.Parse(line);
            if (ready.RootElement.GetProperty("type").GetString() != "ready")
                throw PunchFailure(publicEntryReportedEnabled, diagnosticReason:
                    ready.RootElement.TryGetProperty("reason", out var reason) && reason.ValueKind == JsonValueKind.String
                        ? reason.GetString() : null);
            try
            {
                progress?.Report(InviteConnectionStage.VerifyTunnel);
                if (await HostInvite.ReadHostIdAsync(address, HostEndpoint.DefaultSunshineHttpPort, startup.Token).ConfigureAwait(false) != invite.HostId)
                    throw new InvalidDataException("The connected Host differs from this invitation.");
            }
            catch (Exception failure) when (!token.IsCancellationRequested &&
                failure is HttpRequestException or IOException or InvalidDataException or OperationCanceledException or System.Xml.XmlException)
            {
                throw new PublicConnectionException("P2P 通道已建立，但未能确认通道里的主机。请检查 Host 是否正常运行，并使用它当前的邀请。", failure);
            }
            var readyState = ready.RootElement;
            int? filePort = ReadFileTransferPort(readyState);
            return new PathSession(process, address, invite, OperatingSystem.IsMacOS() ? filePort : null, hostCertificate)
            {
                WindowsFiles = OperatingSystem.IsWindows() && filePort is int port && port != PairedFileTransfer.DesktopPort
                    ? new FileRoute(port, readyState.TryGetProperty("reverseFileTransfer", out var reverse)
                        && reverse.ValueKind == JsonValueKind.True) : null
            };
        }
        catch (OperationCanceledException failure) when (!token.IsCancellationRequested)
        {
            Close(process);
            throw PunchFailure(publicEntryReportedEnabled, failure);
        }
        catch { Close(process); throw; }
    }

    internal static int? ReadFileTransferPort(JsonElement ready) =>
        ready.TryGetProperty("fileTransferPort", out var file) && file.ValueKind == JsonValueKind.Number &&
        file.TryGetInt32(out int port) && port is >= 1024 and <= ushort.MaxValue &&
        port != FileTransferSender.TransferPort ? port : null;

    private static PublicConnectionException PunchFailure(bool publicEntryReportedEnabled, Exception? inner = null,
        string? diagnosticReason = null) =>
        new(publicEntryReportedEnabled
            ? "主机报告公网入口已开启，但本次 P2P 打洞未成功。请尝试切换网络，并检查当前网络是否允许 UDP。"
            : "本次 P2P 打洞未成功，暂时无法确认主机公网入口状态。请先在被控电脑检查「允许公网直连」，如果已开启，可以切换网络重试。", inner, diagnosticReason);

    private static async Task WatchAsync(Guid id, PathSession session)
    {
        try
        {
            while (await session.Process.StandardOutput.ReadLineAsync().ConfigureAwait(false) is { } line)
            {
                using var doc = JsonDocument.Parse(line);
                // The transport owns liveness. A quiet app list or paused desktop can be reused.
                if (doc.RootElement.GetProperty("type").GetString() == "error") break;
            }
        }
        catch (Exception ex) when (ex is IOException or JsonException or InvalidOperationException) { }
        finally
        {
            session.Closed.Cancel();
            await Gate.WaitAsync().ConfigureAwait(false);
            try
            {
                if (ReferenceEquals(Sessions.GetValueOrDefault(id), session)) Sessions.Remove(id);
                session.Closed.Dispose();
                Close(session.Process);
            }
            finally { Gate.Release(); }
        }
    }

    private static void Close(Process process)
    {
        try { process.StandardInput.Close(); if (!process.HasExited) process.Kill(); }
        catch (InvalidOperationException) { }
        finally { process.Dispose(); }
    }
}
