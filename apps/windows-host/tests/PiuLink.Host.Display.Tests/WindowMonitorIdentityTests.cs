using System.Drawing;
using PiuLink.Host.Services;
using static PiuLink.Host.Services.WindowPlacementService;

internal static class WindowMonitorIdentityTests
{
    internal static void Run()
    {
        const string oldSource = @"\\.\DISPLAY1";
        const string newSource = @"\\.\DISPLAY3";
        const string originalTarget = @"\\?\DISPLAY#PANEL1#instance";
        const string otherTarget = @"\\?\DISPLAY#PANEL2#instance";
        var area = new Rectangle(-1920, 0, 1920, 1040);
        var saved = new PlacementMonitor(oldSource, originalTarget, area);
        Check(MatchesRecordedMonitor(saved, new(newSource, originalTarget.ToLowerInvariant(), area)),
            "A new GDI name for the same stable target must restore.");
        Check(!MatchesRecordedMonitor(saved, new(oldSource, otherTarget, area)),
            "Reusing the GDI name for another monitor must not restore.");
        Check(!MatchesRecordedMonitor(saved, new(oldSource, null, area)),
            "A known target must not use the old GDI name if readback is unavailable.");
        Check(!MatchesRecordedMonitor(saved, new(newSource, originalTarget, new(0, 0, 1920, 1040))),
            "A changed working area must not restore obsolete coordinates.");
        Check(MatchesRecordedMonitor(saved with { TargetPath = null }, new(oldSource, originalTarget, area)),
            "Legacy snapshots must still restore when the source and work area match.");
        Check(!MatchesRecordedMonitor(saved with { TargetPath = null }, new(newSource, originalTarget, area)),
            "Legacy snapshots cannot infer a renamed monitor from its work area alone.");

        var targets = DisplayTopologyService.UniqueWindowMonitorTargetPaths([
            (oldSource, originalTarget), (oldSource.ToLowerInvariant(), otherTarget),
            (newSource, originalTarget), (newSource.ToLowerInvariant(), originalTarget.ToLowerInvariant()),
            (@"\\.\DISPLAY4", "")
        ]);
        Check(targets.Count == 1 && targets.GetValueOrDefault(newSource.ToLowerInvariant()) == originalTarget,
            "A cloned or unknown source must not advertise a stable target.");
        var tracker = new DesktopRecoveryTracker();
        tracker.CaptureBaseline("same-layout");
        tracker.BeginTransition();
        tracker.Observe(true, "same-layout", 1000);
        Check(tracker.Observe(true, "same-layout", 4000, monitorIdentityReadable: false) == DesktopRecoveryAction.Wait && tracker.Pending,
            "A transient CCD read failure must keep the settled window placements pending.");
        Check(tracker.Observe(true, "same-layout", 4300) == DesktopRecoveryAction.Restore,
            "A valid CCD read must resume the pending placement without a new transition.");
        tracker.CaptureBaseline("same-layout");
        tracker.BeginTransition();
        tracker.Observe(true, "same-layout", 5000, monitorIdentityReadable: false);
        Check(tracker.Observe(true, "same-layout", 20000, monitorIdentityReadable: false) == DesktopRecoveryAction.Restore,
            "A persistent CCD read failure must not indefinitely block ordinary fallback recovery.");
        Console.WriteLine("PASS window restore monitor identity, GDI renumbering, clone guard, retry and legacy fallback");
    }

    private static void Check(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
    }
}
