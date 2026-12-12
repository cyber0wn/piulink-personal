using System.Net;
using System.Net.Sockets;

namespace PiuLink.Client.Core.Networking;

public enum InviteConnectionStage { ExistingTunnel, PublishedAddresses, HostIdentity, RegisterPunch, NegotiateTunnel, VerifyTunnel }

public sealed record HostEndpoint(string Host, int Port)
{
    public const int DefaultSunshineHttpPort = 48989;
    public const int LegacySunshineHttpPort = 47989;

    internal static IEnumerable<HostEndpoint> StandardEndpoints(string host, int? customPort = null)
    {
        if (customPort is >= 1024 and <= 65514 && customPort.Value != DefaultSunshineHttpPort)
        {
            yield return new(host, customPort.Value);
        }
        yield return new(host, DefaultSunshineHttpPort);
        if (LegacySunshineHttpPort != DefaultSunshineHttpPort && customPort != LegacySunshineHttpPort)
        {
            yield return new(host, LegacySunshineHttpPort);
        }
    }

    internal static HostEndpoint ParseLegacySavedAddress(string address) =>
        Parse(address, LegacySunshineHttpPort);

    private static bool HasExplicitPort(string value)
    {
        value = value.Trim();
        return value.StartsWith('[')
            ? !value.EndsWith(']')
            : value.Count(character => character == ':') == 1;
    }

    internal static int? StandardHttpsPort(int httpPort) =>
        httpPort is > 5 and <= ushort.MaxValue ? httpPort - 5 : null;

    public static Task DisconnectInviteAsync(string? link) =>
        link != null && PiuLink.Rendezvous.HostInvite.Parse(link) is { IsDirectOnly: false } invite
            ? DirectInviteClient.DisconnectAsync(invite) : Task.CompletedTask;

    public static Task<HostEndpoint> ResolveAsync(string input, string? cached = null, CancellationToken token = default, bool useP2p = false,
        IProgress<InviteConnectionStage>? progress = null, int? customPort = null) =>
        ResolveAsync(input, cached, token, useP2p, progress, null, customPort);

    public static async Task<HostEndpoint> ResolveAsync(string input, string? cached, CancellationToken token, bool useP2p,
        IProgress<InviteConnectionStage>? progress, Action<Func<Task>>? tunnelCreated, int? customPort = null)
    {
        var effectiveDefaultPort = customPort is >= 1024 and <= 65514
            ? customPort.Value
            : DefaultSunshineHttpPort;
        var invite = PiuLink.Rendezvous.HostInvite.Parse(input);
        if (invite == null)
        {
            var endpoint = Parse(input, effectiveDefaultPort);
            if (HasExplicitPort(input)) return endpoint;
            var available = await new LanHostDiscoveryService().ProbeEndpointsAsync(
                StandardEndpoints(endpoint.Host, customPort), token, customPort).ConfigureAwait(false);
            if (available.Any(host => host.Address == endpoint.MoonlightTarget)) return endpoint;
            var standard = endpoint with { Port = DefaultSunshineHttpPort };
            if (available.Any(host => host.Address == standard.MoonlightTarget)) return standard;
            var legacy = endpoint with { Port = LegacySunshineHttpPort };
            return available.Any(host => host.Address == legacy.MoonlightTarget) ? legacy : endpoint;
        }
        if (invite.IsDirectOnly)
        {
            progress?.Report(InviteConnectionStage.PublishedAddresses);
            return Parse(await invite.ResolveAsync(null, token, preferredPort: customPort).ConfigureAwait(false), effectiveDefaultPort);
        }

        progress?.Report(InviteConnectionStage.ExistingTunnel);
        var active = await DirectInviteClient.ActiveAddressAsync(invite, token).ConfigureAwait(false);
        if (active != null) return Parse(active, effectiveDefaultPort);
        Func<CancellationToken,Task<string>>? punch = OperatingSystem.IsWindows() || OperatingSystem.IsLinux() || OperatingSystem.IsMacOS() ?
            ct => DirectInviteClient.ConnectAsync(invite, ct, progress, tunnelCreated) : null;
        if (useP2p && punch != null) return Parse(await punch(token).ConfigureAwait(false), effectiveDefaultPort);
        progress?.Report(InviteConnectionStage.PublishedAddresses);
        return Parse(await invite.ResolveAsync(cached, token, punch, customPort).ConfigureAwait(false), effectiveDefaultPort);
    }

    public string MoonlightTarget =>
        IPAddress.TryParse(Host, out var address) && address.AddressFamily == AddressFamily.InterNetworkV6
            ? $"[{Host}]:{Port}"
            : $"{Host}:{Port}";

    public bool IsTailscaleAddress
    {
        get
        {
            if (Host.EndsWith(".ts.net", StringComparison.OrdinalIgnoreCase))
            {
                return true;
            }

            if (!IPAddress.TryParse(Host, out var address))
            {
                return false;
            }

            var bytes = address.GetAddressBytes();
            if (address.AddressFamily == AddressFamily.InterNetwork)
            {
                return bytes[0] == 100 && bytes[1] is >= 64 and <= 127;
            }

            // Every tailnet receives IPv6 addresses from fd7a:115c:a1e0::/48.
            return address.AddressFamily == AddressFamily.InterNetworkV6 &&
                   bytes.Length == 16 &&
                   bytes[0] == 0xfd && bytes[1] == 0x7a &&
                   bytes[2] == 0x11 && bytes[3] == 0x5c &&
                   bytes[4] == 0xa1 && bytes[5] == 0xe0;
        }
    }

    public static HostEndpoint Parse(string input, int defaultPort = DefaultSunshineHttpPort)
    {
        if (defaultPort is < 1 or > 65535)
        {
            throw new ArgumentOutOfRangeException(nameof(defaultPort), "Default port must be between 1 and 65535.");
        }

        if (string.IsNullOrWhiteSpace(input))
        {
            throw new FormatException("Enter an IP address or host name.");
        }

        var value = input.Trim();
        if (value.Contains("://", StringComparison.Ordinal) || value.Any(char.IsWhiteSpace))
        {
            throw new FormatException("Enter a host name or IP address without a URL scheme or spaces.");
        }

        string host;
        var port = defaultPort;

        if (value.StartsWith("[", StringComparison.Ordinal))
        {
            var closingBracket = value.IndexOf(']');
            if (closingBracket <= 1)
            {
                throw new FormatException("Invalid bracketed IPv6 address.");
            }

            host = value[1..closingBracket];
            if (!IPAddress.TryParse(host, out var ipv6) || ipv6.AddressFamily != AddressFamily.InterNetworkV6)
                throw new FormatException("Invalid bracketed IPv6 address.");
            var suffix = value[(closingBracket + 1)..];
            if (suffix.Length > 0)
            {
                if (!suffix.StartsWith(':') || !TryParsePort(suffix[1..], out port))
                {
                    throw new FormatException("Invalid port.");
                }
            }
        }
        else if (IPAddress.TryParse(value, out var directAddress) &&
                 directAddress.AddressFamily == AddressFamily.InterNetworkV6)
        {
            host = value;
        }
        else
        {
            var colon = value.LastIndexOf(':');
            if (colon > 0 && value.IndexOf(':') == colon)
            {
                if (!TryParsePort(value[(colon + 1)..], out port))
                {
                    throw new FormatException("Invalid port.");
                }

                host = value[..colon];
            }
            else
            {
                host = value;
            }
        }

        if (string.IsNullOrWhiteSpace(host) || host.Length > 253 || host.StartsWith('-'))
        {
            throw new FormatException("Invalid host name.");
        }

        if (!IPAddress.TryParse(host, out _) && Uri.CheckHostName(host) == UriHostNameType.Unknown)
        {
            throw new FormatException("Invalid host name or IP address.");
        }

        return new HostEndpoint(host, port);
    }

    private static bool TryParsePort(string value, out int port) =>
        int.TryParse(value, out port) && port is >= 1 and <= 65535;
}
