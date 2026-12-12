using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Xml.Linq;

namespace PiuLink.Client.Core.Networking;

public sealed record DiscoveredHost(string Name, string Address)
{
    public Guid? HostId { get; init; }
}

public sealed class LanHostDiscoveryService
{
    public const int MinCustomPort = 1024;
    public const int MaxCustomPort = 65514;

    public async Task<IReadOnlyList<DiscoveredHost>> DiscoverAsync(
        CancellationToken cancellationToken = default,
        int? customPort = null)
    {
        var interfaces = NetworkInterface.GetAllNetworkInterfaces();
        var local = interfaces.SelectMany(n => n.GetIPProperties().UnicastAddresses).Select(a => a.Address.ToString()).ToHashSet();
        var addresses = interfaces
            .Where(n => n.OperationalStatus == OperationalStatus.Up && n.NetworkInterfaceType is not NetworkInterfaceType.Loopback)
            .SelectMany(n => n.GetIPProperties().UnicastAddresses)
            .Where(u => u.Address.AddressFamily == AddressFamily.InterNetwork && u.PrefixLength is >= 24 and <= 30 && IsLan(u.Address))
            .SelectMany(u => Candidates(u.Address, u.PrefixLength))
            .Where(address => !local.Contains(address)).Distinct().ToArray();
        return await ProbeEndpointsAsync(
            addresses.SelectMany(address => HostEndpoint.StandardEndpoints(address, customPort)),
            cancellationToken,
            customPort).ConfigureAwait(false);
    }

    public async Task<IReadOnlyList<DiscoveredHost>> ProbeEndpointsAsync(IEnumerable<HostEndpoint> endpoints,
        CancellationToken cancellationToken = default, int? customPort = null)
    {
        using var client = new HttpClient(new HttpClientHandler { UseProxy = false, AllowAutoRedirect = false });
        return await ProbeEndpointsAsync(client, endpoints, cancellationToken, customPort).ConfigureAwait(false);
    }

    internal static Task<IReadOnlyList<DiscoveredHost>> ProbeAddressesAsync(HttpClient client,
        IEnumerable<string> addresses, CancellationToken cancellationToken, int? customPort = null) =>
        ProbeEndpointsAsync(client, addresses.SelectMany(address => HostEndpoint.StandardEndpoints(address, customPort)),
            cancellationToken, customPort);

    internal static async Task<IReadOnlyList<DiscoveredHost>> ProbeEndpointsAsync(HttpClient client,
        IEnumerable<HostEndpoint> endpoints, CancellationToken cancellationToken, int? customPort = null)
    {
        var preferredPort = customPort is >= MinCustomPort and <= MaxCustomPort
            ? customPort.Value
            : HostEndpoint.DefaultSunshineHttpPort;
        using var gate = new SemaphoreSlim(48);
        var results = await Task.WhenAll(endpoints.Distinct().Select(async endpoint =>
        {
            await gate.WaitAsync(cancellationToken).ConfigureAwait(false);
            try { return (Endpoint: endpoint, Host: await ProbeAsync(client, endpoint, cancellationToken).ConfigureAwait(false)); }
            finally { gate.Release(); }
        })).ConfigureAwait(false);
        return results.Where(result => result.Host is not null)
            .OrderByDescending(result => result.Endpoint.Port == preferredPort)
            .ThenByDescending(result => result.Endpoint.Port == HostEndpoint.DefaultSunshineHttpPort)
            .DistinctBy(result => (result.Endpoint.Host, result.Host!.HostId,
                result.Host.HostId.HasValue &&
                    (result.Endpoint.Port == preferredPort ||
                     result.Endpoint.Port is HostEndpoint.DefaultSunshineHttpPort or HostEndpoint.LegacySunshineHttpPort)
                    ? preferredPort : result.Endpoint.Port))
            .Select(result => result.Host!).OrderBy(host => host.Name).ToArray();
    }

    private static bool IsLan(IPAddress address)
    {
        var b = address.GetAddressBytes();
        return b[0] == 10 || b[0] == 192 && b[1] == 168 || b[0] == 172 && b[1] is >= 16 and <= 31;
    }

    private static IEnumerable<string> Candidates(IPAddress address, int prefix)
    {
        var value = BitConverter.ToUInt32(address.GetAddressBytes().Reverse().ToArray());
        var mask = uint.MaxValue << (32 - prefix); var network = value & mask; var broadcast = network | ~mask;
        for (var candidate = network + 1; candidate < broadcast; candidate++)
            yield return new IPAddress(BitConverter.GetBytes(candidate).Reverse().ToArray()).ToString();
    }

    private static async Task<DiscoveredHost?> ProbeAsync(HttpClient client, HostEndpoint endpoint, CancellationToken token)
    {
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(token); timeout.CancelAfter(450);
        try
        {
            var uri = new UriBuilder("http", endpoint.Host, endpoint.Port, "serverinfo").Uri;
            using var response = await client.GetAsync(uri,
                HttpCompletionOption.ResponseHeadersRead, timeout.Token).ConfigureAwait(false);
            if (!response.IsSuccessStatusCode) return null;
            await using var stream = await response.Content.ReadAsStreamAsync(timeout.Token).ConfigureAwait(false);
            using var output = new MemoryStream();
            var buffer = new byte[4096];
            int count;
            while ((count = await stream.ReadAsync(buffer, timeout.Token).ConfigureAwait(false)) > 0)
            {
                if (output.Length + count > 32768) return null;
                output.Write(buffer, 0, count);
            }
            var xml = System.Text.Encoding.UTF8.GetString(output.ToArray());
            var root = XDocument.Parse(xml).Root;
            if (root?.Name != "root" || root.Attribute("status_code")?.Value is not (null or "200") ||
                string.IsNullOrWhiteSpace(root.Element("appversion")?.Value)) return null;
            var name = root.Element("hostname")?.Value;
            string address = endpoint.MoonlightTarget;
            var hostId = Guid.TryParse(root.Element("uniqueid")?.Value, out var id) && id != Guid.Empty ? id : (Guid?)null;
            return new(string.IsNullOrWhiteSpace(name) ? address : name.Trim(), address) { HostId = hostId };
        }
        catch (OperationCanceledException) when (!token.IsCancellationRequested) { return null; }
        catch (Exception error) when (error is HttpRequestException or IOException or System.Xml.XmlException) { return null; }
    }
}
