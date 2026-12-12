using System.Net.Sockets;
using System.Security.Authentication;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.Json;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Streaming;
using PiuLink.Rendezvous;

namespace PiuLink.Client.Core.Networking;

public enum UnixDeviceAccessEnrollment { NotRequired, Required, Enrolled }

public sealed class UnixAccessTarget
{
    private readonly HostEndpoint endpoint;
    private readonly int companionPort;
    private readonly MoonlightQtCommandService engine;
    private readonly MoonlightQtCommandService? protectedSigner;
    private readonly string hostId;
    private readonly HostInvite? invite;
    public string Fingerprint { get; }
    public bool CompareOnHost { get; }

    private UnixAccessTarget(HostEndpoint endpoint, int companionPort, MoonlightQtCommandService engine, string hostId,
        HostInvite? invite, string pin, bool compare, MoonlightQtCommandService? protectedSigner) =>
        (this.endpoint, this.companionPort, this.engine, this.hostId, this.invite, Fingerprint, CompareOnHost, this.protectedSigner) =
            (endpoint, companionPort, engine, hostId, invite, pin, compare, protectedSigner);

    public static async Task<UnixDeviceAccessEnrollment> ReadEnrollmentAsync(HostEndpoint endpoint, CancellationToken token)
    {
        var advertised = await QtCompanionIdentity.ReadIdentityAdvertisementAsync(endpoint, token).ConfigureAwait(false);
        if (!advertised.DeviceAccess) return UnixDeviceAccessEnrollment.NotRequired;
        var (identity, pin) = UnixQtIdentity.Read(advertised.Id, false);
        using (identity)
            return pin is null ? UnixDeviceAccessEnrollment.Required : UnixDeviceAccessEnrollment.Enrolled;
    }

    public static async Task<UnixAccessTarget?> FindAsync(HostEndpoint endpoint, HostProfile host,
        MoonlightQtCommandService engine, CancellationToken token, MoonlightQtCommandService? protectedSigner = null)
    {
        var advertised = await QtCompanionIdentity.ReadIdentityAdvertisementAsync(endpoint, token);
        var invite = host.InviteLink == null ? null : HostInvite.Parse(host.InviteLink);
        if (!advertised.DeviceAccess && invite?.HostKey == null && host.AccessHostKey == null) return null;
        if (!Guid.TryParse(advertised.Id, out var id) || (invite != null && invite.HostId != id))
            throw new AuthenticationException("设备标识与邀请不一致。");
        var init = await engine.ExecuteAsync(["--piulink-access-init"], TimeSpan.FromSeconds(5), token);
        string streamPin = init.StandardOutput.Trim();
        if (!init.IsSuccess || !DeviceProof.IsFingerprint(streamPin))
            throw new IOException("此主机需要支持设备授权的 PiuLink 串流引擎。请先在串流设置中选择新版引擎。");
        var (client, peer) = UnixQtIdentity.Read(advertised.Id, false);
        using (client)
            if (client.GetCertHashString(HashAlgorithmName.SHA256) != streamPin)
                throw new AuthenticationException("本机串流组件与设备配置使用了不同的身份。");
        using var previous = peer == null ? null : new X509Certificate2(peer);
        var previousPin = previous == null ? null : DeviceAccessProtocol.HostKey(previous);
        var pin = invite?.HostKey ?? host.AccessHostKey ?? previousPin;
        bool compare = pin == null;
        if (compare)
        {
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
            deadline.CancelAfter(TimeSpan.FromSeconds(4));
            using var socket = new TcpClient();
            await socket.ConnectAsync(endpoint.Host, advertised.CompanionPort, deadline.Token);
            var stream = socket.GetStream();
            await stream.WriteAsync(new byte[]{2}, deadline.Token);
            byte[] bytes = new byte[64];
            await stream.ReadExactlyAsync(bytes, deadline.Token);
            pin = Encoding.ASCII.GetString(bytes);
        }
        if (!DeviceProof.IsFingerprint(pin) || (host.AccessHostKey != null && host.AccessHostKey != pin) ||
            (previousPin != null && previousPin != pin)) throw new AuthenticationException("目标主机的身份已改变。");
        return new(endpoint, advertised.CompanionPort, engine, advertised.Id, invite, pin!, compare,
            OperatingSystem.IsMacOS() ? protectedSigner : null);
    }

    public Task<DeviceAccessClientResult> AuthorizeAsync(string? password, bool once, CancellationToken token)
        => AuthorizeAsync(password, once, allowLocalApproval: true, token);

    public async Task<DeviceAccessClientResult> AuthorizeAsync(string? password, bool once,
        bool allowLocalApproval, CancellationToken token)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(once ? 36 : 12));
        var (cert, _) = UnixQtIdentity.Read(hostId, false);
        using var identity = cert;
        using var socket = new TcpClient();
        await socket.ConnectAsync(endpoint.Host, companionPort, deadline.Token);
        once |= allowLocalApproval && password is null && LocalApprovalRoute.Matches(socket.Client);
        // DeviceAccessClient owns the longer approval-response deadline.
        var operationToken = once ? token : deadline.Token;
        byte[]? secret = invite?.AccessSecret == null ? null : Convert.FromHexString(invite.AccessSecret);
        try
        {
            DeviceAccessClientResult result;
            try
            {
                result = await DeviceAccessClient.AuthorizeAsync(socket.GetStream(), Fingerprint, identity, SignAsync,
                    Environment.MachineName, password, secret, operationToken, once, secret == null);
            }
            catch (AuthenticationException authError) when (OperatingSystem.IsMacOS() &&
                authError.InnerException?.Message.Contains("Internal error", StringComparison.OrdinalIgnoreCase) == true)
            {
                throw new AuthenticationException("应用组件已在后台更新，请退出并重新打开 PiuLink 后再连接。", authError);
            }
            if (result.Status != "Authorized") return result;
            if (result.PeerCertificate is not { } der) throw new AuthenticationException("主机没有提供证书。");
            var record = await engine.ExecuteAsync(["--piulink-access-enroll", hostId, endpoint.Host,
                endpoint.Port.ToString(System.Globalization.CultureInfo.InvariantCulture), Convert.ToBase64String(der),
                identity.GetCertHashString(HashAlgorithmName.SHA256)], TimeSpan.FromSeconds(5), operationToken);
            if (!record.IsSuccess) throw new IOException("串流组件未能保存已核对的配对信息。");
            for (int attempt = 0; ; attempt++)
            {
                var (current, stored) = UnixQtIdentity.Read(hostId, requirePair: false);
                using (current)
                {
                    if (!current.RawData.AsSpan().SequenceEqual(identity.RawData) ||
                        (stored != null && !der.AsSpan().SequenceEqual(stored)))
                        throw new AuthenticationException("配对身份与已核对的设备不一致。");
                }
                if (stored != null) return result;
                if (!OperatingSystem.IsMacOS() || attempt == 4)
                    throw new AuthenticationException("无法回读本次配对身份。");
                await Task.Delay(TimeSpan.FromMilliseconds(150), operationToken).ConfigureAwait(false);
            }
        }
        finally { if (secret != null) CryptographicOperations.ZeroMemory(secret); }
    }

    private Task<(byte[] Key, byte[] Signature)> SignAsync(string nonce, string streamPin, CancellationToken token) =>
        SignWithProtectedKeyAsync(engine, protectedSigner, Fingerprint, nonce, streamPin, token);

    internal static async Task<(byte[] Key, byte[] Signature)> SignWithProtectedKeyAsync(MoonlightQtCommandService engine,
        MoonlightQtCommandService? protectedSigner, string hostPin, string nonce, string streamPin, CancellationToken token)
    {
        var result = await engine.ExecuteAsync(["--piulink-access-sign", hostPin, nonce, streamPin],
            TimeSpan.FromSeconds(5), token);
        if (!result.IsSuccess && protectedSigner is not null)
            result = await protectedSigner.ExecuteAsync([hostPin, nonce, streamPin], TimeSpan.FromSeconds(5), token);
        if (!result.IsSuccess) throw new IOException("无法使用本机的设备签名密钥。");
        using var proof = JsonDocument.Parse(result.StandardOutput);
        return (proof.RootElement.GetProperty("key").GetBytesFromBase64(), proof.RootElement.GetProperty("signature").GetBytesFromBase64());
    }
}
