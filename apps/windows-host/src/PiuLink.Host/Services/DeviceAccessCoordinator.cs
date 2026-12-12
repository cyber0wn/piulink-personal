using System.IO;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Security.Authentication;
using System.Security.Cryptography;
using PiuLink.Host.Core.Access;
using PiuLink.Host.Core.Sunshine;

namespace PiuLink.Host.Services;

/// <summary>Connects authenticated devices to the engine's display preparation and launch gate.</summary>
internal sealed class DeviceAccessCoordinator
{
    private readonly SunshineApiClient _engine;
    private readonly Func<SunshineDeviceCredential?> _credentials;
    private readonly DeviceAccessEndpoint _endpoint;
    private readonly SemaphoreSlim _changes = new(1, 1);

    public DeviceAccessCoordinator(SunshineApiClient engine, Func<SunshineDeviceCredential?> credentials, string statePath,
        Func<string, string, CancellationToken, Task<OwnerDecision>> confirmOwner, Action<string, string> notify, Action<string> invitationPresented)
    {
        _engine = engine;
        _credentials = credentials;
        using var certificate = PairedDisplaySecurity.LoadServerCertificate();
        HostKey = Convert.ToHexString(SHA256.HashData(certificate.PublicKey.ExportSubjectPublicKeyInfo()));
        Authority = new(HostKey, statePath);
        _endpoint = new(Authority, async (peer, channel, name, result, token) =>
        {
            var normalized = name?.Trim();
            var label = normalized is { Length: > 0 and <= 80 } && !normalized.Any(char.IsControl) ? normalized : "PiuLink";
            return await EngineAsync("enroll", channel.StreamCertificate, token, name: label, certificate: peer.ExportCertificatePem());
        }, confirmOwner, notify, invitationPresented, _changes,
            beforePersist: async (result, token) => result.PreviousStreamCertificate is not { } previous ||
                await RevokeCertificateAsync(previous, token),
            isCertificatePaired: fingerprint => PairedDisplaySecurity.ReadPairedFingerprints()?.Contains(fingerprint));
    }

    public DeviceAccessAuthority Authority { get; }
    public string HostKey { get; }
    public bool PublicEnabled => !StoreDistribution.IsStore && Authority.PublicEnabled;

    public async Task SetPublicAsync(bool enabled, CancellationToken token)
    {
        if (enabled && StoreDistribution.IsStore) throw new InvalidOperationException(StoreDistribution.LocalConnectionMessage);
        await _changes.WaitAsync(token);
        try
        {
            if (!enabled)
            {
                if (_credentials() is null)
                    throw new InvalidOperationException("本机管理凭据尚未就绪，请重启 PiuLink 被控端或检查 PiuLinkRustStream 服务后重试。");
                if (!await EngineAsync("revoke", "", token))
                    throw new InvalidOperationException("无法通知本机串流引擎撤销待处理连接，请确认 PiuLinkRustStream 服务已启动并重试。");
            }
            Authority.SetPublicEnabled(enabled);
        }
        finally { _changes.Release(); }
    }

    public async Task<bool> EnablePublicWithRecoveryCodeAsync(string code, CancellationToken token)
    {
        if (StoreDistribution.IsStore) return false;
        await _changes.WaitAsync(token);
        try { return Authority.EnablePublicWithRecoveryCode(code); }
        finally { _changes.Release(); }
    }

    public string? DiscoverKey(IPEndPoint peer, IPEndPoint local) =>
        !IsPublic(Normalize(peer.Address), local.Address) || PublicEnabled ? HostKey : null;

    public async Task AuthenticateAsync(Stream transport, IPEndPoint peer, IPEndPoint local, CancellationToken token)
    {
        using var identity = PairedDisplaySecurity.LoadServerCertificate();
        var remote = Normalize(peer.Address);
        bool isPublic = IsPublic(remote, local.Address);
        if (StoreDistribution.IsStore && isPublic) throw new AuthenticationException(StoreDistribution.LocalConnectionMessage);
        await _endpoint.HandleAsync(transport, identity, Route(remote, local.Address), isPublic, token);
    }

    public async Task<bool> PrepareAsync(string? permit, string owner, string requestId,
        IPEndPoint peer, IPEndPoint local, Func<Task<bool>> prepare, CancellationToken token)
    {
        await _changes.WaitAsync(token);
        try
        {
            var remote = Normalize(peer.Address);
            var route = Route(remote, local.Address);
            if (!Authority.BeginLaunchPreparation(permit, owner, route, requestId))
                throw new AuthenticationException("Device authorization required.");
            try
            {
                if (!await prepare()) return false;
            }
            catch (DisplayRecoveryInProgressException) { throw; }
            catch
            {
                Authority.ConsumeLaunchPermit(permit, owner, route);
                throw;
            }
            if (!Authority.ConsumeLaunchPermit(permit, owner, route))
                throw new AuthenticationException("Device authorization required.");
            if (!await EngineAsync("arm", owner, token, requestId: requestId, address: remote.ToString()))
                throw new IOException("The streaming engine could not authorize the prepared session.");
            return true;
        }
        finally { _changes.Release(); }
    }

    public async Task SetPasswordAsync(string password, CancellationToken token)
    {
        if (!DeviceAccessAuthority.ValidPassword(password)) throw new ArgumentException("Invalid connection password.", nameof(password));
        await _changes.WaitAsync(token);
        try
        {
            if (_credentials() is null)
                throw new InvalidOperationException("本机管理凭据尚未就绪，请重启 PiuLink 被控端或检查 PiuLinkRustStream 服务后重试。");
            if (!await EngineAsync("revoke", "", token))
                throw new InvalidOperationException("无法通知本机串流引擎重置旧授权，请确认 PiuLinkRustStream 服务已启动并重试。");
            Authority.SetPassword(password);
        }
        finally { _changes.Release(); }
    }

    public async Task<bool> ChangeTrustAsync(string key, bool trusted, CancellationToken token, bool? expectedTrust = null)
    {
        await _changes.WaitAsync(token);
        try
        {
            var device = Authority.GetDevices().FirstOrDefault(row => row.KeyFingerprint == key);
            if (device is null || (expectedTrust is bool expected && device.Trusted != expected) ||
                !await EngineAsync("revoke", device.StreamCertificate, token)) return false;
            return Authority.SetTrustFromLocalOwner(key, trusted);
        }
        finally { _changes.Release(); }
    }

    public async Task<bool> RemoveAsync(string key, CancellationToken token, bool? expectedTrust = null)
    {
        await _changes.WaitAsync(token);
        try
        {
            var device = Authority.GetDevices().FirstOrDefault(row => row.KeyFingerprint == key);
            if (device is null || (expectedTrust is bool expected && device.Trusted != expected) ||
                !await RevokeCertificateAsync(device.StreamCertificate, token)) return false;
            return Authority.RemoveDeviceFromLocalOwner(key);
        }
        finally { _changes.Release(); }
    }

    private async Task<bool> RevokeCertificateAsync(string certificate, CancellationToken token)
    {
        if (_credentials() is not { } auth || !await EngineAsync("revoke", certificate, token)) return false;
        foreach (var id in PairedDisplaySecurity.PairingIds(certificate))
            await _engine.RevokePairingAsync(id, auth.Username, auth.Secret);
        if (PairedDisplaySecurity.PairingIds(certificate).Count != 0) return false;
        new FileTransferPairingStore().RemoveByCertificate(certificate);
        return true;
    }

    private Task<bool> EngineAsync(string action, string owner, CancellationToken token, string? name = null,
        string? certificate = null, string? requestId = null, string? address = null) =>
        _credentials() is { } auth
            ? _engine.ConfigureDeviceAccessAsync(action, owner, auth.Username, auth.Secret, token, name, certificate, requestId, address)
            : Task.FromResult(false);

    private static Guid Route(IPAddress peer, IPAddress local)
    {
        var text = System.Text.Encoding.ASCII.GetBytes($"{Normalize(local)}\n{peer}");
        return new Guid(SHA256.HashData(text).AsSpan(0, 16));
    }

    private static IPAddress Normalize(IPAddress address) => address.IsIPv4MappedToIPv6 ? address.MapToIPv4() : address;

    private static bool IsPublic(IPAddress peer, IPAddress local)
    {
        if (IPAddress.IsLoopback(peer)) return true; // The authenticated P2P sidecar enters here.
        local = Normalize(local);
        foreach (var adapter in NetworkInterface.GetAllNetworkInterfaces())
        {
            if (adapter.OperationalStatus != OperationalStatus.Up) continue;
            foreach (var address in adapter.GetIPProperties().UnicastAddresses)
            {
                if (!Normalize(address.Address).Equals(local)) continue;
                if (adapter.Description.Contains("Tailscale", StringComparison.OrdinalIgnoreCase) && IsTailscale(peer))
                    return false;
                if (peer.AddressFamily == local.AddressFamily && IsPrivate(peer) &&
                    new IPNetwork(MaskNetwork(local, address.PrefixLength), address.PrefixLength).Contains(peer))
                    return false;
            }
        }
        return true;
    }

    private static IPAddress MaskNetwork(IPAddress address, int prefix)
    {
        var bytes = address.GetAddressBytes();
        for (var i = 0; i < bytes.Length; i++)
        {
            var remaining = Math.Clamp(prefix - i * 8, 0, 8);
            bytes[i] = (byte)(bytes[i] & (0xff << (8 - remaining)));
        }
        return new IPAddress(bytes);
    }

    private static bool IsPrivate(IPAddress address)
    {
        var bytes = address.GetAddressBytes();
        return address.AddressFamily == AddressFamily.InterNetwork
            ? bytes[0] == 10 || (bytes[0] == 172 && bytes[1] is >= 16 and <= 31) || (bytes[0] == 192 && bytes[1] == 168)
            : address.IsIPv6LinkLocal || (bytes[0] & 0xfe) == 0xfc;
    }

    private static bool IsTailscale(IPAddress address)
    {
        var bytes = address.GetAddressBytes();
        return address.AddressFamily == AddressFamily.InterNetwork
            ? bytes[0] == 100 && bytes[1] is >= 64 and <= 127
            : bytes.AsSpan(0, 6).SequenceEqual(new byte[] { 0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0 });
    }
}
