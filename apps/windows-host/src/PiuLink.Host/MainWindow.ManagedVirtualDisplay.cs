using System.Diagnostics;
using System.IO;
using System.Net.Http;
using System.Text.Json;
using PiuLink.Host.Core.Sunshine;
using PiuLink.Host.Services;

namespace PiuLink.Host;

public partial class MainWindow
{
    private long _nextManagedIdleDriverCheck;

    private async Task NormalizeIdleManagedDisplayAsync(SunshineDeviceCredential credential)
    {
        var now = Environment.TickCount64;
        if (now < _nextManagedIdleDriverCheck || !VirtualDisplayControlService.IsBundledAdapter()) return;
        _nextManagedIdleDriverCheck = now + 15000;
        if (DisplayRecoveryJournal.Pending ||
            !DisplayTopologyService.CanDisableManagedVirtualDisplay(DisplayRecoveryJournal.ManagedVirtualAdapterInstance)) return;

        using var writer = DisplayRecoveryJournal.AcquireSessionWriter();
        if (DisplayRecoveryJournal.Pending || _virtualDisplayBusy || _remoteDisplaySettingsBusy) return;
        var status = await ProbeManagedDisplayAsync(credential, CancellationToken.None);
        if (!status.Available || !status.Enabled) return;
        var current = await _sunshineApi.GetOverviewAsync(credential.Username, credential.Secret);
        if (current.HasActiveStreams || current.HasCurrentApplication || _virtualDisplayBusy || _remoteDisplaySettingsBusy) return;
        // This upgrade path releases only a detached installer-owned adapter.
        // The restore helper and the interactive Rust worker both recheck the active CCD paths.
        await DisplayRecoveryJournal.RestoreManagedDriverAsync(_sunshineApi, credential);
    }

    private async Task<SunshineApiClient.ManagedVirtualDisplayStatus> ProbeManagedDisplayAsync(
        SunshineDeviceCredential credential, CancellationToken token)
    {
        if (!VirtualDisplayControlService.IsBundledAdapter()) return new(false, false);
        try {
            return await _sunshineApi.ManagedVirtualDisplayAsync("status", credential.Username, credential.Secret, token);
        } catch (Exception error) when (error is HttpRequestException or IOException or JsonException) {
            return new(false, false);
        }
    }

    private async Task<DisplayCompanionServer.ManagedVirtualInventory?> GetManagedVirtualDisplayInventoryAsync(
        SunshineDisplayState state, CancellationToken token)
    {
        var credential = ReadSunshineCredential();
        if (credential is null) return null;
        var status = await ProbeManagedDisplayAsync(credential, token);
        if (!status.Available) return null;
        var entry = DisplayRecoveryJournal.Read();
        var selected = entry is { Phase: "Ready" or "Streaming", ManagedVirtual.SuperScreen: true };
        var alias = selected
            ? state.Displays.SingleOrDefault(display => display.IsVirtual &&
                string.Equals(display.DeviceId, entry!.ManagedVirtual!.TargetDeviceId, StringComparison.OrdinalIgnoreCase))
            : null;
        return new(status.Enabled, alias, selected);
    }

    private static DisplayCompanionServer.VirtualExtensionState? ReadManagedVirtualExtension(
        DisplayRecoveryJournal.Entry entry, DisplayTopologyService.SessionOutput[] outputs, bool available)
    {
        var extension = entry.ManagedVirtual is { SuperScreen: false } managed
            ? outputs.SingleOrDefault(output => output.Key == managed.TargetKey && output.Active)
            : null;
        if (!available && entry.ManagedVirtual is null) return null;
        return new(available && !entry.Exclusive && outputs.Any(o => o.Active && o.Capture && !o.Virtual),
            extension is not null, extension?.Capture == true, extension == null ? null : entry.ManagedVirtual?.TargetDeviceId);
    }

    private async Task<DisplayRecoveryJournal.Entry> BeginManagedVirtualLeaseAsync(
        DisplayRecoveryJournal.Entry entry, bool superScreen, SunshineDeviceCredential credential, CancellationToken token)
    {
        var status = await ProbeManagedDisplayAsync(credential, token);
        if (!status.Available) throw new InvalidOperationException("output_unavailable");
        var existing = entry.ManagedVirtual;
        if (existing != null && existing.SuperScreen != superScreen)
            throw new InvalidOperationException("output_protected");
        if (existing is not { DriverRestored: false })
            entry = entry with { ManagedVirtual = new(superScreen, status.Enabled) };
        token.ThrowIfCancellationRequested();
        if (DisplayRecoveryJournal.IsAborted(entry.Owner, entry.RequestId))
            throw new OperationCanceledException("Display preparation was cancelled.");
        // This write also covers a crash while the broker is enabling the device.
        DisplayRecoveryJournal.Save(entry);
        if (!status.Enabled)
        {
            status = await _sunshineApi.ManagedVirtualDisplayAsync("enable", credential.Username, credential.Secret,
                CancellationToken.None, entry.RequestId, entry.Owner);
            if (!status.Available || !status.Enabled)
                throw new IOException("Windows did not start the managed virtual display adapter.");
        }
        return entry;
    }

    private static async Task<DisplayTopologyService.ManagedVirtualTarget> WaitForManagedVirtualTargetAsync(string? key = null,
        bool active = false)
    {
        var deadline = Stopwatch.StartNew();
        while (deadline.Elapsed < TimeSpan.FromSeconds(8))
        {
            try
            {
                var targets = DisplayTopologyService.ManagedVirtualTargets(DisplayRecoveryJournal.ManagedVirtualAdapterInstance);
                if (targets.Length > 1)
                    throw new InvalidOperationException("The installer-owned adapter exposes more than one virtual target.");
                if (targets.Length == 1 && (key == null || targets[0].Key == key) && (!active || targets[0].Source != null))
                    return targets[0];
            }
            catch (System.ComponentModel.Win32Exception) when (deadline.Elapsed < TimeSpan.FromSeconds(7))
            {
                // Device notifications can temporarily race CCD enumeration.
            }
            await Task.Delay(125);
        }
        throw new IOException("Windows did not expose a unique managed virtual display.");
    }

    private async Task PrepareManagedSuperScreenAsync(SunshineDeviceCredential credential, int? width, int? height,
        int? scalePercent, DisplayTopologyService.Snapshot idleDesktop, CancellationToken token)
    {
        var before = DisplayRecoveryJournal.Read() ?? throw new InvalidOperationException("Display preparation expired.");
        _physicalDesktopSnapshot = idleDesktop;
        _physicalDisplayRecovery.CaptureBaseline(idleDesktop.Layout);
        _pendingDisplayScale = null;
        if (DisplayTopologyService.ReadDesktopState().PhysicalOnly)
            WindowPlacementService.CaptureSessionDesktop(idleDesktop.Layout);
        await VirtualDisplayControlService.EnsureCuratedSettingsAsync(token);
        var entry = await BeginManagedVirtualLeaseAsync(before, true, credential, token);
        var slot = await WaitForManagedVirtualTargetAsync();
        token.ThrowIfCancellationRequested();
        if (DisplayRecoveryJournal.IsAborted(entry.Owner, entry.RequestId))
            throw new OperationCanceledException("Display preparation was cancelled.");
        DisplayTopologyService.ActivateManagedVirtualDesktopOnly(DisplayRecoveryJournal.ManagedVirtualAdapterInstance, slot.Key);
        slot = await WaitForManagedVirtualTargetAsync(slot.Key, active: true);
        var source = slot.Source!;
        if (width.HasValue && !DisplayTopologyService.SetTemporaryDisplayMode(source, width.Value, height!.Value,
                DisplayRequestContext.FramesPerSecond.Value ?? 60))
            throw new InvalidOperationException("The selected virtual screen does not support the requested mode.");
        if (scalePercent.HasValue && !DisplayTopologyService.SetDisplayScale(source, scalePercent.Value))
            throw new InvalidOperationException("Windows could not set scaling for the managed virtual screen.");
        var (state, target) = await FindManagedVirtualCaptureAsync(credential, source);
        if (DisplayTopologyService.CaptureOutputKey(source, null) != slot.Key)
            throw new InvalidOperationException("The managed capture output changed during preparation.");
        DisplayRecoveryJournal.Save(entry with { ManagedVirtual = entry.ManagedVirtual! with {
            TargetDeviceId = target.DeviceId, TargetKey = slot.Key
        } });
        _displayState = state with { SelectedDeviceId = target.DeviceId, ExclusiveDisplay = true, SmartDisplay = width.HasValue };
        WindowPlacementService.BeginSessionDesktopTransition();
        ClearPendingDisplaySettings();
        await RegisterPreparedDisplayLeaseAsync(credential, target, true, CancellationToken.None,
            transientRoute: true, output: target.DeviceId);
    }

    private async Task<(SunshineDisplayState State, SunshineDisplay Target)> FindManagedVirtualCaptureAsync(
        SunshineDeviceCredential credential, string source)
    {
        var deadline = Stopwatch.StartNew();
        do
        {
            var state = await _sunshineApi.GetDisplayStateAsync(credential.Username, credential.Secret, CancellationToken.None);
            var target = state.Displays.SingleOrDefault(display => display.IsVirtual && display.Bounds != null &&
                string.Equals(display.DisplayName, source, StringComparison.OrdinalIgnoreCase));
            if (target != null && Guid.TryParse(target.DeviceId, out _)) return (state, target);
            await Task.Delay(125);
        }
        while (deadline.Elapsed < TimeSpan.FromSeconds(3));
        throw new IOException("The streaming engine did not enumerate the active virtual display.");
    }

    private async Task<DisplayRecoveryJournal.Entry> OpenManagedVirtualExtensionAsync(DisplayRecoveryJournal.Entry entry,
        string captureKey, SunshineDeviceCredential credential, CancellationToken token)
    {
        var outputs = DisplayTopologyService.SessionOutputs(captureKey);
        if (entry.Exclusive || !outputs.Any(o => o.Active && o.Capture && !o.Virtual) ||
            !DisplayTopologyService.HasKnownPhysicalDisplay())
            throw new InvalidOperationException("output_protected");
        if (entry.ManagedVirtual is { SuperScreen: false, TargetKey: { } existing } &&
            outputs.Any(o => o.Key == existing && o.Active)) return entry;
        if (entry.ManagedVirtual != null || DisplayTopologyService.ManagedVirtualTargets(DisplayRecoveryJournal.ManagedVirtualAdapterInstance)
                .Any(target => target.Source != null))
            throw new InvalidOperationException("output_protected");

        var before = DisplayTopologyService.CaptureDesktop();
        try
        {
            var next = await BeginManagedVirtualLeaseAsync(entry, false, credential, token);
            var slot = await WaitForManagedVirtualTargetAsync();
            next = next with { ManagedVirtual = next.ManagedVirtual! with { TargetKey = slot.Key } };
            DisplayRecoveryJournal.Save(next);
            DisplayTopologyService.SetSessionOutput(captureKey, slot.Key, true, original: entry.Desktop);
            if (!DisplayTopologyService.ManagedExtensionPreservesDesktop(before, slot.Key))
                throw new IOException("Windows changed an existing display while adding the extension.");
            slot = await WaitForManagedVirtualTargetAsync(slot.Key, active: true);
            var (_, target) = await FindManagedVirtualCaptureAsync(credential, slot.Source!);
            next = next with { ManagedVirtual = next.ManagedVirtual! with { TargetDeviceId = target.DeviceId } };
            DisplayRecoveryJournal.Save(next);
            return next;
        }
        catch (Exception original)
        {
            var partial = DisplayRecoveryJournal.Read();
            if (partial?.ManagedVirtual is not { SuperScreen: false } managed) throw;
            try {
                if (!DisplayTopologyService.RestoreDesktop(before, forceRedrive: false))
                    throw new IOException("Windows did not restore the pre-extension desktop.");
                if (!managed.InitiallyEnabled)
                    await DisplayRecoveryJournal.RestoreManagedDriverAsync(_sunshineApi, credential);
                DisplayRecoveryJournal.Save(entry);
            } catch (Exception rollback) {
                throw new InvalidOperationException("output_restore_pending", new AggregateException(original, rollback));
            }
            throw new InvalidOperationException("output_unavailable", original);
        }
    }

    private async Task<DisplayRecoveryJournal.Entry> CloseManagedVirtualExtensionAsync(DisplayRecoveryJournal.Entry entry,
        string captureKey, SunshineDeviceCredential credential)
    {
        if (entry.ManagedVirtual is not { SuperScreen: false } managed) return entry;
        if (entry.Exclusive || captureKey == managed.TargetKey ||
            !DisplayTopologyService.SessionOutputs(captureKey).Any(o => o.Active && o.Capture && !o.Virtual))
            throw new InvalidOperationException("output_protected");
        var live = DisplayTopologyService.ManagedVirtualTargets(DisplayRecoveryJournal.ManagedVirtualAdapterInstance)
            .Where(target => target.Source != null).ToArray();
        if (live.Length > 0)
        {
            if (live.Length != 1 || live[0].Key != managed.TargetKey)
                throw new InvalidOperationException("output_restore_pending");
            DisplayTopologyService.SetSessionOutput(captureKey, live[0].Key, false);
        }
        if (!managed.InitiallyEnabled)
        {
            try { await DisplayRecoveryJournal.RestoreManagedDriverAsync(_sunshineApi, credential); }
            catch (Exception error) when (error is IOException or HttpRequestException)
            {
                throw new InvalidOperationException("output_restore_pending", error);
            }
        }
        var next = entry with { ManagedVirtual = null };
        DisplayRecoveryJournal.Save(next);
        return next;
    }

    private async Task<(DisplayRecoveryJournal.Entry Entry, string CaptureKey, SunshineApiClient.VideoSize Encoded)> EnterLiveSuperScreenAsync(
        DisplayRecoveryJournal.Entry entry, string owner, DisplayCompanionServer.SessionDisplayCommand command,
        SunshineApiClient.ManagedVirtualDisplayStatus managedStatus, SunshineDeviceCredential credential, CancellationToken token)
    {
        if (entry.Exclusive && entry.ManagedVirtual?.SuperScreen == true && entry.CaptureKey != null)
        {
            var currentSize = await ReadLiveVideoSizeWithRetryAsync(command.SessionId, owner, credential);
            return (entry, entry.CaptureKey, currentSize);
        }
        if (!DisplayTopologyService.HasKnownPhysicalDisplay())
            throw new InvalidOperationException("output_protected");

        var currentDesktop = DisplayTopologyService.ReadDesktopState();
        if (currentDesktop.PhysicalOnly)
        {
            _physicalDesktopSnapshot ??= entry.Desktop;
            _physicalDisplayRecovery.CaptureBaseline(entry.Desktop.Layout);
            WindowPlacementService.CaptureSessionDesktop(entry.Desktop.Layout);
        }

        // If a virtual extension was open on this session, detach it cleanly before switching to exclusive Super Screen.
        if (entry.ManagedVirtual is { SuperScreen: false } ext && entry.CaptureKey != null)
        {
            var liveExt = DisplayTopologyService.ManagedVirtualTargets(DisplayRecoveryJournal.ManagedVirtualAdapterInstance)
                .Where(t => t.Source != null).ToArray();
            if (liveExt.Length == 1 && liveExt[0].Key != entry.CaptureKey)
                DisplayTopologyService.SetSessionOutput(entry.CaptureKey, liveExt[0].Key, false);
            entry = entry with { ManagedVirtual = new(true, ext.InitiallyEnabled) };
            DisplayRecoveryJournal.Save(entry);
        }

        var useManaged = managedStatus.Available &&
            (string.IsNullOrEmpty(command.Key) ||
             string.Equals(command.Key, DisplayCompanionServer.ManagedVirtualDisplayId, StringComparison.OrdinalIgnoreCase));

        try
        {
            await VirtualDisplayControlService.EnsureCuratedSettingsAsync(token);
            SunshineDisplay target;
            string nextKey;
            string activeSource;
            SunshineDisplayState state;

            if (useManaged)
            {
                entry = await BeginManagedVirtualLeaseAsync(entry, true, credential, token);
                var slot = await WaitForManagedVirtualTargetAsync();
                DisplayTopologyService.ActivateManagedVirtualDesktopOnly(DisplayRecoveryJournal.ManagedVirtualAdapterInstance, slot.Key);
                slot = await WaitForManagedVirtualTargetAsync(slot.Key, active: true);
                activeSource = slot.Source!;
                nextKey = slot.Key;
                ApplyBestVirtualModeIfRequested(activeSource, command.Width, command.Height, command.Fps);
                (state, target) = await FindManagedVirtualCaptureAsync(credential, activeSource);
                entry = entry with
                {
                    CaptureKey = nextKey,
                    PreparedDeviceId = target.DeviceId,
                    Exclusive = true,
                    TransientRoute = true,
                    ForceDesktopRedrive = true,
                    ManagedVirtual = entry.ManagedVirtual! with { SuperScreen = true, TargetDeviceId = target.DeviceId, TargetKey = nextKey }
                };
            }
            else
            {
                state = await _sunshineApi.GetDisplayStateAsync(credential.Username, credential.Secret, token);
                target = state.Displays.FirstOrDefault(d => d.IsVirtual &&
                    (string.IsNullOrEmpty(command.Key) || string.Equals(d.DeviceId, command.Key, StringComparison.OrdinalIgnoreCase)))
                    ?? throw new InvalidOperationException("output_unavailable");
                DisplayTopologyService.ActivateVirtualDesktopOnly(target.DisplayName, target.FriendlyName);
                activeSource = DisplayTopologyService.GetSingleActiveVirtualDisplayName() ?? target.DisplayName;
                ApplyBestVirtualModeIfRequested(activeSource, command.Width, command.Height, command.Fps);
                state = await _sunshineApi.GetDisplayStateAsync(credential.Username, credential.Secret, CancellationToken.None);
                target = state.Displays.FirstOrDefault(d => string.Equals(d.DeviceId, target.DeviceId, StringComparison.OrdinalIgnoreCase)) ?? target;
                nextKey = DisplayTopologyService.CaptureOutputKey(activeSource, target.FriendlyName)
                    ?? throw new InvalidOperationException("outputs_changed");
                entry = entry with
                {
                    CaptureKey = nextKey,
                    PreparedDeviceId = target.DeviceId,
                    Exclusive = true,
                    TransientRoute = true,
                    ForceDesktopRedrive = true
                };
            }

            var actualMode = DisplayTopologyService.GetCaptureDesktopMode(nextKey)?.Current;
            var previousVideo = await ReadLiveVideoSizeWithRetryAsync(command.SessionId, owner, credential);
            var desiredFps = command.Fps is >= 15 and <= 240 ? command.Fps.Value : (previousVideo.Fps > 0 ? previousVideo.Fps : 60);
            var desiredVideo = actualMode != null
                ? new SunshineApiClient.VideoSize(actualMode.Width, actualMode.Height, desiredFps)
                : new SunshineApiClient.VideoSize(previousVideo.Width, previousVideo.Height, desiredFps);

            var encoded = await SwitchLiveCaptureWithRetryAsync(command.SessionId, owner, target.DeviceId, desiredVideo, credential);
            DisplayRecoveryJournal.Save(entry);
            _displayState = state with { SelectedDeviceId = target.DeviceId, ExclusiveDisplay = true, SmartDisplay = command.Width.HasValue };
            WindowPlacementService.BeginSessionDesktopTransition();
            return (entry, nextKey, encoded);
        }
        catch (Exception original)
        {
            try
            {
                DisplayTopologyService.RestoreDesktop(entry.Desktop, forceRedrive: true);
                if (entry.ManagedVirtual is { InitiallyEnabled: false })
                    await DisplayRecoveryJournal.RestoreManagedDriverAsync(_sunshineApi, credential);
            }
            catch (Exception rollback)
            {
                throw new InvalidOperationException("output_restore_pending", new AggregateException(original, rollback));
            }
            throw new InvalidOperationException("output_unavailable", original);
        }
    }

    private async Task<(DisplayRecoveryJournal.Entry Entry, string CaptureKey, SunshineApiClient.VideoSize Encoded)> ExitLiveSuperScreenAsync(
        DisplayRecoveryJournal.Entry entry, string owner, DisplayCompanionServer.SessionDisplayCommand command,
        SunshineDeviceCredential credential, CancellationToken token)
    {
        if (!DisplayTopologyService.RestoreDesktop(entry.Desktop, forceRedrive: true))
            throw new InvalidOperationException("output_restore_pending");

        if (entry.ManagedVirtual is { InitiallyEnabled: false })
        {
            try { await DisplayRecoveryJournal.RestoreManagedDriverAsync(_sunshineApi, credential); }
            catch (Exception error) when (error is IOException or HttpRequestException)
            {
                throw new InvalidOperationException("output_restore_pending", error);
            }
        }

        SunshineDisplayState? state = null;
        SunshineDisplay? target = null;
        var deadline = Stopwatch.StartNew();
        do
        {
            state = await _sunshineApi.GetDisplayStateAsync(credential.Username, credential.Secret, CancellationToken.None);
            var physicals = state.Displays.Where(d => !d.IsVirtual && d.Bounds != null).ToArray();
            target = (!string.IsNullOrEmpty(command.Key)
                ? physicals.FirstOrDefault(d => string.Equals(d.DeviceId, command.Key, StringComparison.OrdinalIgnoreCase))
                : null)
                ?? physicals.FirstOrDefault(d => d.IsPrimary)
                ?? physicals.FirstOrDefault();
            if (target != null && Guid.TryParse(target.DeviceId, out _)) break;
            await Task.Delay(125, token);
        }
        while (deadline.Elapsed < TimeSpan.FromSeconds(4));

        if (state == null || target == null)
            throw new InvalidOperationException("output_restore_pending");

        var nextKey = DisplayTopologyService.CaptureOutputKey(target.DisplayName, target.FriendlyName)
            ?? throw new InvalidOperationException("outputs_changed");

        if (command.Width is > 0 && command.Height is > 0)
        {
            try
            {
                DisplayTopologyService.ResizeCaptureDesktop(nextKey, nextKey, command.Width.Value, command.Height.Value,
                    virtualOnly: false, preferredFps: command.Fps);
            }
            catch (InvalidOperationException)
            {
                // Keep the restored native physical desktop mode if the requested size is unsupported.
            }
        }

        var actualDesktop = DisplayTopologyService.GetCaptureDesktopMode(nextKey)?.Current;
        var previousVideo = await ReadLiveVideoSizeWithRetryAsync(command.SessionId, owner, credential);
        var desiredFps = command.Fps is >= 15 and <= 240 ? command.Fps.Value : (previousVideo.Fps > 0 ? previousVideo.Fps : 60);
        var desiredVideo = actualDesktop != null
            ? new SunshineApiClient.VideoSize(actualDesktop.Width, actualDesktop.Height, desiredFps)
            : new SunshineApiClient.VideoSize(target.Width ?? previousVideo.Width, target.Height ?? previousVideo.Height, desiredFps);

        var encoded = await SwitchLiveCaptureWithRetryAsync(command.SessionId, owner, target.DeviceId, desiredVideo, credential);
        var next = entry with
        {
            CaptureKey = nextKey,
            PreparedDeviceId = target.DeviceId,
            Exclusive = false,
            TransientRoute = true,
            ManagedVirtual = null
        };
        DisplayRecoveryJournal.Save(next);
        _displayState = state with { SelectedDeviceId = target.DeviceId, ExclusiveDisplay = false, SmartDisplay = false };
        var currentDesktop = DisplayTopologyService.ReadDesktopState();
        WindowPlacementService.ObserveSessionDesktop(currentDesktop.PhysicalOnly, currentDesktop.Layout);
        return (next, nextKey, encoded);
    }

    private static void ApplyBestVirtualModeIfRequested(string source, int? width, int? height, int? fps)
    {
        var modes = DisplayTopologyService.GetDisplayModes(source);
        if (modes.Count == 0) return;
        var desiredHz = fps is >= 30 and <= 480 ? fps.Value : 60;
        if (width is > 0 && height is > 0)
        {
            var exactSize = modes.Where(m => m.Width == width.Value && m.Height == height.Value).ToArray();
            if (exactSize.Length > 0)
            {
                var chosen = DisplayTopologyService.SelectClosestRefreshMode(exactSize, desiredHz);
                DisplayTopologyService.SetTemporaryDisplayMode(source, chosen.Width, chosen.Height, chosen.Fps);
                return;
            }
            // Pick the closest aspect-ratio & pixel-count match if exact tablet panel size isn't in EDID.
            var targetAspect = width.Value / (double)height.Value;
            var targetPixels = (double)width.Value * height.Value;
            var closest = modes
                .GroupBy(m => (m.Width, m.Height))
                .OrderBy(g => Math.Abs((g.Key.Width / (double)g.Key.Height) - targetAspect))
                .ThenBy(g => Math.Abs(Math.Log(((double)g.Key.Width * g.Key.Height) / targetPixels)))
                .First();
            var best = DisplayTopologyService.SelectClosestRefreshMode(closest, desiredHz);
            DisplayTopologyService.SetTemporaryDisplayMode(source, best.Width, best.Height, best.Fps);
        }
    }

    private async Task<SunshineApiClient.VideoSize> ReadLiveVideoSizeWithRetryAsync(
        string sessionId, string owner, SunshineDeviceCredential credential)
    {
        var deadline = Stopwatch.StartNew();
        for (;;)
        {
            try
            {
                return await _sunshineApi.LiveVideoModeAsync(sessionId, owner, credential.Username, credential.Secret, null, CancellationToken.None);
            }
            catch (Exception ex) when ((ex is HttpRequestException or InvalidDataException) && deadline.Elapsed < TimeSpan.FromMilliseconds(2800))
            {
                await Task.Delay(90);
            }
        }
    }

    private async Task<SunshineApiClient.VideoSize> SwitchLiveCaptureWithRetryAsync(
        string sessionId, string owner, string output, SunshineApiClient.VideoSize desired, SunshineDeviceCredential credential)
    {
        var deadline = Stopwatch.StartNew();
        for (;;)
        {
            try
            {
                return await _sunshineApi.LiveSwitchCaptureAsync(sessionId, owner, output, desired, credential.Username, credential.Secret, CancellationToken.None);
            }
            catch (Exception ex) when ((ex is HttpRequestException or InvalidDataException) && deadline.Elapsed < TimeSpan.FromMilliseconds(3500))
            {
                await Task.Delay(120);
            }
        }
    }
}
