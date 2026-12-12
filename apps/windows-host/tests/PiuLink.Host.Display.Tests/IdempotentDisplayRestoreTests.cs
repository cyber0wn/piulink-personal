using System.ComponentModel;
using System.Text.Json;
using PiuLink.Host.Services;
using static PiuLink.Host.Services.DisplayTopologyService;

internal static class IdempotentDisplayRestoreTests
{
    internal static void Run()
    {
        var route = new DisplayPath {
            Source = new Source { Id = 3, ModeIndex = 0 },
            Target = new Target { Id = 11, ModeIndex = 1, Available = 1, Scaling = 1,
                Rotation = 1, RefreshNumerator = 60000, RefreshDenominator = 1000 },
            Flags = 1
        };
        var source = new Mode { Type = 1, Id = 3, Data0 = 1920ul | 1080ul << 32, X = -800 };
        var signal = new Mode { Type = 2, Id = 11, Data0 = 148500000, Data1 = 60000, Data5 = 7 };
        var captured = new Snapshot([route], [source, signal], ["DISPLAY-A"]) {
            Layout = "DISPLAY-A|-800,0|4638564681600|1|60000/1000", Scales = new() { ["DISPLAY-A"] = 125 }
        };
        var options = new JsonSerializerOptions { IncludeFields = true };
        var saved = JsonSerializer.Deserialize<Snapshot>(JsonSerializer.Serialize(captured, options), options)!;
        void Check(bool expected, Snapshot now, string condition)
        {
            if (CanSkipRestore(saved, false, () => now) != expected)
                throw new Exception("Unexpected no-op recovery decision for " + condition);
        }
        Check(true, captured, "a journal snapshot already restored exactly");
        var solePhysical = PhysicalDisplayRecoveryPolicy.RequiresDesktopRedrive(true, false, 1);
        var multiplePhysical = PhysicalDisplayRecoveryPolicy.RequiresDesktopRedrive(true, false, 2);
        var virtualPrivacy = PhysicalDisplayRecoveryPolicy.RequiresDesktopRedrive(true, true, 1);
        var unresolved = PhysicalDisplayRecoveryPolicy.RequiresDesktopRedrive(true, null, 1);
        if (!CanSkipRestore(saved, solePhysical, () => captured) ||
            CanSkipRestore(saved, multiplePhysical, UnexpectedRead) ||
            CanSkipRestore(saved, virtualPrivacy, UnexpectedRead) ||
            CanSkipRestore(saved, unresolved, UnexpectedRead) ||
            PhysicalDisplayRecoveryPolicy.RequiresDesktopRedrive(false, true, 2))
            throw new Exception("An unchanged sole physical output should avoid redrive while exclusive topology changes remain protected.");
        var reordered = route;
        reordered.Source.ModeIndex = 1;
        reordered.Target.ModeIndex = 0;
        Check(true, captured with { Paths = [reordered], Modes = [signal, source] }, "reindexed mode table");
        Check(false, captured with { Layout = captured.Layout.Replace("60000/1000", "59940/1000") }, "small refresh change");
        Check(false, captured with { Scales = new() { ["DISPLAY-A"] = 100 } }, "DPI change");
        Check(false, captured with { Scales = new() }, "unavailable previously captured DPI");
        Check(false, captured with { TargetNames = ["DISPLAY-B"] }, "target replacement");
        Check(false, captured with { Paths = [route, route], TargetNames = ["DISPLAY-A", "DISPLAY-B"] }, "extra output");
        var changedSource = source;
        changedSource.X++;
        Check(false, captured with { Modes = [changedSource, signal] }, "source position despite stale signature");
        var changedSignal = signal;
        changedSignal.Data0++;
        Check(false, captured with { Modes = [source, changedSignal] }, "target pixel clock");
        var changedRoute = route;
        changedRoute.Target.Scaling++;
        Check(false, captured with { Paths = [changedRoute] }, "target scaling");
        changedRoute = route;
        changedRoute.Source.Id++;
        Check(false, captured with { Paths = [changedRoute] }, "source rebind");
        changedRoute = route;
        changedRoute.Source.ModeIndex = uint.MaxValue;
        Check(false, captured with { Paths = [changedRoute] }, "missing source mode");
        if (CanSkipRestore(saved with { PersistIdleLayout = true }, false, UnexpectedRead) ||
            CanSkipRestore(saved, true, UnexpectedRead) ||
            CanSkipRestore(saved with { Layout = "" }, false, UnexpectedRead) ||
            CanSkipRestore(saved, false, () => throw new Win32Exception(87)) ||
            CanSkipRestore(saved, false, () => throw new InvalidOperationException("Changing topology")))
            throw new Exception("Required display recovery was skipped");
        Console.WriteLine("PASS exact display readback, DPI, persistence, exclusive redrive and changing topology");
    }

    private static Snapshot UnexpectedRead() => throw new Exception("Fast path must not inspect this snapshot");
}
