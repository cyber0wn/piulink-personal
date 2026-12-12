using static PiuLink.Host.Services.DisplayTopologyService;

internal static class DisplayTopologyRebindTests
{
    internal static void Run()
    {
        var changed = MatchRestoreSources([
            (Route(1, 10), [Route(2, 10)]),
            (Route(2, 20), [Route(2, 20), Route(3, 20)])
        ]);
        Require(changed is not null && changed.Select(path => path.Source.Id).SequenceEqual([2u, 3u]),
            "A physical monitor's sole replacement source must displace another monitor's old alias.");

        var reassigned = MatchRestoreSources([
            (Route(1, 10), [Route(1, 10), Route(3, 10)]),
            (Route(2, 20), [Route(2, 20), Route(3, 20)]),
            (Route(4, 30), [Route(1, 30), Route(2, 30)])
        ]);
        Require(reassigned is not null && reassigned.Select(path => path.Source.Id).Distinct().Count() == 3,
            "Recovery must find a complete source assignment when every display has multiple choices.");

        var mirrored = MatchRestoreSources([
            (Route(1, 10), [Route(1, 10), Route(3, 10)]),
            (Route(1, 20), [Route(2, 20), Route(3, 20)]),
            (Route(2, 30), [Route(2, 30), Route(3, 30)])
        ]);
        Require(mirrored is not null && mirrored.Select(path => path.Source.Id).SequenceEqual([3u, 3u, 2u]) &&
            mirrored.Select(path => path.Target.Id).SequenceEqual([10u, 20u, 30u]),
            "Mirrored monitors must share a reachable source without merging independent desktops.");

        var acrossAdapters = MatchRestoreSources([
            (Route(1, 10), [Route(1, 10, adapter: 1)]),
            (Route(2, 20), [Route(1, 20, adapter: 2)])
        ]);
        Require(acrossAdapters is not null && acrossAdapters.Select(path => path.Source.Adapter.Low).SequenceEqual([1u, 2u]),
            "The same numbered source on different GPUs must remain independently usable.");

        Require(MatchRestoreSources([
            (Route(1, 10), [Route(2, 10)]),
            (Route(2, 20), [Route(2, 20)])
        ]) is null, "An impossible extended layout must not be submitted to Windows as a clone.");

        Console.WriteLine("PASS physical display source rebinding without accidental clones");
    }

    private static DisplayPath Route(uint source, uint target, uint adapter = 1) => new()
    {
        Source = new() { Adapter = new() { Low = adapter }, Id = source },
        Target = new() { Adapter = new() { Low = adapter }, Id = target }
    };

    private static void Require(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
    }
}
