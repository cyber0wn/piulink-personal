using System.Net.Sockets;
using System.Security.Authentication;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Storage;
using PiuLink.Client.Core.Streaming;
using PiuLink.Mac;

internal static class MacPairedRouteRecoveryTests
{
    internal static async Task CheckAsync()
    {
        var old = new HostEndpoint("192.0.2.10", 48989);
        var current = old with { Port = 49111 };
        var impostor = old with { Port = 49012 };
        var host = new HostProfile(Guid.NewGuid(), "Fixture", old.MoonlightTarget, DateTimeOffset.UtcNow);
        var pairedId = Guid.NewGuid();
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        var token = deadline.Token;
        int scans = 0;
        var attempted = new List<HostEndpoint>();

        Task<Guid?> LegacyBinding(HostEndpoint endpoint, CancellationToken _) => Task.FromResult<Guid?>(
            endpoint == old ? pairedId : throw new InvalidOperationException("Expected the original Qt endpoint."));

        Task<IReadOnlyList<HostEndpoint>> Browse(CancellationToken _)
        {
            scans++;
            return Task.FromResult<IReadOnlyList<HostEndpoint>>([old, impostor, current, current]);
        }

        Task<Guid> VerifyMovedHost(HostEndpoint endpoint, Guid? expectedId, string? hostKey, CancellationToken _)
        {
            attempted.Add(endpoint);
            if (expectedId != pairedId || hostKey is not null) throw new InvalidOperationException("Expected the old paired identity.");
            return endpoint == old
                ? Task.FromException<Guid>(new HttpRequestException(HttpRequestError.ConnectionError, "Fixture socket refused",
                    new SocketException((int)SocketError.ConnectionRefused)))
                : endpoint == impostor
                    ? Task.FromException<Guid>(new AuthenticationException("Different pinned certificate"))
                    : Task.FromResult(pairedId);
        }

        var recovered = await MacPairedRouteRecovery.ResolveAsync(host, old, LegacyBinding, Browse, VerifyMovedHost, token);
        if (recovered != (current, pairedId) || scans != 1 || !attempted.SequenceEqual([old, impostor, current]))
            throw new InvalidOperationException("Expected exactly one Bonjour recovery and verification of the new port.");
        Console.WriteLine("PASS Mac recovers a changed Bonjour port only after validating the same paired host");

        var stalePair = await MacPairedRouteRecovery.ResolveAsync(host with { PairedHostId = pairedId }, old, LegacyBinding,
            Browse, (_, _, _, _) => Task.FromException<Guid>(new AuthenticationException("Changed existing certificate")), token);
        if (stalePair != (old, null) || scans != 1)
            throw new InvalidOperationException("The existing route must remain available for normal reauthorization without scanning.");
        Console.WriteLine("PASS Mac keeps the same endpoint for normal reauthorization after a preflight authentication failure");

        try
        {
            await MacPairedRouteRecovery.ResolveAsync(host with { PairedHostId = pairedId }, old, LegacyBinding, Browse,
                (_, _, _, _) => Task.FromException<Guid>(new GameStreamRouteIdentityMismatchException("Different stable Host UUID")), token);
            throw new InvalidOperationException("A different host on the original route must not be selected.");
        }
        catch (GameStreamRouteIdentityMismatchException) { }
        if (scans != 1) throw new InvalidOperationException("A changed host identity triggered a fallback scan.");
        Console.WriteLine("PASS Mac rejects a changed stable identity at the saved address without scanning");

        var unpaired = await MacPairedRouteRecovery.ResolveAsync(host, old, (_, _) => Task.FromResult<Guid?>(null), Browse,
            (_, _, _, _) => throw new InvalidOperationException("An unpaired host should retain its normal connection flow."), token);
        if (unpaired != (old, null) || scans != 1)
            throw new InvalidOperationException("An unpaired address was silently rebound.");
        Console.WriteLine("PASS Mac keeps an unpaired host on its saved route");

        var folder = Directory.CreateTempSubdirectory("piulink-mac-route-");
        try
        {
            var repository = new JsonHostRepository(Path.Combine(folder.FullName, "hosts.json"));
            var elsewhere = new HostProfile(Guid.NewGuid(), "Other", "192.0.2.11:48989", DateTimeOffset.UtcNow);
            await repository.SaveAsync([host with { Remark = "new remark", RecentApplications = ["Desktop"] }, elsewhere], token);
            await MacPairedRouteRecovery.SaveVerifiedRouteAsync(repository, host, current, pairedId, token);
            var saved = await repository.LoadAsync(token);
            if (saved[0] is not { Remark: "new remark", RecentApplications: ["Desktop"] } ||
                saved[0].PairedHostId != pairedId || saved[0].Address != current.MoonlightTarget || saved[1] != elsewhere)
                throw new InvalidOperationException("Address migration overwrote a concurrent profile change or an unrelated host.");
            try
            {
                await MacPairedRouteRecovery.SaveVerifiedRouteAsync(repository, host, impostor, pairedId, token);
                throw new Exception("Expected the newer endpoint to prevent a stale rebind.");
            }
            catch (InvalidOperationException) { }
            if ((await repository.LoadAsync(token))[0].Address != current.MoonlightTarget)
                throw new InvalidOperationException("A stale endpoint update overwrote the saved route.");
            Console.WriteLine("PASS Mac persists only verified address and host identity while preserving edits and pairing history");
        }
        finally { folder.Delete(recursive: true); }
    }
}
