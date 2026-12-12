using System.Net;
using System.Net.NetworkInformation;
using System.Net.Http.Json;
using System.Security.Cryptography;

namespace PiuLink.Rendezvous;

public static class InvitePublisher
{
    public static string NewOwner() => Convert.ToHexString(RandomNumberGenerator.GetBytes(32)).ToLowerInvariant();

    public static async Task<HostInvite> PublishAsync(string owner, CancellationToken token, string serviceBase = HostInvite.Base, int? httpPort = null)
    {
        var id = httpPort is int port
            ? await HostInvite.ReadHostIdAsync(IPAddress.Loopback, port, token).ConfigureAwait(false)
            : await HostInvite.ReadHostIdAsync(IPAddress.Loopback, httpPort, token).ConfigureAwait(false);
        var invite = HostInvite.FromOwner(owner, id, serviceBase);
        await PublishPresenceAsync(owner, invite, token).ConfigureAwait(false);
        return invite;
    }

    public static async Task PublishPresenceAsync(string owner, HostInvite invite, CancellationToken token)
    {
        var addresses = LocalCandidates().Take(12).Select(ip => ip.ToString()).ToArray();
        using var request = invite.Post("publish", owner);
        request.Content = JsonContent.Create(new HostInvite.Presence(invite.HostId, addresses));
        using var response = await HostInvite.DirectoryClient.SendAsync(request, token).ConfigureAwait(false);
        response.EnsureSuccessStatusCode();
    }

    public static IEnumerable<IPAddress> LocalCandidates() => NetworkInterface.GetAllNetworkInterfaces()
            .Where(n => n.OperationalStatus == OperationalStatus.Up && n.NetworkInterfaceType != NetworkInterfaceType.Loopback)
            .OrderByDescending(n => n.NetworkInterfaceType is NetworkInterfaceType.Ethernet or NetworkInterfaceType.Wireless80211)
            .SelectMany(n => n.GetIPProperties().UnicastAddresses)
            .Select(a => a.Address).Where(HostInvite.IsCandidate).Distinct();
}
