using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;

namespace PiuLink.Client.Core.Networking;

public sealed class WakeOnLanService
{
    private static readonly int[] StaticPorts = [7, 9, 47009];
    private static readonly int[] DynamicPorts = [47998, 47999, 48000, 48002, 48010];

    public static byte[] CreateMagicPacket(string macAddress)
    {
        if (string.IsNullOrWhiteSpace(macAddress) ||
            macAddress.Any(ch => !Uri.IsHexDigit(ch) && ch is not (':' or '-' or '.' or ' ')))
            throw new FormatException("MAC address contains invalid characters.");
        var compact = new string(macAddress.Where(Uri.IsHexDigit).ToArray());
        if (compact.Length != 12)
            throw new FormatException("MAC address must contain exactly six hexadecimal bytes.");
        var mac = Convert.FromHexString(compact);
        if (mac.All(b => b == 0) || (mac[0] & 1) != 0)
            throw new FormatException("MAC address must be a non-zero unicast address.");
        var packet = new byte[102];
        Array.Fill(packet, (byte)0xFF, 0, 6);
        for (var offset = 6; offset < packet.Length; offset += mac.Length)
            Buffer.BlockCopy(mac, 0, packet, offset, mac.Length);
        return packet;
    }

    internal static IPAddress? SubnetBroadcast(IPAddress ip, IPAddress mask)
    {
        if (ip.AddressFamily != AddressFamily.InterNetwork || mask.AddressFamily != AddressFamily.InterNetwork)
            return null;
        var ipBytes = ip.GetAddressBytes();
        var maskBytes = mask.GetAddressBytes();
        if (maskBytes.All(b => b == 0) || maskBytes.All(b => b == 255))
            return null;
        var bcast = new byte[4];
        for (var i = 0; i < 4; i++)
            bcast[i] = (byte)(ipBytes[i] | ~maskBytes[i]);
        return new IPAddress(bcast);
    }

    public async Task SendAsync(HostEndpoint endpoint, string macAddress, CancellationToken token = default)
    {
        var packet = CreateMagicPacket(macAddress);
        var ports = StaticPorts.Concat(DynamicPorts.Select(port => port - 47989 + endpoint.Port))
            .Where(port => port is >= 1 and <= 65535).Distinct().ToArray();
        var sent = 0;

        try
        {
            foreach (var iface in NetworkInterface.GetAllNetworkInterfaces())
            {
                if (iface.OperationalStatus != OperationalStatus.Up ||
                    iface.NetworkInterfaceType is NetworkInterfaceType.Loopback or NetworkInterfaceType.Tunnel)
                    continue;
                foreach (var uni in iface.GetIPProperties().UnicastAddresses)
                {
                    if (uni.Address.AddressFamily != AddressFamily.InterNetwork ||
                        IPAddress.IsLoopback(uni.Address))
                        continue;
                    token.ThrowIfCancellationRequested();
                    try
                    {
                        using var nicSock = new UdpClient(new IPEndPoint(uni.Address, 0)) { EnableBroadcast = true };
                        var nicTargets = new HashSet<IPAddress> { IPAddress.Broadcast };
                        if (uni.IPv4Mask is { } mask && SubnetBroadcast(uni.Address, mask) is { } bcast)
                            nicTargets.Add(bcast);
                        foreach (var address in nicTargets)
                            foreach (var port in ports)
                            {
                                token.ThrowIfCancellationRequested();
                                try { await nicSock.SendAsync(packet, new IPEndPoint(address, port), token); sent++; }
                                catch (SocketException) { }
                            }
                    }
                    catch (SocketException) { }
                }
            }
        }
        catch (NetworkInformationException) { }

        using var socket = new UdpClient(AddressFamily.InterNetwork) { EnableBroadcast = true };
        var destinations = new HashSet<IPAddress>();
        if (sent == 0) destinations.Add(IPAddress.Broadcast);
        if (!string.IsNullOrWhiteSpace(endpoint.Host) &&
            !string.Equals(endpoint.Host, "localhost", StringComparison.OrdinalIgnoreCase))
        {
            try
            {
                foreach (var address in await Dns.GetHostAddressesAsync(endpoint.Host, token))
                    if (address.AddressFamily == AddressFamily.InterNetwork &&
                        !IPAddress.IsLoopback(address) && !address.Equals(IPAddress.Any))
                        destinations.Add(address);
            }
            catch (SocketException) { }
        }
        foreach (var address in destinations)
            foreach (var port in ports) {
                token.ThrowIfCancellationRequested();
                try { await socket.SendAsync(packet, new IPEndPoint(address, port), token); sent++; }
                catch (SocketException) { }
            }
        if (sent == 0) throw new IOException("No Wake-on-LAN packet could be sent.");
    }
}
