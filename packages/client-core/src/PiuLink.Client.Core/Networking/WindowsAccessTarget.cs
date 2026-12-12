using System.Net.Sockets;
using System.Runtime.Versioning;
using System.Security.Authentication;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using Microsoft.Win32;
using PiuLink.Client.Core.Streaming;
using PiuLink.Rendezvous;

namespace PiuLink.Client.Core.Networking;

[SupportedOSPlatform("windows")]
public sealed class WindowsAccessTarget
{
    private const string Known = @"Software\ATIPiu Labs\PiuLink Client\AccessHosts";
    private const string Qt = @"Software\Moonlight Game Streaming Project\Moonlight";
    private readonly HostEndpoint endpoint;
    private readonly int companionPort;
    private readonly string uuid;
    private readonly HostInvite? invitation;
    public string Fingerprint { get; }
    public bool RequiresComparison { get; }

    private WindowsAccessTarget(HostEndpoint endpoint, int companionPort, string uuid, string pin, HostInvite? invitation, bool compare)
        => (this.endpoint, this.companionPort, this.uuid, Fingerprint, this.invitation, RequiresComparison) =
            (endpoint, companionPort, uuid, pin, invitation, compare);

    public static async Task<WindowsAccessTarget?> FindAsync(HostEndpoint endpoint, string? link, CancellationToken token)
    {
        var (uuid, deviceAccess, _, companionPort) = await QtCompanionIdentity.ReadIdentityAdvertisementAsync(endpoint, token);
        if (!Guid.TryParse(uuid, out var id)) throw new IOException("主机标识无效。");
        var invite = link is null ? null : HostInvite.Parse(link);
        if (invite != null && invite.HostId != id) throw new AuthenticationException("邀请与目标电脑不匹配。");
        using var known = Registry.CurrentUser.OpenSubKey(Known);
        var saved = known?.GetValue(id.ToString("D")) as string;
        var pin = invite?.HostKey ?? saved;
        if (pin == null)
        {
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
            deadline.CancelAfter(TimeSpan.FromSeconds(2));
            try
            {
                using var socket = new TcpClient();
                await socket.ConnectAsync(endpoint.Host, companionPort, deadline.Token);
                using var stream = socket.GetStream();
                await stream.WriteAsync(new byte[] { 2 }, deadline.Token);
                var bytes = new byte[64];
                await stream.ReadExactlyAsync(bytes, deadline.Token);
                pin = Encoding.ASCII.GetString(bytes);
            }
            catch (Exception ex) when (!token.IsCancellationRequested && ex is IOException or SocketException or OperationCanceledException)
            {
                if (deviceAccess)
                    throw new IOException($"已找到电脑，但无法联系主机授权服务。请在对方电脑打开 PiuLink，检查 TCP {companionPort} 后重新连接。", ex);
                return null;
            }
        }
        if (!DeviceProof.IsFingerprint(pin) || (saved != null && !string.Equals(pin,saved,StringComparison.Ordinal)))
            throw new AuthenticationException("主机身份已更改。");
        var (identity, peer) = QtCompanionIdentity.ReadIdentity(uuid, false);
        using (identity)
        {
            if (peer != null)
            {
                using var cert = new X509Certificate2(peer);
                if (DeviceAccessProtocol.HostKey(cert) != pin) throw new AuthenticationException("主机与原配对证书不匹配。");
            }
        }
        return new(endpoint, companionPort, uuid, pin, invite, invite?.HostKey == null && saved == null && peer == null);
    }

    public async Task<DeviceAccessClientResult> AuthorizeAsync(string? password, bool once, CancellationToken token)
    {
        using var socket = new TcpClient();
        using (var deadline = CancellationTokenSource.CreateLinkedTokenSource(token))
        {
            deadline.CancelAfter(TimeSpan.FromSeconds(5));
            try { await socket.ConnectAsync(endpoint.Host, companionPort, deadline.Token); }
            catch (OperationCanceledException error) when (!token.IsCancellationRequested)
            {
                throw new TimeoutException("连接主机授权服务超时，请重新连接。", error);
            }
            catch (SocketException error)
            {
                throw new IOException($"无法连接主机授权服务。请检查对方电脑的 PiuLink 和 TCP {companionPort}。", error);
            }
        }
        using var key = WindowsDeviceKey.OpenOrCreate();
        var (certificate, _) = QtCompanionIdentity.ReadIdentity(uuid, false);
        using (certificate)
        {
            var secret = invitation?.AccessSecret is string text ? Convert.FromHexString(text) : null;
            try
            {
                var result = await DeviceAccessClient.AuthorizeAsync(socket.GetStream(), Fingerprint, certificate, key,
                    Environment.MachineName, password, secret, token,
                    once || (password is null && secret is null && LocalApprovalRoute.Matches(socket.Client)), secret is null);
                if (result.Status == "Authorized" && result.PeerCertificate != null)
                    RememberVerifiedPeer(result.PeerCertificate, certificate);
                return result;
            }
            finally { if (secret != null) CryptographicOperations.ZeroMemory(secret); }
        }
    }

    private void RememberVerifiedPeer(byte[] der, X509Certificate2 identity)
    {
        using var certificate = new X509Certificate2(der);
        if (DeviceAccessProtocol.HostKey(certificate) != Fingerprint) throw new AuthenticationException();
        using var mutex = new Mutex(false, @"Local\PiuLink.QtEnrollment");
        try { if (!mutex.WaitOne(TimeSpan.FromSeconds(3))) throw new IOException("另一台设备正在配对。"); }
        catch (AbandonedMutexException) { }
        try
        {
            using var settings = Registry.CurrentUser.OpenSubKey(Qt, writable:true) ?? throw new IOException("请先启动串流组件以生成本机身份。");
            if (settings.GetValue("certificate") == null || settings.GetValue("key") == null)
                throw new IOException("串流组件尚未生成本机身份。");
            var (current, previous) = QtCompanionIdentity.ReadIdentity(uuid, false);
            using (current)
                if (!current.RawData.AsSpan().SequenceEqual(identity.RawData) ||
                    (previous != null && !previous.AsSpan().SequenceEqual(der)))
                    throw new AuthenticationException("配对期间设备身份已更改。");
            if (previous == null)
            {
                using var pending = settings.OpenSubKey("hostsbackup");
                if (pending != null) throw new IOException("串流组件正在保存设备，请稍后重试。");
                using var hosts = settings.CreateSubKey("hosts");
                int count = Convert.ToInt32(hosts.GetValue("size",0), System.Globalization.CultureInfo.InvariantCulture);
                if (count is < 0 or >= 4096) throw new IOException("已保存的设备列表无效。");
                string? existing = null;
                int highestSlot = count;
                foreach (var slot in hosts.GetSubKeyNames())
                {
                    if (int.TryParse(slot, System.Globalization.NumberStyles.None, System.Globalization.CultureInfo.InvariantCulture, out int numericSlot) &&
                        numericSlot > highestSlot)
                        highestSlot = numericSlot;
                    using var row = hosts.OpenSubKey(slot);
                    if (string.Equals(row?.GetValue("uuid") as string, uuid, StringComparison.OrdinalIgnoreCase)) existing = slot;
                }
                if (highestSlot >= 4096) throw new IOException("已保存的设备列表无效。");
                int nextIndex = highestSlot + 1;
                string next = nextIndex.ToString(System.Globalization.CultureInfo.InvariantCulture);
                using var entry = hosts.CreateSubKey(existing ?? next);
                entry.SetValue("uuid",uuid);
                entry.SetValue("manualaddress",endpoint.Host);
                entry.SetValue("manualport",endpoint.Port);
                if (entry.GetValue("hostname") == null) entry.SetValue("hostname",endpoint.Host);
                entry.SetValue("srvcert",certificate.ExportCertificatePem());
                if (existing == null || existing == next) hosts.SetValue("size", nextIndex);
            }
            using var known = Registry.CurrentUser.CreateSubKey(Known);
            known.SetValue(Guid.Parse(uuid).ToString("D"),Fingerprint);
        }
        finally { mutex.ReleaseMutex(); }
    }
}
