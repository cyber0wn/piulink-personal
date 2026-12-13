using System.Buffers.Binary;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Security;
using System.Text.Json;
using System.Windows.Threading;
using Microsoft.Win32.SafeHandles;
using PiuLink.Host.Localization;
using PiuLink.Rendezvous;

namespace PiuLink.Host.Services;

/// <summary>Receiver operations for the adjacent native controller in this Windows user session.</summary>
internal sealed class LocalAccessServer : IDisposable
{
    private const string PipeName = "ATIPiuLabs.PiuLink.Host.LocalAccess.v1";
    private const int FrameLimit = 16384;
    private const int DeviceFrameLimit = 96 * 1024;
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web)
    {
        DefaultIgnoreCondition = System.Text.Json.Serialization.JsonIgnoreCondition.WhenWritingNull
    };

    private sealed record Request(int Version, string Command, string? Approval,
        string? LanguageCode, string? DeviceFingerprint, string? Password = null, string? NewPassword = null,
        bool? PublicEnabled = null, int? HostPort = null, string? PrefName = null, bool? PrefValue = null,
        string? ActionName = null, string? ServerUrl = null);
    private sealed record Approval(Guid Id, string Label);
    private sealed record Languages(string Selected, IReadOnlyList<LanguageOption> Options);
    private sealed record Device(string Fingerprint, string Name, bool Trusted, DateTimeOffset LastConnected);
    private sealed record State(bool Ready, bool Enabled, string? Link, Approval? Approval, ulong InvitationPresentations,
        Languages? Languages = null, Device[]? Devices = null, string? DeviceOutcome = null,
        bool? HasPassword = null, string? CurrentPassword = null, bool? PublicEnabled = null, int? HostPort = null,
        string[]? Addresses = null, string? HostFingerprint = null, int? AuthorizedDeviceCount = null,
        bool? AutoStart = null, bool? SilentStart = null, bool? RecoverWindows = null, bool? SessionGuardian = null,
        bool? VddInstalled = null, bool? VddEnabled = null, string? VddStatus = null,
        bool? MicReady = null, bool? MicHasPackage = null, string? MicStatus = null,
        bool? TailscaleReady = null, string? TailscaleIp = null,
        bool? SshRunning = null, string? SshStatus = null, string? SshUsername = null, int? SshPort = null,
        int? ActiveStreamCount = null, bool? CompanionListening = null, bool? FileTransferListening = null,
        string? FileInbox = null, string? DeviceId = null, string? TempPassword = null,
        string? FixedPassword = null, string? ServerUrl = null, bool? RelayEnabled = null);
    private sealed record Reply(int Version, State? State, string? Error);

    private readonly MainWindow _window;
    private readonly CancellationTokenSource _stop = new();
    private readonly Task _listener;
    private readonly string _controller = Path.GetFullPath(Path.Combine(AppContext.BaseDirectory,
        "..", "PiuLink Client", "PiuLink.Client.Rust.exe"));
    private readonly int _session;

    internal LocalAccessServer(MainWindow window)
    {
        _window = window;
        using var current = Process.GetCurrentProcess();
        _session = current.SessionId;
        _listener = Task.Run(() => ListenAsync(_stop.Token));
    }

    private async Task ListenAsync(CancellationToken stop)
    {
        while (!stop.IsCancellationRequested)
        {
            try
            {
                using var pipe = new NamedPipeServerStream(PipeName, PipeDirection.InOut, 1,
                    PipeTransmissionMode.Byte, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
                await pipe.WaitForConnectionAsync(stop).ConfigureAwait(false);
                if (!IsController(pipe.SafePipeHandle))
                    continue;

                using var deadline = CancellationTokenSource.CreateLinkedTokenSource(stop);
                deadline.CancelAfter(TimeSpan.FromSeconds(10));
                var length = new byte[sizeof(int)];
                await pipe.ReadExactlyAsync(length, deadline.Token).ConfigureAwait(false);
                int frameSize = BinaryPrimitives.ReadInt32LittleEndian(length);
                if (frameSize is <= 0 or > FrameLimit)
                    continue;

                var frame = new byte[frameSize];
                Request? request;
                try
                {
                    await pipe.ReadExactlyAsync(frame, deadline.Token).ConfigureAwait(false);
                    request = JsonSerializer.Deserialize<Request>(frame, Json);
                }
                finally { System.Security.Cryptography.CryptographicOperations.ZeroMemory(frame); }
                if (request is not { Version: 1 })
                    continue;

                var mutation = request.Command is "trustDevice" or "revokeDeviceTrust" or "removeDevice";
                if (mutation || request.Command is "hostAction" or "revealPassword") deadline.CancelAfter(TimeSpan.FromSeconds(100));
                else if (request.Command is "setHostPort" or "setPassword" or "setPublic") deadline.CancelAfter(TimeSpan.FromSeconds(25));
                else if (request.Command is "enableInvite" or "rotateInvite") deadline.CancelAfter(TimeSpan.FromSeconds(20));
                using var watchStop = CancellationTokenSource.CreateLinkedTokenSource(deadline.Token);
                Task monitor = mutation || request.Command == "revealPassword" ? WatchRequesterAsync(pipe, deadline, watchStop.Token) : Task.CompletedTask;
                Reply reply;
                try
                {
                    var action = await _window.Dispatcher.InvokeAsync(() => DispatchAsync(request, deadline.Token),
                        DispatcherPriority.Normal, deadline.Token);
                    reply = await action.WaitAsync(deadline.Token).ConfigureAwait(false);
                }
                finally
                {
                    watchStop.Cancel();
                    await monitor.ConfigureAwait(false);
                }
                var response = JsonSerializer.SerializeToUtf8Bytes(reply, Json);
                try
                {
                    if (response.Length > (mutation || request.Command == "devices" ? DeviceFrameLimit : FrameLimit))
                        continue;
                    BinaryPrimitives.WriteInt32LittleEndian(length, response.Length);
                    await pipe.WriteAsync(length, deadline.Token).ConfigureAwait(false);
                    await pipe.WriteAsync(response, deadline.Token).ConfigureAwait(false);
                }
                finally { System.Security.Cryptography.CryptographicOperations.ZeroMemory(response); }
            }
            catch (OperationCanceledException) { }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException or SecurityException)
            {
                if (!stop.IsCancellationRequested)
                {
                    try { await Task.Delay(150, stop).ConfigureAwait(false); }
                    catch (OperationCanceledException) { }
                }
            }
        }
    }

    // Mutations wait for the same local owner confirmation as the Host UI. A closed
    // controller connection must invalidate that pending confirmation.
    private static async Task WatchRequesterAsync(
        NamedPipeServerStream pipe, CancellationTokenSource operation, CancellationToken stop)
    {
        try
        {
            // This protocol allows exactly one request per pipe connection.
            await pipe.ReadAsync(new byte[1], stop).ConfigureAwait(false);
            if (!stop.IsCancellationRequested) operation.Cancel();
        }
        catch (OperationCanceledException) when (stop.IsCancellationRequested) { }
        catch (IOException)
        {
            if (!stop.IsCancellationRequested) operation.Cancel();
        }
    }

    private bool IsController(SafePipeHandle pipe)
    {
        if (!GetNamedPipeClientProcessId(pipe, out uint id) || id is 0 or > int.MaxValue)
            return false;
        if (!ProcessIdToSessionId(id, out uint clientSession) || clientSession != (uint)_session)
            return false;
        using var process = OpenProcess(ProcessQueryLimitedInformation, false, id);
        if (process.IsInvalid)
            return false;
        var buffer = new char[32768];
        uint length = (uint)buffer.Length;
        if (!QueryFullProcessImageNameW(process, 0, buffer, ref length) || length == 0)
            return false;
        var actual = new string(buffer, 0, (int)length);
        if (actual.StartsWith(@"\\?\", StringComparison.Ordinal))
            actual = actual[4..];
        return string.Equals(actual, _controller, StringComparison.OrdinalIgnoreCase);
    }

    private async Task<Reply> DispatchAsync(Request request, CancellationToken stop)
    {
        try
        {
            stop.ThrowIfCancellationRequested();
            if (request.Command == "revealPassword")
            {
                var secret = await _window.RevealNativeHostPasswordAsync(stop);
                stop.ThrowIfCancellationRequested();
                return secret is null ? new(1, null, "未确认查看，或没有可显示的密码副本。")
                    : new(1, new(false, false, null, null, 0, HasPassword: true, CurrentPassword: secret), null);
            }
            if (request.Command is "language" or "setLanguage")
            {
                var localization = LocalizationService.Instance;
                if (request.Command == "setLanguage")
                {
                    var selected = localization.SupportedLanguages.FirstOrDefault(option =>
                        string.Equals(option.Code, request.LanguageCode, StringComparison.Ordinal));
                    if (selected == null) return new(1, null, "请选择本机服务支持的语言。");
                    HostPreferences.Language = selected.Code;
                    if (!string.Equals(HostPreferences.Language, selected.Code, StringComparison.Ordinal))
                        return new(1, null, "无法保存本机服务语言。");
                    localization.SetLanguage(selected.Code);
                }
                return new(1, new(false, false, null, null, 0,
                    new(localization.SelectedCode, localization.SupportedLanguages)), null);
            }
            if (request.Command is "devices" or "trustDevice" or "revokeDeviceTrust" or "removeDevice")
            {
                string? outcome = null;
                if (request.Command != "devices")
                {
                    if (request.DeviceFingerprint is not { } fingerprint || !DeviceProof.IsFingerprint(fingerprint))
                        return new(1, null, "请选择有效的设备标识。");
                    bool? trusted = request.Command switch {
                        "trustDevice" => true,
                        "revokeDeviceTrust" => false,
                        _ => null
                    };
                    var changed = await _window.ChangeNativeDeviceAsync(fingerprint, trusted, stop, request.Password);
                    if (changed == MainWindow.NativeDeviceResult.Stale)
                        return new(1, null, "设备状态已更改，或本机接收组件未完成操作。请刷新后重试。");
                    outcome = changed == MainWindow.NativeDeviceResult.Changed ? "changed" : "declined";
                }
                var devices = _window.NativeAuthorizedDevices().Select(device =>
                    new Device(device.KeyFingerprint, device.Name, device.Trusted, device.LastConnected)).ToArray();
                var snap = _window.ReadNativeHostSettingsSnapshot();
                return new(1, new(false, false, null, null, 0, Devices: devices, DeviceOutcome: outcome,
                    HasPassword: snap.HasPassword, PublicEnabled: snap.PublicEnabled, HostPort: snap.HostPort,
                    Addresses: snap.Addresses, HostFingerprint: snap.HostFingerprint,
                    AuthorizedDeviceCount: snap.AuthorizedDeviceCount), null);
            }
            switch (request.Command)
            {
                case "status":
                    break;
                case "enableInvite":
                    if (await _window.EnsureHostReadyForInviteAsync(stop) is { } enableReadyError)
                        return new(1, null, enableReadyError);
                    if (!await _window.EnableInvitationAndWaitAsync(stop) && _window.NativeAccessState().Link is null)
                        return new(1, null, _window.LastInviteError ?? "邀请链接生成失败，请检查本机串流服务是否正常运行后重试。");
                    break;
                case "rotateInvite":
                    if (await _window.EnsureHostReadyForInviteAsync(stop) is { } rotateReadyError)
                        return new(1, null, rotateReadyError);
                    if (!await _window.RotateInvitationAndWaitAsync(stop) && _window.NativeAccessState().Link is null)
                        return new(1, null, _window.LastInviteError ?? "邀请链接生成失败，请检查本机串流服务是否正常运行后重试。");
                    break;
                case "disableInvite":
                    _window.DisableInvitation();
                    break;
                case "setPublic":
                    if (await _window.EnsureHostReadyForInviteAsync(stop) is { } publicReadyError)
                        return new(1, null, publicReadyError);
                    await _window.SetNativePublicAsync(request.PublicEnabled == true, request.Password, stop);
                    break;
                case "setPassword":
                    if (await _window.EnsureHostReadyForInviteAsync(stop) is { } passwordReadyError)
                        return new(1, null, passwordReadyError);
                    await _window.SetNativePasswordAsync(request.Password, request.NewPassword ?? "", stop);
                    break;
                case "setHostPort":
                    await _window.SetNativeHostPortAsync(request.HostPort is > 0 ? request.HostPort : null, request.Password, stop);
                    break;
                case "setHostPref" when request.PrefName is { Length: > 0 } prefName && request.PrefValue is bool prefVal:
                    await _window.SetNativeHostPrefAsync(prefName, prefVal, stop);
                    break;
                case "hostAction" when request.ActionName is { Length: > 0 } actionName:
                    await _window.ExecuteNativeHostActionAsync(actionName, request.Password, stop);
                    break;
                case "setServerUrl":
                    await _window.ApplyServerUrlFromClientAsync(request.ServerUrl ?? "", stop);
                    break;
                case "setFixedPassword":
                    await _window.ApplyFixedPasswordFromClientAsync(request.NewPassword ?? "", stop);
                    break;
                case "refreshTempPassword":
                    await _window.RefreshTempPasswordFromClientAsync(stop);
                    break;
                case "approve" when Guid.TryParseExact(request.Approval, "D", out Guid approval) &&
                    _window.ApproveNativeNetworkRequest(approval):
                    break;
                case "approve":
                    return new(1, null, "该请求已结束。请刷新后核对新的请求。");
                default:
                    return new(1, null, "本机接收服务未就绪，或操作参数无效。");
            }
            var (ready, enabled, link, id, label, presentations) = _window.NativeAccessState();
            var settingsSnapshot = _window.ReadNativeHostSettingsSnapshot();
            var deviceInfo = _window.CurrentDeviceIdInfo();
            return new(1, new(ready, enabled, link, id is { } pending && label is { Length: > 0 }
                ? new(pending, label.Length <= 140 ? label : label[..140]) : null, presentations,
                HasPassword: settingsSnapshot.HasPassword, PublicEnabled: settingsSnapshot.PublicEnabled,
                HostPort: settingsSnapshot.HostPort, Addresses: settingsSnapshot.Addresses,
                HostFingerprint: settingsSnapshot.HostFingerprint,
                AuthorizedDeviceCount: settingsSnapshot.AuthorizedDeviceCount,
                AutoStart: settingsSnapshot.AutoStart, SilentStart: settingsSnapshot.SilentStart,
                RecoverWindows: settingsSnapshot.RecoverWindows, SessionGuardian: settingsSnapshot.SessionGuardian,
                VddInstalled: settingsSnapshot.VddInstalled, VddEnabled: settingsSnapshot.VddEnabled,
                VddStatus: settingsSnapshot.VddStatus, MicReady: settingsSnapshot.MicReady,
                MicHasPackage: settingsSnapshot.MicHasPackage, MicStatus: settingsSnapshot.MicStatus,
                TailscaleReady: settingsSnapshot.TailscaleReady, TailscaleIp: settingsSnapshot.TailscaleIp,
                SshRunning: settingsSnapshot.SshRunning, SshStatus: settingsSnapshot.SshStatus,
                SshUsername: settingsSnapshot.SshUsername, SshPort: settingsSnapshot.SshPort,
                ActiveStreamCount: settingsSnapshot.ActiveStreamCount,
                CompanionListening: settingsSnapshot.CompanionListening,
                FileTransferListening: settingsSnapshot.FileTransferListening,
                FileInbox: settingsSnapshot.FileInbox,
                DeviceId: deviceInfo.DeviceId,
                TempPassword: deviceInfo.TempPassword,
                FixedPassword: deviceInfo.FixedPassword,
                ServerUrl: deviceInfo.ServerUrl,
                RelayEnabled: deviceInfo.RelayEnabled), null);
        }
        catch (OperationCanceledException) { throw; }
        catch (InvalidOperationException error)
        {
            return new(1, null, string.IsNullOrWhiteSpace(error.Message)
                ? "本机接收服务暂时无法完成该操作，请刷新状态后重试。"
                : error.Message);
        }
        catch (System.Net.Http.HttpRequestException)
        {
            return new(1, null, "串流服务暂时无法响应，请确认服务已就绪后重试。");
        }
        catch (Exception error)
        {
            return new(1, null, $"本机接收服务操作异常（{error.GetType().Name}）：{error.Message}");
        }
    }

    public void Dispose()
    {
        _stop.Cancel();
        // DispatchAsync may be queued to the application's dispatcher. Do not
        // synchronously wait for it while that dispatcher is shutting down.
        _ = _listener.ContinueWith(_ => _stop.Dispose(), TaskScheduler.Default);
    }

    private const uint ProcessQueryLimitedInformation = 0x1000;

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetNamedPipeClientProcessId(SafePipeHandle pipe, out uint clientProcessId);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ProcessIdToSessionId(uint processId, out uint sessionId);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern SafeProcessHandle OpenProcess(uint desiredAccess,
        [MarshalAs(UnmanagedType.Bool)] bool inheritHandle, uint processId);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool QueryFullProcessImageNameW(SafeProcessHandle process, uint flags,
        [Out] char[] exeName, ref uint size);
}
