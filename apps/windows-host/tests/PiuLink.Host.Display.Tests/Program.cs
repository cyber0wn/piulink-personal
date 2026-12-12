using System.Runtime.InteropServices;
using PiuLink.Host.Services;
using static PiuLink.Host.Services.DisplayTopologyService;

if (ManagedVirtualDisplayAcceptance.TryRun(args)) return;
if (args is ["--driver-ownership", ..])
{
    Require(VirtualDisplayControlService.OwnsSharedDriverSettings([VirtualDisplaySetup.InstanceId])
        && !VirtualDisplayControlService.OwnsSharedDriverSettings([VirtualDisplaySetup.InstanceId, @"ROOT\DISPLAY\0001"])
        && !VirtualDisplayControlService.OwnsSharedDriverSettings([@"ROOT\DISPLAY\0001"]),
        "Shared driver configuration may be changed only for the exclusively owned adapter.");
    var control = VirtualDisplayControlService.CreateDeviceControlRequest(@"ROOT\DISPLAY\1234", true, true);
    Require(control.FileName == System.IO.Path.Combine(Environment.SystemDirectory, "pnputil.exe") &&
            control.Arguments == "/restart-device \"ROOT\\DISPLAY\\1234\"", "Unexpected adapter scope");
    var temp = System.IO.Directory.CreateTempSubdirectory("piulink-driver-config-");
    try
    {
        var xml = System.IO.Path.Combine(temp.FullName, "vdd_settings.xml");
        var document = new System.Xml.Linq.XDocument(new System.Xml.Linq.XElement("root",
            new System.Xml.Linq.XElement("global", new System.Xml.Linq.XElement("g_refresh_rate", 60)),
            new System.Xml.Linq.XElement("resolutions", new System.Xml.Linq.XComment("user-defined"),
                Enumerable.Range(1, 41).Select(i => new System.Xml.Linq.XElement("resolution",
                    new System.Xml.Linq.XElement("width", 900 + i), new System.Xml.Linq.XElement("height", 600),
                    new System.Xml.Linq.XElement("refresh_rate", 50))))));
        System.IO.File.WriteAllText(xml, document.ToString());
        var original = System.IO.File.ReadAllBytes(xml);
        VirtualDisplayControlService.UpgradeVddSettingsFile(xml);
        Require(System.IO.File.ReadAllBytes(xml).SequenceEqual(original), "Oversized custom library was changed");
        System.IO.File.WriteAllText(xml, "<root><global/><resolutions/></root>");
        Require(VirtualDisplayControlService.UpgradeVddSettingsFile(xml), "Curated sizes were not added to empty settings");
        var updated = System.Xml.Linq.XDocument.Load(xml);
        Require(updated.Descendants("width").Any(w => w.Value == "1920"), "Expected curated 1920-wide mode");

        if (args is ["--driver-ownership", var inf, var devcon])
        {
            var installer = VirtualDisplayControlService.CreateVerifiedDriverInstaller(inf, devcon);
            Require(installer.WorkingDirectory == Environment.SystemDirectory && installer.Verb == "runas" &&
                    installer.FileName == System.IO.Path.Combine(Environment.SystemDirectory, @"WindowsPowerShell\v1.0\powershell.exe"),
                    "Unexpected elevated executable or working directory");
            var script = System.Text.Encoding.Unicode.GetString(Convert.FromBase64String(installer.Arguments.Split(' ')[^1]));
            Require(script.IndexOf("[IO.File]::Copy", StringComparison.Ordinal) < script.IndexOf("$hash.ComputeHash", StringComparison.Ordinal) &&
                    script.LastIndexOf("$hash.ComputeHash", StringComparison.Ordinal) < script.IndexOf("  & ([IO.Path]::Combine($stage, 'devcon.exe'))", StringComparison.Ordinal),
                    "Staged files must pass verification before execution");
            var placeholder = System.IO.Path.Combine(temp.FullName, "wrong-version.bin");
            System.IO.File.WriteAllText(placeholder, "unreviewed version");
            try
            {
                _ = VirtualDisplayControlService.CreateVerifiedDriverInstaller(inf, placeholder);
                throw new Exception("Unreviewed version was accepted.");
            }
            catch (System.IO.InvalidDataException) { }
        }
    }
    finally { temp.Delete(true); }
    Console.WriteLine("PASS selected adapter, unchanged user XML, curated defaults, and verified driver installer");
    return;
}
DisplayTopologyRebindTests.Run();
IdempotentDisplayRestoreTests.Run();
if (args.SequenceEqual(["--restore-idempotence"])) return;

static void Require(bool condition, string message)
{
    if (!condition) throw new Exception(message);
}
static void Reject(Action action)
{
    try { action(); }
    catch (InvalidOperationException) { return; }
    throw new Exception("Unsafe topology was accepted.");
}
static void RejectArgument(Action action)
{
    try { action(); }
    catch (ArgumentException) { return; }
    throw new Exception("Invalid topology dimensions were accepted.");
}

Require(Marshal.SizeOf<DisplayPath>() == 72, "DISPLAYCONFIG_PATH_INFO layout mismatch");
Require(WindowsCredentialStore.PersistenceScope == 2,
    "PiuLink credentials must use Windows local-machine persistence");
Require(typeof(WindowsCredentialStore).GetMethod(
        "Delete",
        System.Reflection.BindingFlags.Instance |
        System.Reflection.BindingFlags.Public |
        System.Reflection.BindingFlags.NonPublic) is null,
    "Application code must not expose a PiuLink credential deletion path");
Require(DpiProbe.AreDpiAwarenessContextsEqual(DpiProbe.GetThreadDpiAwarenessContext(), new IntPtr(-4)),
    "Display operations must run in the Host's PerMonitorV2 coordinate space");
Require(Marshal.SizeOf<Mode>() == 64, "DISPLAYCONFIG_MODE_INFO layout mismatch");
Require(DisplayTopologyService.IsVirtualIdentity(
        "S2719DGF", "GameViewer Virtual Display Adapter", @"Root\GameViewerIddDriver"),
    "A virtual adapter with a spoofed physical monitor EDID was misclassified");

// VirtualDisplayControlService multi-instance selection
var vddDisabled0 = new VirtualDisplayDeviceStatus(true, false, @"ROOT\DISPLAY\0000", "Virtual Display Driver", 22);
var vddDisabled2 = new VirtualDisplayDeviceStatus(true, false, @"ROOT\DISPLAY\0002", "Virtual Display Driver", 22);
var vddBroken = new VirtualDisplayDeviceStatus(true, false, @"ROOT\DISPLAY\0004", "Virtual Display Driver", 43);
var vddEnabled2 = new VirtualDisplayDeviceStatus(true, true, @"ROOT\DISPLAY\0002", "Virtual Display Driver", null);
var vddPiulink = new VirtualDisplayDeviceStatus(true, false, VirtualDisplaySetup.InstanceId, VirtualDisplaySetup.Name, 22);

Require(VirtualDisplayControlService.SelectCandidate([vddDisabled0, vddPiulink, vddEnabled2]).InstanceId == VirtualDisplaySetup.InstanceId,
    "Bundled ROOT\\DISPLAY\\PIULINK instance must take precedence");
Require(VirtualDisplayControlService.SelectCandidate([vddDisabled0, vddEnabled2]).InstanceId == @"ROOT\DISPLAY\0002",
    "Single enabled virtual display instance must be selected");
Require(VirtualDisplayControlService.SelectCandidate([vddDisabled0, vddDisabled2]) is { StateKnown: true, InstanceId: @"ROOT\DISPLAY\0000" or @"ROOT\DISPLAY\0002" },
    "Multiple disabled virtual display instances must still resolve to a controllable instance");
Require(VirtualDisplayControlService.SelectCandidate([vddBroken, vddDisabled2]).InstanceId == @"ROOT\DISPLAY\0002",
    "Disabled problem-free instance must be preferred over a broken instance");
Require(!VirtualDisplayControlService.SelectCandidate([vddEnabled2, new VirtualDisplayDeviceStatus(true, true, @"ROOT\DISPLAY\0005", "Virtual Display Driver", null)]).StateKnown,
    "Multiple simultaneously enabled virtual display instances must require disambiguation");
var targetRestart = VirtualDisplayControlService.CreateDeviceControlRequest(@"ROOT\DISPLAY\0000", true, true);
Require(targetRestart.FileName == System.IO.Path.Combine(Environment.SystemDirectory, "pnputil.exe") &&
        targetRestart.Arguments == "/restart-device \"ROOT\\DISPLAY\\0000\"",
    "Restarting the selected adapter must touch exactly one device");
Require(DisplayTopologyService.IsVirtualIdentity(
        "VDD by MTT", "Virtual Display Driver", @"Root\MttVDD"),
    "The supported MTT virtual display was misclassified");
Require(!DisplayTopologyService.IsVirtualIdentity(
        "S2719DGF", "NVIDIA GeForce RTX 5090 D", @"PCI\VEN_10DE&DEV_2B87"),
    "A physical GPU output was misclassified as virtual");
Require(DisplayTopologyService.MatchesRequestedDisplay(
        @"\\.\DISPLAY5", "VDD by MTT", "", "VDD by MTT"),
    "An attached selected VDD was not resolved from its stable friendly name");
Require(!DisplayTopologyService.MatchesRequestedDisplay(
        @"\\.\DISPLAY6", "S2719DGF", "", "VDD by MTT"),
    "Another vendor's sole active virtual display was accepted as the selected VDD");
var capture = new SessionOutput("capture", "A", true, false, true);
var originalMode = new DisplayMode(1920, 1080, 60);
var requestedMode = new DisplayMode(2560, 1440, 60);
var modeWrites = new List<DisplayMode>();
bool ChangeMode(DisplayMode mode, bool test) {
    if (!test) modeWrites.Add(mode);
    return true;
}
ApplyLiveMode(originalMode, requestedMode, ChangeMode, m => m == requestedMode);
Require(modeWrites.SequenceEqual([requestedMode]), "Confirmed resize made extra changes");
modeWrites.Clear();
Reject(() => ApplyLiveMode(originalMode, requestedMode, ChangeMode,
    m => modeWrites.LastOrDefault() == originalMode && m == originalMode));
Require(modeWrites.SequenceEqual([requestedMode, originalMode]), "Unconfirmed resize did not restore the previous mode");
modeWrites.Clear();
Reject(() => ApplyLiveMode(originalMode, requestedMode, (_, test) =>
    test ? false : throw new Exception("Applied a mode rejected by CDS_TEST"), _ => false));
try {
    ApplyLiveMode(originalMode, requestedMode, ChangeMode, _ => false);
    throw new Exception("Unconfirmed rollback reported success");
} catch (InvalidOperationException ex) when (ex.Message == "output_restore_pending") { }
Console.WriteLine("PASS virtual mode validation, acknowledgement and rollback");
var secondary = new SessionOutput("second", "B", false, true, false);
Require(!CanSetOutput([capture], "capture", false), "Cannot disable the captured or last output");
Require(CanSetOutput([capture, secondary], "second", true), "An inactive secondary can be enabled");
Require(CanSetOutput([capture, secondary with { Active = true }], "second", false), "A secondary can be disabled");
Require(!CanSetOutput([secondary], "second", true) && !CanSetOutput([capture], "absent", true),
    "An unknown capture or stale target must block the live edit");
var attached = new PiuLink.Host.Core.Sunshine.SunshineDisplay("a", "A", "A", true, false, 1920, 1080, 60);
var detached = attached with { DeviceId = "b", DisplayName = "B", Width = null, Height = null };
var fast = new PiuLink.Host.Core.Sunshine.SunshineDisplayPreparation(new([attached, detached], "b", true, true), 0, 0, "{}");
Require(fast.CanUseSolePhysicalOutput(attached, 1) && !fast.CanUseSolePhysicalOutput(detached, 1) &&
    !fast.CanUseSolePhysicalOutput(attached, 2) &&
    !(fast with { ActiveStreams = 1 }).CanUseSolePhysicalOutput(attached, 1), "Sole-output route selection mismatch");
var virtualOutput = attached with { IsVirtual = true };
Require(!(fast with { State = fast.State with { Displays = [virtualOutput] } }).CanUseSolePhysicalOutput(virtualOutput, 1),
    "Virtual mode negotiation must always run");
Require(!(fast with { State = fast.State with { Displays = [attached, attached with { DeviceId = "c" }] } }).CanUseSolePhysicalOutput(attached, 1),
    "Windows and the engine must both see exactly one live output");
var leasedDisplay = attached with { DeviceId = Guid.NewGuid().ToString("B"), IsPrimary = false, Bounds = new(-1920, 200, 1920, 1080) };
var extended = fast with { SupportsSessionOutput = true, State = fast.State with { Displays = [attached, leasedDisplay] } };
Require(extended.CanCaptureExtendedOutput(leasedDisplay, false, 2) &&
    !extended.CanCaptureExtendedOutput(leasedDisplay, false, 1) &&
    !extended.CanCaptureExtendedOutput(leasedDisplay, true, 2) && !extended.CanCaptureExtendedOutput(detached, false, 2) &&
    !(extended with { SupportsSessionOutput = false }).CanCaptureExtendedOutput(leasedDisplay, false, 2) &&
    !(extended with { ActiveStreams = 1 }).CanCaptureExtendedOutput(leasedDisplay, false, 2),
    "Per-session extended capture requires engine support, an idle stream and a connected physical target");
var decodedScale = DisplayTopologyService.DecodeDisplayScale(-2, -1, 5);
Require(decodedScale.RecommendedPercent == 150 && decodedScale.CurrentPercent == 125 &&
    decodedScale.SupportedPercents.SequenceEqual([100, 125, 150, 175, 200, 225, 250, 300]),
    "Relative Windows DPI scale was not decoded into Settings percentages");
var paths = new[]
{
    new DisplayPath { Source = new Source { Id = 1, ModeIndex = 0 }, Flags = 1 },
    new DisplayPath { Source = new Source { Id = 2, ModeIndex = 1 }, Flags = 1 },
    new DisplayPath { Source = new Source { Id = 3, ModeIndex = 2 }, Flags = 1 }
};
var modes = new[]
{
    new Mode { Type = 1, X = 0, Y = 0 },
    new Mode { Type = 1, X = 2560, Y = 0 },
    new Mode { Type = 1, X = 4480, Y = -200 },
    new Mode { Type = 2, Data0 = 148500000, Data3 = 0x12345678 }
};
var (idlePaths, idleModes) = PrepareIdleTopology(paths, modes, [true, false, false], [true, false, false]);
Require(idlePaths.Length == 2 && idlePaths[0].Source.Id == 2, "Wrong display disconnected");
Require(idleModes[1].X == 0 && idleModes[2].X == 1920 && idleModes[2].Y == -200,
    "Physical monitor arrangement was not preserved");
Require(modes[1].X == 2560, "Original topology was mutated");
Require(idleModes[3].Data0 == modes[3].Data0 && idleModes[3].Data3 == modes[3].Data3,
    "Target signal timings were corrupted");
const string bundledInstance = @"ROOT\DISPLAY\PIULINK";
const string ownedAdapter = @"\\?\root#display#piulink#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}";
const string manualAdapter = @"\\?\ROOT#DISPLAY#0001#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}";
var bundledOnly = SelectBundledVirtualPaths([true, false, true], [ownedAdapter, "", manualAdapter], bundledInstance);
Require(bundledOnly.SequenceEqual([true, false, false]), "Installer idle detach selected a manually installed display");
var ownedIdle = PrepareIdleTopology(paths, modes, [true, false, true], bundledOnly);
Require(ownedIdle.Paths.Select(path => path.Source.Id).SequenceEqual([2u, 3u]),
    "Installer idle detach must retain the physical and manually installed displays");
Require(SelectBundledVirtualPaths([true, true], [ownedAdapter, manualAdapter], bundledInstance).All(remove => !remove),
    "Installer idle detach must retain a usable headless desktop");
Require(SelectBundledVirtualPaths([true, false], [ownedAdapter.Replace("piulink", "piulink-copy"), ""], bundledInstance)
    .All(remove => !remove), "A lookalike adapter must not be treated as installer owned");
Require(SelectBundledVirtualPaths([true, false], [@"\\?\ROOT#DISPLAY#PIULINK#invalid", ""], bundledInstance).All(remove => !remove),
    "An unverified adapter interface must not be removed");
Console.WriteLine("PASS installer-owned idle detach selection protects manual and headless displays");
Reject(() => PrepareIdleTopology(paths, modes, [true, false, false], [false, true, false]));
Reject(() => PrepareIdleTopology([paths[0]], modes, [true], [true]));
Reject(() => PrepareIdleTopology(paths, modes, [true, true, true], [true, false, false]));
var absent = PrepareIdleTopology(paths, modes, [true, false, false], [false, false, false]);
Require(absent.Paths.Length == 3, "An inactive target must be a no-op");
var (exclusivePaths, exclusiveModes) = PrepareExclusiveVirtualTopology(paths, modes,
    [true, false, false], [true, false, false]);
Require(exclusivePaths.Length == 1 && exclusivePaths[0].Source.Id == 1,
    "Exclusive virtual mode must retain only the selected VDD");
Require(exclusiveModes[0].X == 0 && exclusiveModes[0].Y == 0,
    "Exclusive virtual desktop must begin at the Windows origin");
Require(exclusiveModes[3].Data0 == modes[3].Data0 && exclusiveModes[3].Data3 == modes[3].Data3,
    "Exclusive virtual mode corrupted target signal timings");
Require(IsExclusiveVirtualTopology(exclusivePaths, [true], [true]),
    "The selected VDD-only topology was not recognized as exclusive");
Require(!IsExclusiveVirtualTopology(paths, [true, false, false], [true, false, false]),
    "An extended physical plus virtual topology was incorrectly accepted as exclusive");
Require(!IsExclusiveVirtualTopology([paths[1]], [false], [true]),
    "A selected physical display was incorrectly accepted as a virtual-only desktop");
var inactiveVirtual = paths[0];
inactiveVirtual.Flags = 0;
inactiveVirtual.Source.ModeIndex = 42;
inactiveVirtual.Target.ModeIndex = 43;
var activatedVirtual = PrepareInactiveExclusiveVirtualTopology(
    [inactiveVirtual, paths[1]], [true, false], [true, false], [true, true]);
Require(activatedVirtual.Length == 1 && (activatedVirtual[0].Flags & 1) != 0 &&
    activatedVirtual[0].Source.ModeIndex == uint.MaxValue &&
    activatedVirtual[0].Target.ModeIndex == uint.MaxValue,
    "Detached VDD activation did not request a fresh Windows mode");
Reject(() => PrepareInactiveExclusiveVirtualTopology(
    [inactiveVirtual, paths[1]], [true, false], [false, true], [true, true]));
Reject(() => PrepareInactiveExclusiveVirtualTopology(
    [inactiveVirtual, paths[1]], [true, false], [true, false], [false, true]));
Reject(() => PrepareExclusiveVirtualTopology(paths, modes, [true, false, false], [false, true, false]));
Reject(() => PrepareExclusiveVirtualTopology(paths, modes, [true, false, false], [false, false, false]));
RejectArgument(() => IsExclusiveVirtualTopology(paths, [true], [true, false, false]));
var invalidPaths = (DisplayPath[])paths.Clone();
invalidPaths[1].Source.ModeIndex = uint.MaxValue;
invalidPaths[2].Source.ModeIndex = uint.MaxValue;
Reject(() => PrepareIdleTopology(invalidPaths, modes, [true, false, false], [true, false, false]));
Console.WriteLine("PASS topology guards, primary origin, multi-monitor layout, immutable modes, native ABI");

var bounds = new System.Drawing.Rectangle(-1920, 0, 1920, 1080);
var workArea = new System.Drawing.Rectangle(-1872, 40, 1872, 1040);
WindowMonitorIdentityTests.Run();
var normal = new WindowPlacementService.NativeRect(-1800, 100, -1000, 700);
var screenRect = WindowPlacementService.OffsetPlacement(normal, bounds, workArea, true, false);
Require(screenRect.Left == -1752 && screenRect.Top == 140, "Taskbar offsets were not applied");
var roundTrip = WindowPlacementService.OffsetPlacement(screenRect, bounds, workArea, true, true);
Require(roundTrip.Equals(normal), "Window placement did not round-trip");
Require(WindowPlacementService.OffsetPlacement(normal, bounds, workArea, false, false).Equals(normal),
    "Tool window screen coordinates must not be offset");
var smallArea = new System.Drawing.Rectangle(0, 0, 640, 480);
var clamped = WindowPlacementService.TranslateAndClamp(screenRect, workArea, smallArea);
Require(clamped.Left == 0 && clamped.Top == 0 && clamped.Right == 640 && clamped.Bottom == 480,
    "Oversized window was not clamped to the target work area");
WindowPlacementService.ResetSessionDesktop();
WindowPlacementService.ObserveSessionDesktop(false);
Require(WindowPlacementService.SessionRestorePending, "Display transition did not freeze capture");
WindowPlacementService.ObserveSessionDesktop(true);
Require(WindowPlacementService.SessionRestorePending, "Recovery must wait for the settling observation");
WindowPlacementService.ResetSessionDesktop();
Require(!WindowPlacementService.SessionRestorePending, "Disabling recovery retained stale state");
Console.WriteLine("PASS taskbar coordinates, negative monitor origin, tool windows, clamping, recovery settling");

var originalWindow = new WindowPlacementService.NativeRect(100, 100, 1300, 1000);
var largeArea = new System.Drawing.Rectangle(0, 0, 2560, 1440);
var streamArea = new System.Drawing.Rectangle(0, 0, 1920, 1040);
var scaled = WindowPlacementService.ScaleAndClamp(originalWindow, largeArea, streamArea, 144, 96);
Require(scaled.Right - scaled.Left == 800 && scaled.Bottom - scaled.Top == 600,
    "Virtual desktop must retain the original logical window size at its DPI");
var fitted = WindowPlacementService.ScaleAndClamp(originalWindow, largeArea, smallArea, 96, 144);
Require(fitted.Right == 640 && fitted.Bottom == 480 && fitted.Left == 0 && fitted.Top == 0,
    "DPI adaptation must fit the virtual work area");
var unchanged = WindowPlacementService.ScaleAndClamp(originalWindow, largeArea, streamArea, 96, 96);
Require(unchanged.Equals(originalWindow), "Same-DPI connection must not shrink a fitting window");
var beforeMove = WindowPlacementService.ScaleAndClamp(originalWindow, largeArea, streamArea, 144, 144);
Require(!WindowPlacementService.PlacementMatches(beforeMove, scaled, 3)
    && WindowPlacementService.PlacementMatches(scaled, scaled, 3),
    "An acknowledged first move at the original DPI must still require destination DPI correction.");
Require(WindowPlacementService.PlacementMatches(originalWindow,
    new WindowPlacementService.NativeRect(102, 98, 1301, 1002), 3),
    "Restore verification must tolerate harmless window-manager rounding");
Require(!WindowPlacementService.PlacementMatches(originalWindow,
    new WindowPlacementService.NativeRect(100, 100, 1200, 900), 3),
    "Restore verification must detect an overwritten window size");
Console.WriteLine("PASS logical window size, same-DPI stability and virtual work-area fitting");

// Read-only native smoke check: never apply a topology in automated tests.
var tracker = new DesktopRecoveryTracker();
tracker.CaptureBaseline("two-monitors");
tracker.BeginTransition();
tracker.Observe(true, "two-monitors", 0);
Require(tracker.Observe(true, "two-monitors", 3000) == DesktopRecoveryAction.Restore,
    "An explicit client transition must preserve an immediate baseline");
tracker.Reset();
Require(tracker.Observe(true, "two-monitors", 0) == DesktopRecoveryAction.Wait, "Initial capture must settle");
Require(tracker.Observe(true, "two-monitors", 2999) == DesktopRecoveryAction.Wait, "Rapid ticks cannot settle early");
Require(tracker.Observe(true, "two-monitors", 3000) == DesktopRecoveryAction.Capture, "Stable idle layout must capture");
Require(tracker.Observe(false, "virtual", 4000) == DesktopRecoveryAction.Wait, "Streaming must freeze snapshot");
Require(tracker.Observe(true, "one-monitor", 5000) == DesktopRecoveryAction.Wait, "First physical monitor is insufficient");
Require(tracker.Observe(true, "one-monitor", 9000) == DesktopRecoveryAction.Wait, "Delayed monitor must retain original snapshot");
Require(tracker.Observe(true, "two-monitors", 10000) == DesktopRecoveryAction.Wait, "Restored layout must settle again");
Require(tracker.Observe(true, "two-monitors", 13000) == DesktopRecoveryAction.Restore, "Both monitors must restore the baseline");
Require(!tracker.Pending && !tracker.Waiting, "Successful restore must release recovery");
Require(tracker.Observe(true, "two-monitors", 13001) == DesktopRecoveryAction.Wait,
    "Async window restoration must settle before the next snapshot");
Require(tracker.Observe(true, "two-monitors", 16001) == DesktopRecoveryAction.Capture,
    "Restored window sizes must become the next idle baseline after settling");
tracker.Reset();
tracker.Observe(true, "original", 0);
tracker.Observe(true, "original", 3000);
tracker.BeginTransition();
tracker.Observe(true, "unplugged", 5000);
Require(tracker.Observe(true, "unplugged", 19999) == DesktopRecoveryAction.Wait, "Unplug grace period ended early");
Require(tracker.Observe(true, "unplugged", 20000) == DesktopRecoveryAction.Discard, "Never restore coordinates for a removed display");
tracker.Reset();
tracker.Observe(true, "original", 0);
tracker.Observe(true, "original", 3000);
tracker.BeginTransition();
tracker.Observe(true, "original", 5000);
tracker.Observe(false, "virtual", 7900);
tracker.Observe(true, "original", 8000);
Require(tracker.Observe(true, "original", 8100) == DesktopRecoveryAction.Wait, "Reconnect must restart settling");
Require(tracker.Observe(true, "original", 11000) == DesktopRecoveryAction.Restore, "Reconnect lost baseline");
tracker.Reset();
tracker.BeginTransition();
tracker.Observe(true, "original", 0);
Require(tracker.Observe(true, "original", 3000) == DesktopRecoveryAction.Discard, "Startup during streaming cannot invent a snapshot");
Console.WriteLine("PASS delayed monitors, stable capture, unplug grace, fast reconnect, no-baseline recovery");

tracker.Reset();
Require(tracker.CaptureBaseline("physical-original"), "Initial client preparation must capture");
tracker.BeginTransition();
Require(!tracker.CaptureBaseline("temporary-small-desktop"),
    "Rapid reconnect must not overwrite the original window baseline");
tracker.BeginTransition();
tracker.Observe(true, "physical-original", 0);
Require(tracker.Observe(true, "physical-original", 3000) == DesktopRecoveryAction.Restore,
    "Changing client mode must retain recovery for the original desktop");
Require(tracker.CaptureBaseline("new-idle-layout"), "Completed recovery must allow a new baseline");
Require(tracker.Observe(true, "new-idle-layout", 20_000) == DesktopRecoveryAction.Wait,
    "A manually captured baseline must start a fresh idle observation");
Require(tracker.Observe(true, "new-idle-layout", 22_999) == DesktopRecoveryAction.Wait,
    "The idle layout must settle for the full interval");
Require(tracker.Observe(true, "new-idle-layout", 23_000) == DesktopRecoveryAction.Capture,
    "A settled idle layout must be eligible for capture");
Console.WriteLine("PASS client preparation preserves the baseline across reconnect and mode changes");

var actual = ReadActive();
Require(actual.Paths.Length > 0, "Windows did not return an active desktop");
foreach (var path in actual.Paths)
    Require(path.Source.ModeIndex < actual.Modes.Length && actual.Modes[path.Source.ModeIndex].Type == 1,
        "Native source mode did not round-trip");
Console.WriteLine($"PASS native QueryDisplayConfig: {actual.Paths.Length} active paths; physical-only={IsPhysicalDesktopOnly()}");
Require(!string.IsNullOrEmpty(ReadDesktopState().Layout), "Native topology fingerprint is empty");
var initialDesktop = CaptureDesktop();
var activeVirtuals = GetActiveVirtualTargets();
foreach (var targetPath in activeVirtuals)
{
    var idle = SuperScreenIdleDesktop(initialDesktop, targetPath);
    if (activeVirtuals.Length == initialDesktop.Paths.Length) {
        Require(ReferenceEquals(initialDesktop, idle), "Headless recovery must keep a usable display");
    } else {
        var expected = initialDesktop.TargetNames.Where(name =>
            !string.Equals(name, targetPath, StringComparison.OrdinalIgnoreCase));
        Require(idle.PersistIdleLayout && idle.TargetNames.SequenceEqual(expected),
            "Recovery must exclude exactly the selected Super Screen");
        Require(!idle.Scales.ContainsKey(targetPath) && !idle.Layout.Contains(targetPath, StringComparison.OrdinalIgnoreCase),
            "A detached Super Screen is still part of the idle layout");
    }
    Require(CaptureDesktop().Layout == initialDesktop.Layout, "Planning recovery changed the live desktop");
    Console.WriteLine("PASS Super Screen idle snapshot against the active Windows topology (read-only)");
}
foreach (var screen in System.Windows.Forms.Screen.AllScreens)
{
    var scale = DisplayTopologyService.TryGetDisplayScale(screen.DeviceName);
    Require(scale is not null && scale.SupportedPercents.Contains(scale.CurrentPercent),
        $"Windows display scale was not readable for {screen.DeviceName}");
}
Console.WriteLine("PASS native per-monitor Windows scale inventory (read-only)");
var primarySource = System.Windows.Forms.Screen.PrimaryScreen?.DeviceName;
var primaryKey = CaptureOutputKey(primarySource, null);
if (primaryKey != null) {
    var sessionOutputs = SessionOutputs(primaryKey);
    foreach (var output in sessionOutputs.Where(o => !o.Virtual || !o.Active)) {
        Require(GetVirtualDesktopMode(output.Key) == null, "Non-virtual or inactive output offered a live resize");
        Reject(() => ResizeVirtualDesktop(output.Key, output.Key, 1280, 720));
    }
    Reject(() => ResizeCaptureDesktop(primaryKey, "stale-key", 1280, 720, virtualOnly: false));
    var captureMode = GetCaptureDesktopMode(primaryKey);
    if (captureMode != null) {
        Require(captureMode.Key == primaryKey && captureMode.Modes.Contains(captureMode.Current),
            "Captured desktop must report its real Windows mode");
        Console.WriteLine($"PASS physical capture {captureMode.Current} offers {string.Join(", ", captureMode.Modes.Select(m => $"{m.Width}x{m.Height}"))}");
    }
    Reject(() => ResizeVirtualDesktop(primaryKey, "stale-key", 1280, 720));
    Require(sessionOutputs.Count(o => o.Capture && o.Active) == 1, "Native capture must resolve uniquely.");
    foreach (var secondaryOutput in sessionOutputs.Where(o => !o.Capture && o.Active)) {
        try {
            SetSessionOutput(primaryKey, secondaryOutput.Key, false, validateOnly: true);
            Console.WriteLine($"PASS Windows validated disabling secondary output {secondaryOutput.Name} without applying it");
        } catch (System.ComponentModel.Win32Exception error) when (error.NativeErrorCode == 5) {
            Console.WriteLine($"SKIP SetDisplayConfig SDC_VALIDATE in non-interactive session ({error.Message})");
        }
    }
    Require(SessionOutputs(primaryKey).SequenceEqual(sessionOutputs), "Validation changed the desktop");
}

var physicalRecovery = new PhysicalDisplayRecoveryPolicy();
physicalRecovery.CaptureBaseline("left+main+right");
physicalRecovery.BeginPreparation(45000);
Require(physicalRecovery.Observe(false, false, "virtual", 45000) == PhysicalDisplayAction.Wait,
    "A prepared virtual desktop must enter disconnect recovery");
Require(physicalRecovery.Observe(false, false, "virtual", 50000) == PhysicalDisplayAction.Restore,
    "A prepared VDD with no client must restore the captured physical desktop");
physicalRecovery = new PhysicalDisplayRecoveryPolicy();
physicalRecovery.BeginPreparation(0);
Require(physicalRecovery.Observe(false, true, "left+main+right", 0) == PhysicalDisplayAction.Wait, "Capture must settle");
Require(physicalRecovery.Observe(false, true, "left+main+right", 3000) == PhysicalDisplayAction.Capture, "Missing multi-screen baseline");
Require(physicalRecovery.Observe(true, true, "main", 4000) == PhysicalDisplayAction.Wait, "Do not restore during exclusive physical stream");
Require(physicalRecovery.Observe(false, true, "main", 5000) == PhysicalDisplayAction.Wait, "Missing disconnect grace");
Require(physicalRecovery.Observe(false, true, "main", 10000) == PhysicalDisplayAction.Restore, "Single physical monitor must restore the entire layout");
Require(physicalRecovery.Observe(true, false, "virtual", 11000) == PhysicalDisplayAction.Wait, "Reconnection must cancel recovery");
Require(physicalRecovery.Observe(false, false, "virtual", 12000) == PhysicalDisplayAction.Wait, "Virtual stream needs fresh grace");
Require(physicalRecovery.Observe(false, false, "virtual", 17000) == PhysicalDisplayAction.Restore, "Virtual-only desktop must recover");
Require(physicalRecovery.Observe(false, true, "left+main+right", 18000) == PhysicalDisplayAction.Wait, "Already restored layout must not be applied again");
Console.WriteLine("PASS complete physical topology baseline, partial restore, virtual-only restore and rapid reconnect guards");

Require(!PhysicalDisplayRecoveryPolicy.ShouldRestore(false, true, false, false, true), "Unowned virtual desktop must never be restored");
Require(!PhysicalDisplayRecoveryPolicy.ShouldRestore(false, true, true, true, false), "Preparing lease must retain its full grace period");
Require(!PhysicalDisplayRecoveryPolicy.ShouldRestore(null, true, true, false, true), "API failure with a live engine is Unknown, not zero streams");
Require(PhysicalDisplayRecoveryPolicy.ShouldRestore(null, false, true, false, true), "A dead engine must allow independent desktop recovery");
Require(!PhysicalDisplayRecoveryPolicy.ShouldRestore(false, true, true, false, true, true, TimeSpan.FromSeconds(2)),
    "A brief zero-stream sample during encoder reconfiguration must not restore the desktop");
Require(PhysicalDisplayRecoveryPolicy.ShouldRestore(false, true, true, false, true, true, TimeSpan.FromSeconds(5)),
    "A continuously disconnected stream must restore after the grace period");
Require(!PhysicalDisplayRecoveryPolicy.ShouldRestore(null, true, true, false, true, true, TimeSpan.FromSeconds(10)),
    "An unknown API state must not authorize display restoration");
Require(PhysicalDisplayRecoveryPolicy.CanRestoreReleasedSession("Aborted", false, false),
    "An explicitly released idle session can restore its desktop immediately");
Require(!PhysicalDisplayRecoveryPolicy.CanRestoreReleasedSession("Aborted", false, true) &&
        !PhysicalDisplayRecoveryPolicy.CanRestoreReleasedSession("Aborted", true, false) &&
        !PhysicalDisplayRecoveryPolicy.CanRestoreReleasedSession("Aborted", null, false),
    "A retained application, an active stream or unknown engine state must keep the normal recovery path");
Require(new[] { "Streaming", "Ready", "Preparing", "AwaitingApplication", "Fault" }
        .All(phase => !PhysicalDisplayRecoveryPolicy.CanRestoreReleasedSession(phase, false, false)),
    "Quiet samples without an explicit release must keep the reconnect grace period");
Require(PhysicalDisplayRecoveryPolicy.GuardianPollMilliseconds(true, "Aborted", TimeSpan.Zero) == 150 &&
        PhysicalDisplayRecoveryPolicy.GuardianPollMilliseconds(true, "Aborted", TimeSpan.FromSeconds(2)) == 2000 &&
        PhysicalDisplayRecoveryPolicy.GuardianPollMilliseconds(true, "Aborted", TimeSpan.FromMilliseconds(-1)) == 2000 &&
        PhysicalDisplayRecoveryPolicy.GuardianPollMilliseconds(null, "Aborted", TimeSpan.Zero) == 2000 &&
        PhysicalDisplayRecoveryPolicy.GuardianPollMilliseconds(false, "Aborted", TimeSpan.Zero) == 2000 &&
        PhysicalDisplayRecoveryPolicy.GuardianPollMilliseconds(true, "Streaming", TimeSpan.Zero) == 2000,
    "Only a newly released, still active stream needs fast teardown checks");
internal static class DpiProbe
{
    [DllImport("user32.dll")]
    internal static extern IntPtr GetThreadDpiAwarenessContext();
    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static extern bool AreDpiAwarenessContextsEqual(IntPtr first, IntPtr second);
}

