using System.Security.Cryptography;
using System.Text;

namespace PiuLink.Host.Services;

internal static partial class DisplayTopologyService
{
    internal sealed record SessionOutput(string Key, string Name, bool Active, bool Virtual, bool Capture);
    internal sealed record VirtualDesktopMode(string Key, DisplayMode Current, IReadOnlyList<DisplayMode> Modes);
    internal sealed record ManagedVirtualTarget(string Key, string? Source);

    internal static ManagedVirtualTarget[] ManagedVirtualTargets(string instanceId)
    {
        var (paths, _) = ReadTopology(AllPaths);
        return paths.Where(path => path.Target.Available != 0 && BelongsToAdapter(path, instanceId))
            .Where(path => !string.IsNullOrEmpty(GetTargetName(path).DevicePath))
            .GroupBy(path => GetTargetName(path).DevicePath, StringComparer.OrdinalIgnoreCase)
            .Select(group => {
                var active = group.Where(path => (path.Flags & PathActive) != 0).ToArray();
                return new ManagedVirtualTarget(OutputKey(group.Key), active.Length == 1 ? GetSourceName(active[0]) : null);
            }).ToArray();
    }

    private static bool BelongsToAdapter(DisplayPath path, string instanceId) =>
        IsAdapterInstance(GetAdapterDevicePath(path.Target.Adapter), instanceId);

    internal static void ActivateManagedVirtualDesktopOnly(string instanceId, string key)
    {
        bool Selected(DisplayPath path) => BelongsToAdapter(path, instanceId) &&
            OutputKey(GetTargetName(path).DevicePath) == key;
        var active = ReadActive().Paths;
        if (active.Length == 1 && Selected(active[0])) return;
        ActivateExclusiveTarget(ReadTopology(AllPaths).Paths, Selected);
        active = ReadActive().Paths;
        if (active.Length != 1 || !Selected(active[0]))
            throw new InvalidOperationException("Windows did not confirm a private desktop on the managed adapter.");
    }

    internal static bool HasKnownPhysicalDisplay() => ReadActive().Paths.Any(IsKnownPhysicalPath);

    internal static bool HasAvailablePhysicalDisplay() =>
        ReadTopology(AllPaths).Paths.Any(path => path.Target.Available != 0 && IsKnownPhysicalPath(path));

    internal static bool SnapshotHasPhysicalTarget(Snapshot snapshot)
    {
        if (snapshot.TargetNames.Length == 0) return false;
        var availablePhysical = ReadTopology(AllPaths).Paths
            .Where(path => path.Target.Available != 0 && IsKnownPhysicalPath(path))
            .Select(path => GetTargetName(path).DevicePath)
            .Where(name => !string.IsNullOrWhiteSpace(name))
            .ToHashSet(StringComparer.OrdinalIgnoreCase);
        return snapshot.TargetNames.Any(availablePhysical.Contains);
    }

    internal static bool RestoreAvailablePhysicalDisplays()
    {
        var (allPaths, _) = ReadTopology(AllPaths);
        var physicalGroups = allPaths
            .Where(path => path.Target.Available != 0 && IsKnownPhysicalPath(path))
            .GroupBy(path => GetTargetName(path).DevicePath, StringComparer.OrdinalIgnoreCase)
            .Where(group => !string.IsNullOrWhiteSpace(group.Key))
            .ToArray();
        if (physicalGroups.Length == 0) return false;

        var chosen = new List<DisplayPath>(physicalGroups.Length);
        var usedSources = new HashSet<(Luid Adapter, uint Id)>();
        foreach (var group in physicalGroups)
        {
            var candidates = group
                .OrderByDescending(path => (path.Flags & PathActive) != 0)
                .ThenBy(path => path.Source.Id)
                .ToArray();
            var picked = candidates.FirstOrDefault(path => !usedSources.Contains((path.Source.Adapter, path.Source.Id)));
            if (picked.Target.Available == 0) continue;
            usedSources.Add((picked.Source.Adapter, picked.Source.Id));
            picked.Flags |= PathActive;
            picked.Source.ModeIndex = InvalidModeIndex;
            picked.Target.ModeIndex = InvalidModeIndex;
            chosen.Add(picked);
        }

        if (chosen.Count > 0)
        {
            var route = chosen.ToArray();
            if (SetDisplayConfig((uint)route.Length, route, 0, null!, Supplied | Validate | AllowChanges) == 0 &&
                SetDisplayConfig((uint)route.Length, route, 0, null!,
                    Supplied | Apply | NoOptimization | AllowChanges | ForceModeEnumeration) == 0)
            {
                var actual = ReadActive();
                if (actual.Paths.Length > 0 && actual.Paths.Any(IsKnownPhysicalPath) && actual.Paths.All(path => !IsVirtual(path)))
                {
                    SetDisplayConfig((uint)actual.Paths.Length, actual.Paths, (uint)actual.Modes.Length,
                        actual.Modes, Supplied | Apply | SaveToDatabase);
                    return true;
                }
            }
        }

        // Fallback: light up at least one physical display so the local user is never left on a black screen.
        foreach (var group in physicalGroups)
        {
            var candidate = group.OrderByDescending(path => (path.Flags & PathActive) != 0).First();
            candidate.Flags |= PathActive;
            candidate.Source.ModeIndex = InvalidModeIndex;
            candidate.Target.ModeIndex = InvalidModeIndex;
            DisplayPath[] single = [candidate];
            if (SetDisplayConfig(1, single, 0, null!, Supplied | Validate | AllowChanges) == 0 &&
                SetDisplayConfig(1, single, 0, null!,
                    Supplied | Apply | NoOptimization | AllowChanges | ForceModeEnumeration) == 0)
            {
                var actual = ReadActive();
                if (actual.Paths.Length > 0 && actual.Paths.Any(IsKnownPhysicalPath) && actual.Paths.All(path => !IsVirtual(path)))
                    return true;
            }
        }

        return false;
    }

    internal static bool CanDisableManagedVirtualDisplay(string instanceId)
    {
        var paths = ReadActive().Paths;
        return paths.Any(IsKnownPhysicalPath) && !paths.Any(path => BelongsToAdapter(path, instanceId));
    }

    private static bool IsKnownPhysicalPath(DisplayPath path)
    {
        // Digital, analogue, and internal connectors have a positive physical
        // identity. An indirect or unknown connector is insufficient for device teardown.
        return path.Target.Technology is 0 or 1 or 2 or 3 or 4 or 5 or 6 or 8 or 9 or 10 or 11 or 12 or 13 or 14 or 18 or 0x80000000 &&
            !string.IsNullOrWhiteSpace(GetTargetName(path).DevicePath) && !IsVirtual(path);
    }

    internal static bool ManagedExtensionPreservesDesktop(Snapshot before, string key)
    {
        var after = CaptureDesktop();
        var extension = Array.FindIndex(after.TargetNames, name => OutputKey(name) == key);
        if (extension < 0 || after.Paths.Length != before.Paths.Length + 1) return false;
        var path = after.Paths[extension];
        if (after.Paths.Count(other => other.Source.Adapter.Equals(path.Source.Adapter) && other.Source.Id == path.Source.Id) != 1)
            return false;
        var existing = after.Paths.Where((_, index) => index != extension).ToArray();
        return LayoutMatches(existing, after.Modes, before) &&
            before.Scales.All(pair => after.Scales.TryGetValue(pair.Key, out var scale) && scale == pair.Value);
    }

    // A cloned source also drives another target. Changing its mode would resize both desktops.
    private static string? CaptureSource(string? key, bool virtualOnly)
    {
        if (key == null) return null;
        var paths = ReadActive().Paths;
        var targets = paths.Where(p => OutputKey(GetTargetName(p).DevicePath) == key).ToArray();
        if (targets.Length != 1 || (virtualOnly && !IsVirtual(targets[0]))) return null;
        var source = targets[0].Source;
        return paths.Count(p => p.Source.Adapter.Equals(source.Adapter) && p.Source.Id == source.Id) == 1
            ? GetSourceName(targets[0]) : null;
    }

    private static DisplayMode? CurrentDesktopMode(string source)
    {
        var mode = new DevMode { Size = (ushort)System.Runtime.InteropServices.Marshal.SizeOf<DevMode>() };
        return EnumDisplaySettings(source, -1, ref mode)
            ? new((int)mode.PelsWidth, (int)mode.PelsHeight, (int)mode.DisplayFrequency) : null;
    }

    internal static VirtualDesktopMode? GetVirtualDesktopMode(string? captureKey) =>
        GetCaptureDesktopMode(captureKey, virtualOnly: true);

    internal static VirtualDesktopMode? GetCaptureDesktopMode(string? captureKey, bool virtualOnly = false)
    {
        var source = CaptureSource(captureKey, virtualOnly);
        if (source == null || CurrentDesktopMode(source) is not { } current) return null;
        var allModes = GetDisplayModes(source);
        var selectedModes = allModes
            .GroupBy(m => (m.Width, m.Height))
            .Select(group => SelectClosestRefreshMode(group, current.Fps))
            .OrderBy(m => m.Width)
            .ThenBy(m => m.Height)
            .ToArray();
        return new(captureKey!, current, selectedModes);
    }

    internal static DisplayMode SelectClosestRefreshMode(IEnumerable<DisplayMode> candidates, int desiredFps)
    {
        return candidates
            .OrderBy(m => m.Fps == desiredFps ? 0 : 1)
            .ThenBy(m => Math.Abs(m.Fps - desiredFps))
            .ThenByDescending(m => m.Fps <= desiredFps ? 1 : 0)
            .ThenByDescending(m => m.Fps)
            .First();
    }

    internal static void ResizeVirtualDesktop(string captureKey, string expectedKey, int width, int height) =>
        ResizeCaptureDesktop(captureKey, expectedKey, width, height, virtualOnly: true);

    internal static DisplayMode ResizeCaptureDesktop(string captureKey, string expectedKey, int width, int height,
        bool virtualOnly, int? preferredFps = null)
    {
        if (captureKey != expectedKey) throw new InvalidOperationException("outputs_changed");
        var source = CaptureSource(captureKey, virtualOnly) ?? throw new InvalidOperationException("output_protected");
        if (CurrentDesktopMode(source) is not { } before) throw new InvalidOperationException("outputs_changed");
        var targetFps = preferredFps is > 0 ? preferredFps.Value : before.Fps;
        var matchingSize = GetDisplayModes(source).Where(m => m.Width == width && m.Height == height).ToArray();
        if (matchingSize.Length == 0) throw new InvalidOperationException("display_mode_unavailable");
        var requested = SelectClosestRefreshMode(matchingSize, targetFps);
        if (requested == before) return before;
        bool Change(DisplayMode target, bool test) {
            if (CaptureSource(captureKey, virtualOnly) != source) throw new InvalidOperationException("outputs_changed");
            var mode = new DevMode {
                Size = (ushort)System.Runtime.InteropServices.Marshal.SizeOf<DevMode>(),
                Fields = 0x80000 | 0x100000 | 0x400000, // DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY
                PelsWidth = (uint)target.Width, PelsHeight = (uint)target.Height, DisplayFrequency = (uint)target.Fps
            };
            return ChangeDisplaySettingsEx(source, ref mode, IntPtr.Zero, test ? 2u : 0u, IntPtr.Zero) == 0;
        }
        bool Confirm(DisplayMode target) {
            for (int attempt = 0; attempt < 10; attempt++) {
                if (attempt > 0) Thread.Sleep(100);
                if (CaptureSource(captureKey, virtualOnly) == source && CurrentDesktopMode(source) == target) return true;
            }
            return false;
        }
        ApplyLiveMode(before, requested, Change, Confirm);
        return requested;
    }

    internal static void ApplyLiveMode(DisplayMode before, DisplayMode requested,
        Func<DisplayMode, bool, bool> change, Func<DisplayMode, bool> confirm)
    {
        if (!change(requested, true) || !change(requested, false))
            throw new InvalidOperationException("display_mode_unavailable");
        if (confirm(requested)) return;
        if (!confirm(before) && (!change(before, false) || !confirm(before)))
            throw new InvalidOperationException("output_restore_pending");
        throw new InvalidOperationException("display_mode_unavailable");
    }

    private static string OutputKey(string path) =>
        Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(path.ToUpperInvariant())));

    internal static Dictionary<string, string> ActiveSessionOutputKeys(
        IEnumerable<(string DeviceId, string WindowsSource)> devices)
    {
        var active = ReadActive().Paths.Select(path => (
            Source: GetSourceName(path), DevicePath: GetTargetName(path).DevicePath)).ToArray();
        var pairs = new List<(string DeviceId, string Key)>();
        foreach (var (deviceId, windowsSource) in devices)
        {
            if (string.IsNullOrWhiteSpace(windowsSource)) continue;
            var matches = active.Where(path => !string.IsNullOrWhiteSpace(path.DevicePath) &&
                    DisplayNamesEqual(path.Source, windowsSource))
                .Select(path => path.DevicePath).Distinct(StringComparer.OrdinalIgnoreCase).Take(2).ToArray();
            if (matches is [var match]) pairs.Add((deviceId, OutputKey(match)));
        }
        return pairs.GroupBy(item => item.Key)
            .Where(group => group.Count() == 1).Select(group => group.Single())
            .GroupBy(item => item.DeviceId, StringComparer.OrdinalIgnoreCase)
            .Where(group => group.Count() == 1).Select(group => group.Single())
            .ToDictionary(item => item.DeviceId, item => item.Key, StringComparer.OrdinalIgnoreCase);
    }

    internal static string? CaptureOutputKey(string? source, string? name)
    {
        var active = ReadActive().Paths;
        var matches = string.IsNullOrWhiteSpace(source) && string.IsNullOrWhiteSpace(name)
            ? active
            : active.Where(p => MatchesRequestedDisplay(GetSourceName(p), GetTargetName(p).FriendlyName, source, name)).ToArray();
        if (matches.Length != 1) return null;
        var path = GetTargetName(matches[0]).DevicePath;
        return string.IsNullOrWhiteSpace(path) ? null : OutputKey(path);
    }

    internal static System.Drawing.Rectangle? CaptureBounds(string? captureKey)
    {
        if (captureKey == null) return null;
        var (paths, modes) = ReadActive();
        foreach (var path in paths) {
            if (OutputKey(GetTargetName(path).DevicePath) != captureKey) continue;
            var source = GetSourceName(path);
            if (!string.IsNullOrWhiteSpace(source)) {
                var devMode = new DevMode { Size = (ushort)System.Runtime.InteropServices.Marshal.SizeOf<DevMode>() };
                if (EnumDisplaySettings(source, -1, ref devMode) && devMode.PelsWidth > 0 && devMode.PelsHeight > 0) {
                    return new System.Drawing.Rectangle(devMode.PositionX, devMode.PositionY, (int)devMode.PelsWidth, (int)devMode.PelsHeight);
                }
            }
            if (path.Source.ModeIndex < modes.Length && modes[path.Source.ModeIndex].Type == 1) {
                var mode = modes[path.Source.ModeIndex];
                var width = (int)(mode.Data0 & 0xFFFFFFFF);
                var height = (int)(mode.Data0 >> 32);
                if (width > 0 && height > 0) {
                    return new System.Drawing.Rectangle(mode.X, mode.Y, width, height);
                }
            }
            return null;
        }
        return null;
    }

    internal static SessionOutput[] SessionOutputs(string? captureKey)
    {
        var (paths, _) = ReadTopology(AllPaths);
        return paths.Where(p => p.Target.Available != 0).Select(p => (Path: p, Name: GetTargetName(p)))
            .Where(p => !string.IsNullOrWhiteSpace(p.Name.DevicePath))
            .GroupBy(p => p.Name.DevicePath, StringComparer.OrdinalIgnoreCase)
            .Select(group => {
                var item = group.OrderByDescending(p => (p.Path.Flags & PathActive) != 0).First();
                var key = OutputKey(group.Key);
                return new SessionOutput(key, string.IsNullOrWhiteSpace(item.Name.FriendlyName)
                    ? GetSourceName(item.Path) : item.Name.FriendlyName, (item.Path.Flags & PathActive) != 0,
                    IsVirtual(item.Path), key == captureKey);
            }).OrderByDescending(p => p.Capture).ThenByDescending(p => p.Active).ThenBy(p => p.Name).ToArray();
    }

    internal static bool CanSetOutput(IReadOnlyList<SessionOutput> outputs, string key, bool enable)
    {
        var target = outputs.FirstOrDefault(output => output.Key == key);
        return target != null && outputs.Any(output => output.Active && output.Capture) &&
            (enable || (!target.Capture && outputs.Any(output => output.Active && output.Key != key)));
    }

    internal static void SetSessionOutput(string captureKey, string key, bool enable, bool validateOnly = false, Snapshot? original = null)
    {
        var outputs = SessionOutputs(captureKey);
        if (!CanSetOutput(outputs, key, enable)) throw new InvalidOperationException("output_protected");
        if (outputs.Single(output => output.Key == key).Active == enable) return;
        var before = validateOnly ? null : CaptureDesktop();
        var (all, modes) = ReadTopology(AllPaths);
        var active = all.Where(p => (p.Flags & PathActive) != 0).ToArray();
        string Key(DisplayPath p) => OutputKey(GetTargetName(p).DevicePath);
        var activeKeys = active.Select(Key).ToHashSet(StringComparer.Ordinal);
        if (!activeKeys.Contains(captureKey) || !activeKeys.SetEquals(outputs.Where(o => o.Active).Select(o => o.Key)))
            throw new InvalidOperationException("outputs_changed");

        Mode? restoredMode = null;
        if (enable && original != null) {
            Mode? OriginalMode(string wanted) {
                int i = Array.FindIndex(original.TargetNames, name => OutputKey(name) == wanted);
                if (i < 0) return null;
                uint index = original.Paths[i].Source.ModeIndex;
                return index < original.Modes.Length && original.Modes[index].Type == 1 ? original.Modes[index] : null;
            }
            if (OriginalMode(key) is Mode saved) {
                foreach (var anchor in active.OrderByDescending(p => Key(p) == captureKey)) {
                    if (anchor.Source.ModeIndex >= modes.Length || OriginalMode(Key(anchor)) is not Mode oldAnchor) continue;
                    var current = modes[anchor.Source.ModeIndex];
                    saved.X += current.X - oldAnchor.X;
                    saved.Y += current.Y - oldAnchor.Y;
                    restoredMode = saved;
                    break;
                }
            }
        }
        DisplayPath[]? proposal = null;
        if (enable)
        {
            foreach (var path in all.Where(p => p.Target.Available != 0 && Key(p) == key &&
                         !active.Any(a => a.Source.Adapter.Equals(p.Source.Adapter) && a.Source.Id == p.Source.Id)))
            {
                var added = path;
                added.Source.ModeIndex = InvalidModeIndex;
                added.Target.ModeIndex = InvalidModeIndex;
                added.Flags |= PathActive;
                if (restoredMode is Mode positioned) {
                    positioned.Adapter = added.Source.Adapter;
                    positioned.Id = added.Source.Id;
                    var withRestored = added;
                    withRestored.Source.ModeIndex = (uint)modes.Length;
                    Mode[] candidateModes = [.. modes, positioned];
                    DisplayPath[] extendedWithRestored = [.. active, withRestored];
                    if (SetDisplayConfig((uint)extendedWithRestored.Length, extendedWithRestored,
                            (uint)candidateModes.Length, candidateModes, Supplied | Validate | AllowChanges) == 0)
                    {
                        modes = candidateModes;
                        proposal = extendedWithRestored;
                        break;
                    }
                }
                DisplayPath[] extended = [.. active, added];
                if (SetDisplayConfig((uint)extended.Length, extended, (uint)modes.Length, modes,
                        Supplied | Validate | AllowChanges) == 0)
                {
                    proposal = extended;
                    break;
                }
            }
            activeKeys.Add(key);
        }
        else
        {
            proposal = active.Where(p => Key(p) != key).ToArray();
            // Windows requires a source at (0,0) when the disabled output was primary.
            if (proposal.Length == 0 || proposal.Any(p => p.Source.ModeIndex >= modes.Length ||
                    modes[p.Source.ModeIndex].Type != 1)) throw new InvalidOperationException("outputs_changed");
            if (!proposal.Any(p => modes[p.Source.ModeIndex].X == 0 && modes[p.Source.ModeIndex].Y == 0))
            {
                var origin = modes[proposal.First(p => Key(p) == captureKey).Source.ModeIndex];
                foreach (var index in proposal.Select(p => p.Source.ModeIndex).Distinct())
                {
                    modes[index].X -= origin.X;
                    modes[index].Y -= origin.Y;
                }
            }
            activeKeys.Remove(key);
        }
        if (proposal is null) throw new InvalidOperationException("output_unavailable");
        Check(SetDisplayConfig((uint)proposal.Length, proposal, (uint)modes.Length, modes, Supplied | Validate | AllowChanges));
        if (validateOnly) return;
        Check(SetDisplayConfig((uint)proposal.Length, proposal, (uint)modes.Length, modes, Supplied | Apply | AllowChanges));
        try
        {
            var actual = ReadActive();
            if (!activeKeys.SetEquals(actual.Paths.Select(Key)) ||
                actual.Paths.Any(p => p.Source.ModeIndex >= actual.Modes.Length || actual.Modes[p.Source.ModeIndex].Type != 1))
                throw new InvalidOperationException("outputs_changed");
        }
        catch
        {
            if (!RestorePhysicalDesktop(before!)) throw new InvalidOperationException("output_restore_pending");
            throw;
        }
    }
}
