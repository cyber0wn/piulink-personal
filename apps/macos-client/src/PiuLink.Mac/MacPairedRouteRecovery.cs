using System.Net.Sockets;
using System.Security.Authentication;
using System.Security.Cryptography;
using System.Xml;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Storage;
using PiuLink.Client.Core.Streaming;

namespace PiuLink.Mac;

internal static class MacPairedRouteRecovery
{
    private static readonly TimeSpan RouteBudget = TimeSpan.FromSeconds(3);
    private static readonly TimeSpan RecoveryBudget = TimeSpan.FromSeconds(8);

    internal static Task<(HostEndpoint Endpoint, Guid? HostId)> ResolveAsync(HostProfile host, HostEndpoint saved, CancellationToken token) =>
        ResolveAsync(host, saved, GameStreamSessionControl.FindMacPairedHostAsync, MacLanDiscovery.DiscoverAsync,
            GameStreamSessionControl.VerifyPairedRouteAsync, token);

    internal static async Task<(HostEndpoint Endpoint, Guid? HostId)> ResolveAsync(HostProfile host, HostEndpoint saved,
        Func<HostEndpoint, CancellationToken, Task<Guid?>> findPairedHost,
        Func<CancellationToken, Task<IReadOnlyList<HostEndpoint>>> browse,
        Func<HostEndpoint, Guid?, string?, CancellationToken, Task<Guid>> verify, CancellationToken token)
    {
        Guid? expectedId = host.PairedHostId;
        string? hostKey = host.AccessHostKey;
        if (expectedId is null && hostKey is null)
        {
            try { expectedId = await findPairedHost(saved, token); }
            catch (Exception error) when (error is IOException or XmlException or FormatException) { }
            if (expectedId is null) return (saved, null);
        }
        async Task<Guid> VerifyAsync(HostEndpoint endpoint, CancellationToken outerToken)
        {
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(outerToken);
            deadline.CancelAfter(RouteBudget);
            try { return await verify(endpoint, expectedId, hostKey, deadline.Token); }
            catch (OperationCanceledException) when (!outerToken.IsCancellationRequested)
            { throw new TimeoutException("等待主机验证连接超时。"); }
        }

        try { return (saved, await VerifyAsync(saved, token)); }
        catch (Exception error) when (!token.IsCancellationRequested && IsTransportFailure(error))
        {
            using var recovery = CancellationTokenSource.CreateLinkedTokenSource(token);
            recovery.CancelAfter(RecoveryBudget);
            try
            {
                var endpoints = (await browse(recovery.Token)).Where(endpoint => endpoint.Port != saved.Port)
                    .Distinct().OrderByDescending(endpoint => string.Equals(endpoint.Host, saved.Host, StringComparison.OrdinalIgnoreCase))
                    .Take(16).ToArray();
                foreach (var group in endpoints.Chunk(4))
                {
                    var verified = await Task.WhenAll(group.Select(async endpoint =>
                    {
                        try { return (Endpoint: endpoint, HostId: (Guid?)await VerifyAsync(endpoint, recovery.Token)); }
                        catch (Exception candidateError) when (candidateError is IOException or HttpRequestException or TimeoutException or
                            AuthenticationException or CryptographicException or XmlException or FormatException)
                        { return (Endpoint: endpoint, HostId: (Guid?)null); }
                    }));
                    foreach (var candidate in verified)
                        if (candidate.HostId.HasValue) return candidate;
                }
            }
            catch (OperationCanceledException) when (!token.IsCancellationRequested) { }
            catch (IOException) { }
            token.ThrowIfCancellationRequested();
            throw;
        }
        catch (Exception error) when (!token.IsCancellationRequested && error is not GameStreamRouteIdentityMismatchException &&
            error is AuthenticationException or CryptographicException or IOException or HttpRequestException or XmlException or FormatException)
        {
            // Authorization may be stale while this route is still correct. Keep the address and let the normal flow re-authorize.
            return (saved, null);
        }
    }

    private static bool IsTransportFailure(Exception error) => error is TimeoutException or
        HttpRequestException { HttpRequestError: HttpRequestError.NameResolutionError } or
        HttpRequestException { HttpRequestError: HttpRequestError.ConnectionError,
            InnerException: SocketException { SocketErrorCode: SocketError.ConnectionRefused or SocketError.TimedOut or
                SocketError.HostUnreachable or SocketError.NetworkUnreachable } };

    internal static Task SaveVerifiedRouteAsync(JsonHostRepository repository, HostProfile original, HostEndpoint endpoint,
        Guid hostId, CancellationToken token) => repository.MutateAsync(previous =>
    {
        string address = endpoint.MoonlightTarget;
        var current = previous.FirstOrDefault(host => host.Id == original.Id);
        if (current is null || current.Address != original.Address || current.InviteLink != null ||
            current.PreferredRouteId != null || current.PairedHostId != original.PairedHostId ||
            current.AccessHostKey != original.AccessHostKey)
            throw new InvalidOperationException("已保存的主机线路已变更，请重新连接。");
        if (address != original.Address && previous.Any(host => host.Id != original.Id &&
            string.Equals(host.Address, address, StringComparison.OrdinalIgnoreCase)))
            throw new InvalidOperationException("发现的端口已被另一个设备记录使用。");
        return previous.Select(host => host.Id == original.Id ? host with { Address = address, PairedHostId = hostId } : host).ToArray();
    }, token);
}
