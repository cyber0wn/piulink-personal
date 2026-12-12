using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;
using Microsoft.Win32;

namespace PiuLink.Host.Services;

internal static class ManagedVirtualDisplayAcceptance
{
    private const string Adapter = @"ROOT\DISPLAY\PIULINK";
    private static readonly string[] Runs = ["extension-exit", "extension-drop", "super-exit", "super-drop"];

    internal sealed record Evidence(string Computer, uint ConsoleSession, DateTimeOffset CapturedAt, bool Started, bool PersistentlyDisabled,
        uint Problem, int Active, int Connected, int ManagedActive, int ManagedConnected, int PhysicalActive,
        string PhysicalLayout, string PhysicalScales, int ActiveSources, int PhysicalSources, int PhysicalScalesRead);

    private static readonly JsonSerializerOptions Json = new() { WriteIndented = true };

    internal static bool TryRun(string[] args)
    {
        if (args is not ["--capture-managed-display" or "--verify-managed-display", _]) return false;
        try
        {
            if (args[0] == "--capture-managed-display")
            {
                var evidence = Capture();
                using var file = new FileStream(args[1], FileMode.CreateNew, FileAccess.Write);
                JsonSerializer.Serialize(file, evidence, Json);
            }
            else
            {
                Check(phase => JsonSerializer.Deserialize<Evidence>(
                    File.ReadAllText(Path.Combine(args[1], phase + ".json")), Json)
                    ?? throw new InvalidDataException($"Missing evidence in {phase}.json."));
                Console.WriteLine("PASS dual physical display CCD and owned device lifecycle");
            }
        }
        catch (Exception error)
        {
            Console.Error.WriteLine(error.Message);
            Environment.ExitCode = 1;
        }
        return true;
    }

    private static Evidence Capture()
    {
        using var process = Process.GetCurrentProcess();
        uint console = WTSGetActiveConsoleSessionId();
        if (console == uint.MaxValue || console == 0 || console != (uint)process.SessionId || GetSystemMetrics(0x1000) != 0)
            throw new InvalidOperationException("Capture must run on the local interactive Windows console.");
        using var key = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Enum\" + Adapter);
        if (key?.GetValue("HardwareID") is not string[] ids ||
            !ids.Contains(@"ROOT\MttVDD", StringComparer.OrdinalIgnoreCase) ||
            (string?)key.GetValue("FriendlyName") != "PiuLink Virtual Display")
            throw new InvalidOperationException("The exact installer-owned MttVDD adapter is missing.");
        if (CM_Locate_DevNodeW(out uint node, Adapter, 0) != 0 ||
            CM_Get_DevNode_Status(out uint status, out uint problem, node, 0) != 0)
            throw new InvalidOperationException("Windows did not return the owned device state.");

        bool persisted = key.GetValue("ConfigFlags", 0) is int flags && (flags & 1) != 0;
        var topology = DisplayTopologyService.ReadAcceptanceTopology(Adapter);
        return new(Environment.MachineName, console, DateTimeOffset.UtcNow, (status & 8) != 0, persisted, problem,
            topology.Active, topology.Connected, topology.ManagedActive, topology.ManagedConnected,
            topology.PhysicalActive, topology.PhysicalLayout, topology.PhysicalScales, topology.ActiveSources,
            topology.PhysicalSources, topology.PhysicalScalesRead);
    }

    internal static void Check(Func<string, Evidence> read)
    {
        var baseline = read("baseline");
        if (baseline.ConsoleSession is 0 or uint.MaxValue || string.IsNullOrWhiteSpace(baseline.Computer) ||
            !IsRestored(baseline, baseline) || string.IsNullOrWhiteSpace(baseline.PhysicalLayout))
            throw new InvalidDataException("Baseline must contain two physical desktop screens and a persistently disabled virtual display.");
        var last = baseline;
        foreach (var name in Runs)
        {
            var active = read(name + "-active");
            var restored = read(name + "-restored");
            if (!Follows(last, active) || !Follows(active, restored))
                throw new InvalidDataException($"{name}: captures must be in order and from the same machine and console session.");
            if (!active.Started || active.PersistentlyDisabled || active.Problem != 0 || active.ManagedConnected != 1 || active.ManagedActive != 1)
                throw new InvalidDataException($"{name}: Windows did not confirm one connected and active owned virtual display.");
            if (name.StartsWith("extension", StringComparison.Ordinal))
            {
                if (active.Active != 3 || active.ActiveSources != 3 || active.Connected != 3 || active.PhysicalActive != 2 || !SamePhysical(baseline, active))
                    throw new InvalidDataException($"{name}: expected three connected screens with the original physical layout intact.");
            }
            else if (active.Active != 1 || active.ActiveSources != 1 || active.PhysicalActive != 0)
            {
                throw new InvalidDataException($"{name}: only the managed virtual display should be driving the desktop.");
            }
            if (!IsRestored(baseline, restored))
                throw new InvalidDataException($"{name}: expected the original two-screen desktop and complete virtual screen departure.");
            last = restored;
        }
    }

    private static bool Follows(Evidence before, Evidence after) =>
        after.CapturedAt > before.CapturedAt && before.ConsoleSession == after.ConsoleSession &&
        string.Equals(before.Computer, after.Computer, StringComparison.OrdinalIgnoreCase);

    private static bool IsRestored(Evidence baseline, Evidence restored) =>
        !restored.Started && restored.PersistentlyDisabled && restored.Problem == 22 && restored.Active == 2 && restored.Connected == 2 &&
        restored.ActiveSources == 2 && restored.PhysicalActive == 2 && restored.ManagedActive == 0 && restored.ManagedConnected == 0 &&
        SamePhysical(baseline, restored);

    private static bool SamePhysical(Evidence baseline, Evidence after) =>
        baseline.PhysicalSources == 2 && after.PhysicalSources == 2 &&
        baseline.PhysicalScalesRead == 2 && after.PhysicalScalesRead == 2 &&
        baseline.PhysicalLayout == after.PhysicalLayout && baseline.PhysicalScales == after.PhysicalScales;

    [DllImport("kernel32.dll", ExactSpelling = true)]
    private static extern uint WTSGetActiveConsoleSessionId();

    [DllImport("user32.dll", ExactSpelling = true)]
    private static extern int GetSystemMetrics(int index);

    [DllImport("cfgmgr32.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    private static extern uint CM_Locate_DevNodeW(out uint node, string id, uint flags);

    [DllImport("cfgmgr32.dll", ExactSpelling = true)]
    private static extern uint CM_Get_DevNode_Status(out uint status, out uint problem, uint node, uint flags);
}

internal static partial class DisplayTopologyService
{
    internal static (int Active, int Connected, int ManagedActive, int ManagedConnected, int PhysicalActive,
        string PhysicalLayout, string PhysicalScales, int ActiveSources, int PhysicalSources, int PhysicalScalesRead)
        ReadAcceptanceTopology(string instanceId)
    {
        var (active, modes) = ReadActive();
        var physical = active.Where(IsKnownPhysicalPath).ToArray();
        var known = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var path in ReadTopology(AllPaths).Paths.Where(path => path.Target.Available != 0))
        {
            string name = GetTargetName(path).DevicePath;
            if (!string.IsNullOrWhiteSpace(name)) known.Add(name);
        }
        var physicalSnapshot = CaptureSnapshot(physical, modes);
        string scales = string.Join('\n', physicalSnapshot.Scales.OrderBy(pair => pair.Key, StringComparer.OrdinalIgnoreCase)
            .Select(pair => $"{pair.Key}={pair.Value}"));
        int managedActive = active.Count(path => BelongsToAdapter(path, instanceId));
        int managedConnected = ManagedVirtualTargets(instanceId).Length;
        var final = ReadActive();
        if (LayoutSignature(active, modes) != LayoutSignature(final.Paths, final.Modes))
            throw new InvalidOperationException("The Windows topology changed during capture. Repeat after Windows has settled.");
        return (active.Length, known.Count, managedActive, managedConnected, physical.Length,
            physicalSnapshot.Layout, scales, active.DistinctBy(path => (path.Source.Adapter, path.Source.Id)).Count(),
            physical.DistinctBy(path => (path.Source.Adapter, path.Source.Id)).Count(), physicalSnapshot.Scales.Count);
    }
}
