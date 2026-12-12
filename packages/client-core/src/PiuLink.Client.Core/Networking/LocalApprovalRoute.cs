using System.Net.Sockets;

namespace PiuLink.Client.Core.Networking;

internal static class LocalApprovalRoute
{
    internal static bool Matches(Socket socket)
    {
        if (socket.LocalEndPoint is not System.Net.IPEndPoint local || socket.RemoteEndPoint is not System.Net.IPEndPoint peer) return false;
        var source = local.Address.IsIPv4MappedToIPv6 ? local.Address.MapToIPv4() : local.Address;
        var target = peer.Address.IsIPv4MappedToIPv6 ? peer.Address.MapToIPv4() : peer.Address;
        if (source.GetAddressBytes() is not [192, 168, _, _] || target.GetAddressBytes() is not [192, 168, _, _]) return false;
        try
        {
            return System.Net.NetworkInformation.NetworkInterface.GetAllNetworkInterfaces()
                .Where(n => n.OperationalStatus == System.Net.NetworkInformation.OperationalStatus.Up)
                .SelectMany(n => n.GetIPProperties().UnicastAddresses)
                .Any(a => a.Address.Equals(source) && a.PrefixLength > 0 && a.IPv4Mask.GetAddressBytes()
                    .Select((mask, i) => (source.GetAddressBytes()[i] & mask) == (target.GetAddressBytes()[i] & mask)).All(same => same));
        }
        catch (System.Net.NetworkInformation.NetworkInformationException) { return false; }
    }
}
