using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using PiuLink.Client.Core.Networking;

namespace PiuLink.Mac;

internal static class MacLanDiscovery
{
    private const string SystemLibrary = "/usr/lib/libSystem.B.dylib";
    private const string GameStreamService = "_nvstream._tcp";
    private const string LocalDomain = "local.";
    private const uint Add = 2;
    private const uint IPv4AndIPv6 = 3;
    private const int MaximumServices = 64;
    private static readonly TimeSpan SearchBudget = TimeSpan.FromSeconds(4);
    private const short Readable = 1;

    private sealed record Service(uint Interface, string Name, string Type, string Domain);
    private sealed record Target(uint Interface, string Name, ushort Port);

    internal static Task<IReadOnlyList<HostEndpoint>> DiscoverAsync(CancellationToken cancellationToken = default) =>
        OperatingSystem.IsMacOS()
            ? Task.Run(() => Discover(cancellationToken), cancellationToken)
            : Task.FromResult<IReadOnlyList<HostEndpoint>>([]);

    private static IReadOnlyList<HostEndpoint> Discover(CancellationToken token)
    {
        var elapsed = Stopwatch.StartNew();
        TimeSpan PhaseBudget(int milliseconds) =>
            TimeSpan.FromMilliseconds(Math.Min(milliseconds, (SearchBudget - elapsed.Elapsed).TotalMilliseconds));
        var services = new HashSet<Service>();
        int browseError = 0;
        BrowseReply onBrowse = (_, flags, index, error, name, type, domain, _) =>
        {
            if (error != 0)
            {
                browseError = error;
                return;
            }
            if (Marshal.PtrToStringUTF8(name) is not { Length: > 0 } instance ||
                Marshal.PtrToStringUTF8(type) is not { Length: > 0 } serviceType ||
                Marshal.PtrToStringUTF8(domain) is not { Length: > 0 } replyDomain ||
                !string.Equals(replyDomain, LocalDomain, StringComparison.OrdinalIgnoreCase))
                return;
            var service = new Service(index, instance, serviceType, replyDomain);
            if ((flags & Add) == 0) services.Remove(service);
            else if (services.Count < MaximumServices) services.Add(service);
        };
        int result = DNSServiceBrowse(out var browseRef, 0, 0, GameStreamService, LocalDomain, onBrowse, 0);
        using (var browse = Query.Create(result, browseRef, onBrowse) ?? throw BrowseFailure(result))
        {
            Pump([browse], PhaseBudget(1500), token);
            if (browseError != 0 || browse.Error != 0) throw BrowseFailure(browseError != 0 ? browseError : browse.Error);
        }

        var targets = new HashSet<Target>();
        var queries = new List<Query>();
        try
        {
            foreach (var service in services)
            {
                token.ThrowIfCancellationRequested();
                if (elapsed.Elapsed >= SearchBudget) break;
                ResolveReply onResolve = (_, _, index, error, _, target, port, _, _, _) =>
                {
                    if (error != 0 || port == 0 || targets.Count >= MaximumServices ||
                        Marshal.PtrToStringUTF8(target) is not { } name ||
                        name.Contains('\\') || !name.EndsWith(".local.", StringComparison.OrdinalIgnoreCase))
                        return;
                    uint resolvedInterface = index == 0 ? service.Interface : index;
                    targets.Add(new Target(resolvedInterface, name, (ushort)IPAddress.NetworkToHostOrder((short)port)));
                };
                result = DNSServiceResolve(out var resolveRef, 0, service.Interface, service.Name, service.Type,
                    service.Domain, onResolve, 0);
                if (Query.Create(result, resolveRef, onResolve) is { } query) queries.Add(query);
            }
            Pump(queries, PhaseBudget(1100), token);
        }
        finally
        {
            foreach (var query in queries) query.Dispose();
            queries.Clear();
        }

        var addresses = new Dictionary<Target, HashSet<IPAddress>>();
        try
        {
            foreach (var target in targets)
            {
                token.ThrowIfCancellationRequested();
                if (elapsed.Elapsed >= SearchBudget) break;
                var found = new HashSet<IPAddress>();
                AddressReply onAddress = (_, flags, index, error, _, address, _, _) =>
                {
                    if (error != 0 || DecodeAddress(address, index == 0 ? target.Interface : index) is not { } ip) return;
                    if ((flags & Add) == 0) found.Remove(ip);
                    else if (found.Count < 8) found.Add(ip);
                };
                result = DNSServiceGetAddrInfo(out var addressRef, 0, target.Interface, IPv4AndIPv6, target.Name,
                    onAddress, 0);
                if (Query.Create(result, addressRef, onAddress) is { } query)
                {
                    queries.Add(query);
                    addresses.Add(target, found);
                }
            }
            Pump(queries, PhaseBudget(1000), token);
        }
        finally
        {
            foreach (var query in queries) query.Dispose();
        }

        token.ThrowIfCancellationRequested();
        return addresses.SelectMany(pair => pair.Value.Select(ip => new HostEndpoint(ip.ToString(), pair.Key.Port)))
            .Distinct().OrderBy(endpoint => endpoint.Host, StringComparer.Ordinal).ThenBy(endpoint => endpoint.Port)
            .ToArray();
    }

    private static IOException BrowseFailure(int error) => new($"Bonjour 搜索未能完成（{error}）。");

    private static IPAddress? DecodeAddress(nint address, uint index)
    {
        if (address == 0) return null;
        int length = Marshal.ReadByte(address, 0);
        if (length < 2) return null;
        int family = Marshal.ReadByte(address, 1);
        // Darwin sockaddr_in and sockaddr_in6 store the length and family in their first two bytes.
        IPAddress ip;
        if (family == 2 && length >= 16)
        {
            var bytes = new byte[4];
            Marshal.Copy(address + 4, bytes, 0, bytes.Length);
            ip = new IPAddress(bytes);
        }
        else if (family == 30 && length >= 28)
        {
            var bytes = new byte[16];
            Marshal.Copy(address + 8, bytes, 0, bytes.Length);
            uint scope = unchecked((uint)Marshal.ReadInt32(address, 24));
            ip = new IPAddress(bytes, scope);
            if (ip.IsIPv6LinkLocal && scope is 0 or >= 0xfffffffb)
            {
                // DNS-SD uses high reserved values for logical interfaces that cannot scope a socket.
                if (index is 0 or >= 0xfffffffb) return null;
                ip.ScopeId = index;
            }
            if (ip.IsIPv4MappedToIPv6) ip = ip.MapToIPv4();
        }
        else return null;

        if (ip.Equals(IPAddress.Any) || ip.Equals(IPAddress.IPv6Any) || ip.Equals(IPAddress.Broadcast) ||
            ip.IsIPv6Multicast || ip.AddressFamily == AddressFamily.InterNetwork &&
            ip.GetAddressBytes()[0] is >= 224 and <= 239)
            return null;
        return ip;
    }

    private static void Pump(IReadOnlyList<Query> queries, TimeSpan budget, CancellationToken token)
    {
        if (queries.Count == 0) return;
        var descriptors = queries.Select(query => new PollDescriptor { FileDescriptor = query.FileDescriptor, Events = Readable })
            .ToArray();
        var elapsed = Stopwatch.StartNew();
        while (elapsed.Elapsed < budget)
        {
            token.ThrowIfCancellationRequested();
            if (Array.TrueForAll(descriptors, descriptor => descriptor.FileDescriptor < 0)) break;
            int timeout = (int)Math.Ceiling((budget - elapsed.Elapsed).TotalMilliseconds);
            int ready = poll(descriptors, (uint)descriptors.Length, Math.Clamp(timeout, 0, 60));
            if (ready < 0)
            {
                int error = Marshal.GetLastPInvokeError();
                if (error == 4) continue; // EINTR
                throw new IOException($"无法读取 Bonjour 搜索结果（{error}）。");
            }
            if (ready == 0) continue;
            for (int i = 0; i < descriptors.Length; i++)
            {
                token.ThrowIfCancellationRequested();
                short events = descriptors[i].ReturnedEvents;
                if (events == 0) continue;
                // Only process readable sockets. Otherwise DNSServiceProcessResult can block.
                queries[i].Error = (events & Readable) != 0 ? DNSServiceProcessResult(queries[i].Reference) : -1;
                if (queries[i].Error != 0) descriptors[i].FileDescriptor = -1;
            }
        }
    }

    private sealed class Query(nint reference, int descriptor, Delegate callback) : IDisposable
    {
        internal nint Reference { get; } = reference;
        internal int FileDescriptor { get; } = descriptor;
        internal int Error { get; set; }

        internal static Query? Create(int error, nint reference, Delegate callback)
        {
            if (error != 0 || reference == 0) return null;
            int descriptor = DNSServiceRefSockFD(reference);
            if (descriptor >= 0) return new Query(reference, descriptor, callback);
            DNSServiceRefDeallocate(reference);
            GC.KeepAlive(callback);
            return null;
        }

        public void Dispose()
        {
            DNSServiceRefDeallocate(Reference);
            // The DNS-SD library owns the unmanaged function pointer until deallocation.
            GC.KeepAlive(callback);
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PollDescriptor
    {
        internal int FileDescriptor;
        internal short Events;
        internal short ReturnedEvents;
    }

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void BrowseReply(nint reference, uint flags, uint index, int error, nint name, nint type,
        nint domain, nint context);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void ResolveReply(nint reference, uint flags, uint index, int error, nint name, nint target,
        ushort port, ushort textLength, nint text, nint context);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void AddressReply(nint reference, uint flags, uint index, int error, nint hostname,
        nint address, uint ttl, nint context);

    [DllImport(SystemLibrary, CallingConvention = CallingConvention.Cdecl)]
    private static extern int DNSServiceBrowse(out nint reference, uint flags, uint index,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string type, [MarshalAs(UnmanagedType.LPUTF8Str)] string domain,
        BrowseReply callback, nint context);

    [DllImport(SystemLibrary, CallingConvention = CallingConvention.Cdecl)]
    private static extern int DNSServiceResolve(out nint reference, uint flags, uint index,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string name, [MarshalAs(UnmanagedType.LPUTF8Str)] string type,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string domain, ResolveReply callback, nint context);

    [DllImport(SystemLibrary, CallingConvention = CallingConvention.Cdecl)]
    private static extern int DNSServiceGetAddrInfo(out nint reference, uint flags, uint index, uint protocol,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string hostname, AddressReply callback, nint context);

    [DllImport(SystemLibrary, CallingConvention = CallingConvention.Cdecl)]
    private static extern int DNSServiceRefSockFD(nint reference);

    [DllImport(SystemLibrary, CallingConvention = CallingConvention.Cdecl)]
    private static extern int DNSServiceProcessResult(nint reference);

    [DllImport(SystemLibrary, CallingConvention = CallingConvention.Cdecl)]
    private static extern void DNSServiceRefDeallocate(nint reference);

    [DllImport(SystemLibrary, CallingConvention = CallingConvention.Cdecl, SetLastError = true)]
    private static extern int poll([In, Out] PollDescriptor[] descriptors, uint count, int timeout);
}
