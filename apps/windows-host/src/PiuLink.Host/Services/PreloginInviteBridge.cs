using System.IO;
using System.Security.Cryptography;
using System.Text.Json;
using PiuLink.Host.Core.Access;
using PiuLink.Host.Core.Diagnostics;
using PiuLink.Host.Core.Sunshine;
using PiuLink.Rendezvous;

namespace PiuLink.Host.Services;

internal static class PreloginInviteBridge
{
    private sealed record Snapshot(string Owner, string Service, bool AllowDeviceAccess);

    private static string ResolveLocalAppData()
    {
        var localAppData = Environment.GetEnvironmentVariable("PIULINK_PROFILE_LOCALAPPDATA");
        return string.IsNullOrWhiteSpace(localAppData)
            ? Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData)
            : localAppData;
    }

    private static string StatePath() =>
        Path.Combine(ResolveLocalAppData(), "PiuLink", "prelogin-invite.bin");

    internal static void Save(string owner, string service, bool allowDeviceAccess)
    {
        try
        {
            var path = StatePath();
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            var json = JsonSerializer.SerializeToUtf8Bytes(new Snapshot(owner, service, allowDeviceAccess));
            var protectedBytes = ProtectedData.Protect(json, null, DataProtectionScope.LocalMachine);
            var temp = path + ".tmp";
            File.WriteAllBytes(temp, protectedBytes);
            File.Move(temp, path, overwrite: true);
        }
        catch
        {
            // Pre-login WAN persistence is best-effort and must not block normal invitations.
        }
    }

    internal static void Clear()
    {
        try
        {
            var path = StatePath();
            if (File.Exists(path)) File.Delete(path);
        }
        catch { }
    }

    private static Snapshot? TryLoadInviteSnapshot()
    {
        try
        {
            var path = StatePath();
            if (!File.Exists(path)) return null;
            var protectedBytes = File.ReadAllBytes(path);
            var json = ProtectedData.Unprotect(protectedBytes, null, DataProtectionScope.LocalMachine);
            var state = JsonSerializer.Deserialize<Snapshot>(json);
            return state is null || string.IsNullOrWhiteSpace(state.Owner) || string.IsNullOrWhiteSpace(state.Service)
                ? null
                : state;
        }
        catch
        {
            return null;
        }
    }

    private static SunshineDeviceCredential? ReadPreloginCredential(SunshineManagedIdentity identity)
    {
        var token = Environment.GetEnvironmentVariable("PIULINK_PRELOGIN_ADMIN_TOKEN");
        if (!string.IsNullOrWhiteSpace(token))
            return new SunshineDeviceCredential("piulink-prelogin", token);
        return identity.TryRead();
    }

    internal static async Task RunAsync(CancellationToken token)
    {
        var localAppData = ResolveLocalAppData();
        using var log = new LocalLog();
        using var sunshineApi = SunshineApiClient.CreateForLoopback();
        var identity = new SunshineManagedIdentity();
        SunshineDeviceCredential? ReadCredential() => ReadPreloginCredential(identity);

        DeviceAccessCoordinator? access = null;
        try
        {
            var devicesPath = Path.Combine(localAppData, "PiuLink", "Access", "devices-v1.json");
            access = new DeviceAccessCoordinator(
                sunshineApi,
                ReadCredential,
                devicesPath,
                (_, _, _) => Task.FromResult(OwnerDecision.Decline),
                (kind, message) => _ = log.WriteAsync($"[prelogin-access] {kind}: {message}"),
                _ => { });
        }
        catch (Exception ex)
        {
            await log.WriteAsync("Pre-login device access coordinator unavailable: " + ex.GetType().Name);
        }

        using var companion = new DisplayCompanionServer(
            async ct => ReadCredential() is { } cred
                ? await sunshineApi.GetDisplayStateAsync(cred.Username, cred.Secret, ct)
                : null,
            async (deviceId, _, _, _, ct) =>
            {
                var cred = ReadCredential();
                var owner = DisplayRequestContext.Owner.Value;
                var requestId = DisplayRequestContext.RequestId.Value;
                if (cred is null || string.IsNullOrWhiteSpace(owner) || string.IsNullOrWhiteSpace(requestId))
                    return false;

                var state = await sunshineApi.GetDisplayStateAsync(cred.Username, cred.Secret, ct);
                if (state is null) return false;
                var target = !string.IsNullOrWhiteSpace(deviceId)
                    ? state.Displays.FirstOrDefault(d =>
                        string.Equals(d.DeviceId, deviceId, StringComparison.OrdinalIgnoreCase) &&
                        !d.IsVirtual &&
                        d.Bounds != null)
                    : null;
                var selectedOutput = target?.DeviceId;
                var mode = DisplayRequestContext.Mode.Value ?? "";
                await sunshineApi.RegisterPreparedDisplayLeaseAsync(
                    requestId, owner, cred.Username, cred.Secret, ct,
                    ready: true, mode: mode, output: selectedOutput);
                return true;
            });

        companion.UpdateLease = async (owner, requestId, action, ct) =>
        {
            if (action != "abort" || ReadCredential() is not { } cred) return false;
            try
            {
                await sunshineApi.RegisterPreparedDisplayLeaseAsync(
                    requestId, owner, cred.Username, cred.Secret, ct, action: "abort");
                return true;
            }
            catch
            {
                return false;
            }
        };

        var requireDeviceAccess = false;
        try
        {
            requireDeviceAccess = File.Exists(Path.Combine(PairedDisplaySecurity.EngineDirectory, "piulink-device-access.required"));
        }
        catch { }

        if (requireDeviceAccess && access is not null)
        {
            companion.DiscoverDeviceKey = (peer, local) => access.DiscoverKey(peer, local);
            companion.AuthenticateDevice = (stream, peer, local, ct) =>
                access.AuthenticateAsync(stream, peer, local, ct);
            companion.PrepareAuthorizedDevice = (permit, owner, requestId, peer, local, apply, ct) =>
                access.PrepareAsync(permit, owner, requestId, peer, local, apply, ct);
        }

        var companionStarted = false;
        for (var attempt = 0; attempt < 8 && !token.IsCancellationRequested; attempt++)
        {
            if (companion.Start())
            {
                companionStarted = true;
                break;
            }
            try { await Task.Delay(250, token); }
            catch (OperationCanceledException) { return; }
        }
        await log.WriteAsync(companionStarted
            ? $"Pre-login display companion listening on TCP {DisplayCompanionServer.Port}."
            : $"Pre-login display companion could not listen on TCP {DisplayCompanionServer.Port}: {companion.StartFailure}");

        var state = TryLoadInviteSnapshot();
        using var handoffCts = CancellationTokenSource.CreateLinkedTokenSource(token);
        var handoffToken = handoffCts.Token;
        EventWaitHandle? handoffEvent = null;
        RegisteredWaitHandle? handoffRegistration = null;
        var handoffEventName = Environment.GetEnvironmentVariable("PIULINK_PRELOGIN_HANDOFF_EVENT");
        if (!string.IsNullOrWhiteSpace(handoffEventName))
        {
            try
            {
                handoffEvent = EventWaitHandle.OpenExisting(handoffEventName);
                handoffRegistration = ThreadPool.RegisterWaitForSingleObject(
                    handoffEvent,
                    (_, _) =>
                    {
                        try { companion.Dispose(); } catch { }
                        try { handoffCts.Cancel(); } catch { }
                    },
                    null,
                    Timeout.Infinite,
                    executeOnlyOnce: true);
            }
            catch (Exception ex)
            {
                await log.WriteAsync("Pre-login handoff event unavailable: " + ex.GetType().Name);
            }
        }

        try
        {
            if (state is null)
            {
                try { await Task.Delay(Timeout.Infinite, handoffToken); }
                catch (OperationCanceledException) { }
                await log.WriteAsync("Pre-login bridge stopped.");
                return;
            }

            await log.WriteAsync("Pre-login WAN direct-invite bridge started.");
            using var session = CancellationTokenSource.CreateLinkedTokenSource(token);
            Task? punch = null;
            var retrySeconds = 2;
            try
            {
                while (!handoffToken.IsCancellationRequested)
                {
                    var published = false;
                    try
                    {
                        var port = RustHostPortConfig.HttpPort;
                        var invite = await InvitePublisher.PublishAsync(state.Owner, handoffToken, state.Service, port);
                        published = true;
                        retrySeconds = 2;
                        if (punch is null || punch.IsCompleted)
                        {
                            punch = DirectInviteHost.RunAsync(
                                state.Owner,
                                invite,
                                (_, _) => Task.FromResult(false),
                                msg => log.WriteAsync("[prelogin] " + msg),
                                session.Token,
                                (state.AllowDeviceAccess || (access?.PublicEnabled ?? false)) ? () => true : null,
                                stopPollingToken: handoffToken);
                        }
                    }
                    catch (OperationCanceledException) when (handoffToken.IsCancellationRequested)
                    {
                        break;
                    }
                    catch (Exception ex)
                    {
                        await log.WriteAsync("Pre-login WAN bridge retry: " + ex.GetType().Name);
                    }

                    var delaySeconds = published ? 30 : retrySeconds;
                    if (!published) retrySeconds = Math.Min(retrySeconds * 2, 30);
                    await Task.Delay(TimeSpan.FromSeconds(delaySeconds), handoffToken);
                }
            }
            catch (OperationCanceledException) when (handoffToken.IsCancellationRequested) { }
            finally
            {
                try { companion.Dispose(); } catch { }
                if (token.IsCancellationRequested)
                    session.Cancel();
                if (punch is not null)
                {
                    try { await punch; } catch { }
                }
                await log.WriteAsync("Pre-login WAN direct-invite bridge stopped.");
            }
        }
        finally
        {
            handoffRegistration?.Unregister(null);
            handoffEvent?.Dispose();
        }
    }
}
