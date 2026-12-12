using System.Diagnostics;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text.Json;
using PiuLink.Rendezvous;

namespace PiuLink.Mac;

internal sealed record MacHostDevice(Guid Id, string Name, bool Enabled)
{
    public string DisplayName => string.IsNullOrWhiteSpace(Name) ? "未命名设备" : Name;
    public override string ToString() => $"{DisplayName} · {Id.ToString("D")[..8]}{(Enabled ? "" : "（已停用）")}";
}

internal sealed record MacHostDisplay(uint Id, int Width, int Height, bool Main, double X, double Y);
internal sealed record MacHostSession(Guid Id, string Address, int Width, int Height, int Fps, string Phase, uint? DisplayId = null);
internal sealed record MacHostSessionReply(bool Ok, MacHostSession? Session, string? Error,
    Guid? RetainedSessionId = null, bool? GuardianEnabled = null);
internal sealed record MacHostMicrophoneDevice(string Id, string Name);
internal sealed record MacHostMicrophoneStatus(bool Enabled, string? DeviceId, string? DeviceName, bool Active);
internal sealed record MacHostVirtualDisplay(uint Id, int Width, int Height, int Fps);
internal sealed record MacHostVirtualDisplayState(bool Ok, bool Available, MacHostVirtualDisplay[] Displays, string? Error,
    string? Reason = null);
internal sealed record MacHostTrustedDevice(string Fingerprint, string Name)
{
    public override string ToString() => $"{Name} · {Fingerprint[..16]}";
}

internal sealed record MacHostAccessSettings(bool Enabled, bool HasPassword, string HostFingerprint,
    MacHostTrustedDevice[]? TrustedDevices = null, string? CurrentPassword = null);
internal sealed record MacHostAccessApproval(Guid Id, string Name, string Address, string? Fingerprint, bool CanTrust);
internal sealed record MacHostInvitation(Guid Id, Guid HostId, string HostFingerprint, string[] Addresses,
    long ExpiresAtUnixSeconds, string? Secret, string? Mode, int? HttpPort = null)
{
    internal bool IsExternal => Mode == "p2p";
    internal bool IsActive => ExpiresAtUnixSeconds > DateTimeOffset.UtcNow.ToUnixTimeSeconds();
    public override string ToString() => Id.ToString("D");

    internal HostInvite CreateLink(string? address, string? owner = null)
    {
        if (!IsActive || Secret is not { } secret || (IsExternal
            ? owner is null || address is not null
            : owner is not null || !Addresses.Contains(address, StringComparer.Ordinal)))
            throw new IOException("邀请已过期或所选地址已不可用。");
        var room = owner is null ? Convert.ToHexString(RandomNumberGenerator.GetBytes(32)).ToLowerInvariant()
            : HostInvite.FromOwner(owner, HostId).Room;
        string hint = address ?? string.Empty;
        if (!IsExternal && HttpPort is int port and not (MacHostPortConfig.DefaultHttpPort or MacHostPortConfig.LegacyHttpPort))
            hint = MacHostPortConfig.FormatEndpoint(hint, port);
        var invite = new HostInvite(room, HostId, HostKey: HostFingerprint, AccessSecret: secret, LocalHints: hint);
        return HostInvite.Parse(invite.Link) ?? throw new IOException("主机无法生成有效的邀请链接。");
    }
}
internal sealed record MacHostInviteState(string[] Addresses, MacHostInvitation? Invitation);
internal sealed record MacHostApp(int Id, string Name, string? Path, bool Desktop)
{
    public override string ToString() => Desktop ? "桌面" : Name;
}

internal sealed class MacHostRuntime : IDisposable
{
    private const string PairedPrefix = "Client paired: ";
    private const string HostIdentityPrefix = "Host identity ";
    private const string DeviceReplyPrefix = "Device reply ";
    private const string SessionReplyPrefix = "Session reply ";
    private const string AppReplyPrefix = "App reply ";
    private const string AccessReplyPrefix = "Device access reply ";
    private const string InputAccessReplyPrefix = "Input access reply ";
    private const string GamepadStatusReplyPrefix = "Gamepad status reply ";
    private const string MicrophoneStatusReplyPrefix = "Microphone status reply ";
    private const string VirtualDisplaysReplyPrefix = "Virtual displays reply ";
    private const string InviteReplyPrefix = "Invite reply ";
    private const string FilePeersReplyPrefix = "File peers reply ";
    private const string FileTunnelReplyPrefix = "File tunnel reply ";
    private const string FileSendReplyPrefix = "File send reply ";
    private const string FileSendProgressPrefix = "File send progress ";
    private const string DiagnosticsReplyPrefix = "Diagnostics reply ";
    private const string AccessApprovalPrefix = "Device access approval ";
    private const string AccessApprovalEndedPrefix = "Device access approval ended ";
    private const long LogLimit = 1024 * 1024;
    private readonly object state = new();
    private readonly SemaphoreSlim lifecycle = new(1, 1);
    private static readonly JsonSerializerOptions ReplyJsonOptions = new(JsonSerializerDefaults.Web);
    private sealed record DeviceReply(bool Ok, MacHostDevice[]? Devices, string? Error);
    private sealed record AppReply(bool Ok, MacHostApp[]? Apps, string? Error);
    private sealed record AccessReply(bool Ok, MacHostAccessSettings? Settings, string? Error);
    private sealed record PasswordVerifyReply(bool Ok, string? Error);
    private sealed record InputAccessReply(bool Ok, bool? Allowed, string? Error);
    private sealed record GamepadStatusReply(bool Ok, bool? Authorized);
    private sealed record MicrophoneStatusReply(bool Ok, bool Enabled, string? DeviceId, string? DeviceName, bool Active);
    private sealed record InviteReply(bool Ok, string[]? Addresses, MacHostInvitation? Invitation, string? Error);
    internal sealed record FilePeer(string Id, string Name, bool TransferReady, bool DirectoryV1 = false);
    private sealed record FilePeersReply(bool Ok, FilePeer[]? Peers, string? Error);
    private sealed record FileTunnelReply(bool Ok, int? Port);
    private sealed record FileSendReply(bool Ok, string? Error);
    private sealed record DiagnosticsReply(bool Ok, Guid HostId, DiagnosticsListeners? Listeners, DiagnosticsFeatures? Features);
    private sealed record DiagnosticsListeners(int? Http, int? Https, int? Companion, int? FileTransfer);
    private sealed record DiagnosticsFeatures(bool? Discovery, bool? DeviceAccess, bool? Hevc, bool? InputAllowed);
    private sealed record FileProgress(long Sent, long Total);
    private sealed record FileSendRequest(Guid Id, IProgress<(long Sent, long Total)>? Progress,
        TaskCompletionSource<FileSendReply> Completion);
    private readonly string profile;
    private int httpPort;
    private Process? engine;
    private Guid? hostIdentity;
    private bool identityAnnounced;
    private bool ready;
    private bool stopping;
    private bool disposed;
    private string? lastError;
    private string? pairedAddress;
    private long pairingRevision;
    private long deviceAccessRevision;
    private Guid? adminRequestId;
    private string? adminReplyPrefix;
    private TaskCompletionSource<string>? adminReply;
    private FileSendRequest? fileSend;
    private MacHostAccessApproval? accessApproval;
    private long accessApprovalSince;

    internal MacHostRuntime() : this(Path.Combine(DesktopPlatform.Config, "Host")) { }

    internal MacHostRuntime(string profile)
    {
        this.profile = profile;
        httpPort = MacHostPortConfig.Read(profile);
    }

    internal int HttpPort { get { lock (state) return httpPort; } }

    internal async Task SaveHttpPortAsync(int? port, CancellationToken cancellationToken)
    {
        await lifecycle.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            ObjectDisposedException.ThrowIf(disposed, this);
            if (IsRunning) throw new InvalidOperationException("停止主机后才能更改串流端口。");
            MacHostPortConfig.Write(profile, port);
            lock (state) httpPort = port ?? MacHostPortConfig.DefaultHttpPort;
        }
        finally { lifecycle.Release(); }
    }

    private static string EngineDirectory => Path.Combine(DesktopPlatform.MacHelpers, "PiuLinkHost.app", "Contents", "MacOS");
    private static string EnginePath => Path.Combine(EngineDirectory, "PiuLinkHost");
    private static string CapturePath => Path.Combine(EngineDirectory, "PiuLinkCapture");
    private static string MicrophonePath => Path.Combine(EngineDirectory, "PiuLinkMicrophone");
    private static string VirtualDisplayPath => Path.Combine(EngineDirectory, "PiuLinkVirtualDisplay");
    internal bool CanListDisplays => OperatingSystem.IsMacOSVersionAtLeast(13) && File.Exists(CapturePath);
    internal bool CanShareClipboard => File.Exists(Path.Combine(EngineDirectory, "PiuLinkClipboard"));
    internal bool IsAvailable => CanListDisplays && File.Exists(EnginePath);
    internal bool IsRunning { get { lock (state) return ready; } }
    internal string? LastError { get { lock (state) return lastError; } }
    internal string? PairedAddress { get { lock (state) return pairedAddress; } }
    internal long PairingRevision { get { lock (state) return pairingRevision; } }
    internal long DeviceAccessRevision { get { lock (state) return deviceAccessRevision; } }
    internal MacHostAccessApproval? PendingAccessApproval
    {
        get
        {
            lock (state)
                return accessApproval is not null && Stopwatch.GetElapsedTime(accessApprovalSince) < TimeSpan.FromSeconds(25)
                    ? accessApproval : null;
        }
    }
    internal string LogPath => Path.Combine(DesktopPlatform.Logs, "Host", "host.log");
    internal static string FileInbox => Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Downloads", "PiuLink");

    internal async Task<MacHostLocalDiagnostics> CheckLocalDiagnosticsAsync(CancellationToken cancellationToken)
    {
        Process? process;
        Guid? trustedIdentity;
        bool running;
        int port;
        lock (state)
        {
            process = engine;
            running = ready && !stopping && process is not null;
            trustedIdentity = running ? hostIdentity : null;
            port = httpPort;
        }
        bool available = IsAvailable;
        var displayCheck = CheckDisplayDiagnosticsAsync(cancellationToken);
        var networkCheck = MacHostLocalProbe.CheckAsync(port, trustedIdentity, cancellationToken);
        var adminCheck = running && trustedIdentity is { } id && process is not null
            ? CheckDiagnosticsAdminAsync(process, id, port, cancellationToken)
            : Task.FromResult<DiagnosticsReply?>(null);
        await Task.WhenAll(displayCheck, networkCheck, adminCheck).ConfigureAwait(false);
        var connection = await networkCheck.ConfigureAwait(false);
        if (!running && connection == MacHostLocalConnection.Refused)
            connection = MacHostLocalConnection.NotRunning;
        var diagnostics = await adminCheck.ConfigureAwait(false);
        var displayDiagnostics = await displayCheck.ConfigureAwait(false);
        lock (state)
        {
            bool stillRunning = ready && !stopping && engine is not null;
            if (!ReferenceEquals(engine, process) || stillRunning != running || httpPort != port ||
                (stillRunning && hostIdentity != trustedIdentity))
                return new(MacHostLocalConnection.HostChanged, IsAvailable, stillRunning);
            return new(connection, available, running,
                AdminReady: running ? diagnostics is not null : null,
                ActiveDisplays: displayDiagnostics?.ActiveDisplays,
                FileTransferReady: diagnostics is null ? null : diagnostics.Listeners?.FileTransfer is not null,
                InputAllowed: diagnostics?.Features?.InputAllowed,
                Hevc: diagnostics?.Features?.Hevc,
                Discovery: diagnostics?.Features?.Discovery,
                CompanionReady: diagnostics is null ? null : diagnostics.Listeners?.Companion is not null,
                DeviceAccess: diagnostics?.Features?.DeviceAccess,
                ScreenCaptureAllowed: displayDiagnostics?.ScreenCaptureAllowed);
        }
    }

    private sealed record DisplayDiagnostics(int? ActiveDisplays, bool? ScreenCaptureAllowed);

    private async Task<DisplayDiagnostics?> CheckDisplayDiagnosticsAsync(CancellationToken cancellationToken)
    {
        if (!CanListDisplays) return null;
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        deadline.CancelAfter(TimeSpan.FromSeconds(3));
        try
        {
            string output = await ReadCaptureJsonAsync("--display-diagnostics", deadline.Token).ConfigureAwait(false);
            var result = JsonSerializer.Deserialize<DisplayDiagnostics>(output, ReplyJsonOptions);
            return result is { ActiveDisplays: >= 0, ScreenCaptureAllowed: not null } ? result : null;
        }
        catch (Exception error) when (!cancellationToken.IsCancellationRequested &&
            error is IOException or JsonException or InvalidOperationException or System.ComponentModel.Win32Exception or OperationCanceledException)
        {
            try
            {
                var displays = await ListDisplaysAsync(deadline.Token).ConfigureAwait(false);
                return new(displays.Count, null);
            }
            catch (Exception fallbackError) when (!cancellationToken.IsCancellationRequested &&
                fallbackError is IOException or InvalidOperationException or System.ComponentModel.Win32Exception or OperationCanceledException)
            { return null; }
        }
    }

    private async Task<DiagnosticsReply?> CheckDiagnosticsAdminAsync(Process process, Guid expectedIdentity, int port,
        CancellationToken cancellationToken)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        deadline.CancelAfter(TimeSpan.FromSeconds(3));
        try
        {
            var status = await RequestAdminAsync<DiagnosticsReply>(DiagnosticsReplyPrefix, request => $"diagnostics {request:D}",
                TimeSpan.FromSeconds(3), deadline.Token, process).ConfigureAwait(false);
            return status is { Ok: true, Listeners: { } ports, Features: not null } &&
                status.HostId == expectedIdentity && ports.Http == port && ports.Https == MacHostPortConfig.Https(port) &&
                ports.Companion is null or MacHostPortConfig.CompanionPort &&
                ports.FileTransfer is null or MacHostPortConfig.FileTransferPort
                ? status : null;
        }
        catch (Exception error) when (!cancellationToken.IsCancellationRequested &&
            error is IOException or InvalidOperationException or TimeoutException or OperationCanceledException)
        { return null; }
    }

    internal async Task<IReadOnlyList<MacHostDisplay>> ListDisplaysAsync(CancellationToken cancellationToken)
    {
        try
        {
            string output = await ReadCaptureJsonAsync("--list-displays", cancellationToken).ConfigureAwait(false);
            var displays = JsonSerializer.Deserialize<MacHostDisplay[]>(output, ReplyJsonOptions);
            if (displays is null || displays.Any(display => display is null || display.Id == 0 ||
                display.Width <= 0 || display.Height <= 0 || !double.IsFinite(display.X) || !double.IsFinite(display.Y)) ||
                displays.Select(display => display.Id).Distinct().Count() != displays.Length)
                throw new IOException("采集引擎返回了无效的屏幕列表。");
            return displays;
        }
        catch (JsonException error)
        {
            throw new IOException("无法读取采集引擎返回的屏幕列表。", error);
        }
    }

    private Task<string> ReadCaptureJsonAsync(string command, CancellationToken cancellationToken)
    {
        if (!CanListDisplays) throw new IOException("此安装包缺少 macOS 采集引擎。");
        return ReadHelperOutputAsync(CapturePath, command, cancellationToken);
    }

    internal async Task<bool> ReadScreenAccessAsync(bool prompt, CancellationToken cancellationToken)
    {
        string output = await ReadCaptureJsonAsync(prompt ? "--screen-access-request" : "--screen-access",
            cancellationToken).ConfigureAwait(false);
        return ParsePermission(output);
    }

    private static bool ParsePermission(string output) =>
        bool.TryParse(output.Trim(), out bool allowed) ? allowed
            : throw new IOException("主机组件未返回有效的权限状态。");

    private static async Task<string> ReadHelperOutputAsync(string path, string command, CancellationToken cancellationToken)
    {
        var start = new ProcessStartInfo(path)
        {
            WorkingDirectory = EngineDirectory,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
            ArgumentList = { command }
        };
        using var process = Process.Start(start) ?? throw new IOException("无法启动主机检测。");
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        deadline.CancelAfter(TimeSpan.FromSeconds(8));
        var output = process.StandardOutput.ReadToEndAsync(deadline.Token);
        var stderr = process.StandardError.ReadToEndAsync(deadline.Token);
        try
        {
            await Task.WhenAll(output, stderr, process.WaitForExitAsync(deadline.Token)).ConfigureAwait(false);
            if (process.ExitCode != 0) throw new IOException("主机组件检测失败：" + (await stderr.ConfigureAwait(false)).Trim());
            return await output.ConfigureAwait(false);
        }
        catch (OperationCanceledException error) when (!cancellationToken.IsCancellationRequested)
        {
            throw new IOException("主机组件检测超时。", error);
        }
        finally
        {
            if (!process.HasExited)
            {
                try { process.Kill(); }
                catch (InvalidOperationException) when (process.HasExited) { }
                await process.WaitForExitAsync().ConfigureAwait(false);
            }
        }
    }

    internal async Task StartAsync(uint? displayId, CancellationToken cancellationToken, bool shareClipboard = false,
        string? microphoneDeviceId = null, bool microphoneDefaultInput = false)
    {
        await lifecycle.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            ObjectDisposedException.ThrowIf(disposed, this);
            if (IsRunning) return;
            await StopProcessAsync().ConfigureAwait(false);
            if (!IsAvailable) throw new InvalidOperationException("此安装包缺少内置的 Rust 主机或采集引擎。");
            if (shareClipboard && !CanShareClipboard) throw new InvalidOperationException("此安装包缺少文字剪贴板组件。");
            int port = MacHostPortConfig.Read(profile);
            lock (state) httpPort = port;
            Directory.CreateDirectory(Path.GetDirectoryName(LogPath)!);
            File.WriteAllText(LogPath, string.Empty);
            var start = new ProcessStartInfo(EnginePath)
            {
                WorkingDirectory = EngineDirectory,
                RedirectStandardInput = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                UseShellExecute = false,
                ArgumentList =
                {
                    "--profile", profile, "--capture", CapturePath, "--bind", "::",
                    "--port", port.ToString(System.Globalization.CultureInfo.InvariantCulture), "--managed-ports",
                    "--name", Dns.GetHostName(),
                    "--file-inbox", FileInbox, "--session-guardian-default", "true"
                }
            };
            if (shareClipboard)
            {
                start.ArgumentList.Add("--clipboard");
                start.ArgumentList.Add("true");
            }
            if (displayId is { } selectedDisplay)
            {
                start.ArgumentList.Add("--display-id");
                start.ArgumentList.Add(selectedDisplay.ToString(System.Globalization.CultureInfo.InvariantCulture));
            }
            if (microphoneDeviceId is { } microphone)
            {
                if (!ValidMicrophoneId(microphone)) throw new ArgumentException("请选择兼容的虚拟麦克风。", nameof(microphoneDeviceId));
                start.ArgumentList.Add("--microphone-device");
                start.ArgumentList.Add(microphone);
                if (microphoneDefaultInput)
                {
                    start.ArgumentList.Add("--microphone-default-input");
                    start.ArgumentList.Add("true");
                }
            }
            if (File.Exists(VirtualDisplayPath))
            {
                start.ArgumentList.Add("--virtual-displays");
                start.ArgumentList.Add("true");
            }
            var started = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var process = new Process { StartInfo = start };
            process.OutputDataReceived += (_, output) => HandleOutput(process, output.Data, started);
            process.ErrorDataReceived += (_, output) => ObserveLog(process, output.Data);
            process.Exited += (_, _) =>
            {
                lock (state)
                {
                    if (engine != process || stopping) return;
                    ready = false;
                    hostIdentity = null;
                    pairedAddress = null;
                    accessApproval = null;
                    lastError = DescribeExit(process.ExitCode, port);
                    started.TrySetException(new InvalidOperationException(lastError));
                    adminReply?.TrySetException(new InvalidOperationException(lastError));
                    fileSend?.Completion.TrySetException(new IOException(lastError));
                }
            };
            try
            {
                if (!process.Start()) throw new InvalidOperationException("无法启动 Rust 主机。");
                lock (state)
                {
                    engine = process;
                    hostIdentity = null;
                    identityAnnounced = false;
                    lastError = null;
                }
                process.EnableRaisingEvents = true;
                process.BeginOutputReadLine();
                process.BeginErrorReadLine();
                await started.Task.WaitAsync(TimeSpan.FromSeconds(15), cancellationToken).ConfigureAwait(false);
                await RevokeUntrustedPairedDevicesLockedAsync(cancellationToken).ConfigureAwait(false);
            }
            catch (Exception error)
            {
                if (engine == process)
                    await StopProcessAsync().ConfigureAwait(false);
                else
                    process.Dispose();
                if (error is TimeoutException)
                    throw new InvalidOperationException("等待主机启动超时。请查看主机日志。", error);
                throw;
            }
        }
        finally { lifecycle.Release(); }
    }

    internal static string DescribeExit(int exitCode, int basePort = MacHostPortConfig.DefaultHttpPort)
    {
        // These startup statuses come from the Rust Host's RequiredListener.
        int? occupiedPort = exitCode switch
        {
            80 => basePort,
            81 => MacHostPortConfig.Https(basePort),
            82 => MacHostPortConfig.CompanionPort,
            _ => null,
        };
        return occupiedPort is { } port
            ? $"TCP 端口 {port} 已被占用。请退出占用该端口的串流主机（例如 Sunshine），再启动 PiuLink。"
            : $"主机进程已退出（退出码 {exitCode}）。请查看主机日志。";
    }

    internal async Task StopAsync(CancellationToken cancellationToken)
    {
        await lifecycle.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            if (IsRunning) await RevokeUntrustedPairedDevicesLockedAsync(cancellationToken).ConfigureAwait(false);
            await StopProcessAsync().ConfigureAwait(false);
            lock (state) lastError = null;
        }
        finally { lifecycle.Release(); }
    }

    internal Task<IReadOnlyList<MacHostDevice>> UpdateDevicesAsync(Guid? device, CancellationToken cancellationToken,
        bool? enabled = null) => RequestDevicesAsync(request => (device, enabled) switch
        {
            (null, null) => $"devices {request:D}",
            (Guid id, null) => $"unpair {request:D} {id:D}",
            (Guid id, bool access) => $"device-enabled {request:D} {id:D} {(access ? "true" : "false")}",
            _ => throw new ArgumentException("设备状态更改需要指定设备。", nameof(device))
        }, cancellationToken);

    internal Task<IReadOnlyList<MacHostDevice>> RevokeAllDevicesAsync(CancellationToken cancellationToken) =>
        RequestDevicesAsync(request => $"unpair-all {request:D}", cancellationToken);

    internal async Task RevokeUntrustedPairedDevicesAsync(CancellationToken cancellationToken)
    {
        if (!IsRunning) return;
        await lifecycle.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            await RevokeUntrustedPairedDevicesLockedAsync(cancellationToken).ConfigureAwait(false);
        }
        finally { lifecycle.Release(); }
    }

    private async Task RevokeUntrustedPairedDevicesLockedAsync(CancellationToken cancellationToken)
    {
        if (!IsRunning) return;
        var untrustedCerts = ReadUntrustedDeviceCertificates();
        if (untrustedCerts.Count == 0) return;
        var pairedIds = ReadMatchingPairedDeviceIds(untrustedCerts);
        foreach (var id in pairedIds)
        {
            if (!IsRunning || cancellationToken.IsCancellationRequested) break;
            try
            {
                await RequestDevicesLockedAsync(request => $"unpair {request:D} {id:D}", cancellationToken)
                    .ConfigureAwait(false);
            }
            catch (Exception error) when (error is IOException or InvalidOperationException or TimeoutException) { }
            catch (OperationCanceledException) when (cancellationToken.IsCancellationRequested) { break; }
        }
    }

    private HashSet<string> ReadUntrustedDeviceCertificates()
    {
        var result = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var path = Path.Combine(profile, "device-access.json");
        if (!File.Exists(path)) return result;
        try
        {
            using var doc = JsonDocument.Parse(File.ReadAllText(path));
            if (!doc.RootElement.TryGetProperty("devices", out var devices) || devices.ValueKind != JsonValueKind.Array)
                return result;
            var trusted = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var device in devices.EnumerateArray())
            {
                if (!device.TryGetProperty("certificate", out var certElement) || certElement.ValueKind != JsonValueKind.Array)
                    continue;
                var bytes = new byte[32];
                int index = 0;
                foreach (var item in certElement.EnumerateArray())
                {
                    if (index >= 32 || !item.TryGetByte(out var b)) { index = -1; break; }
                    bytes[index++] = b;
                }
                if (index != 32) continue;
                var hex = Convert.ToHexString(bytes);
                bool isTrusted = device.TryGetProperty("trusted", out var trustFlag) && trustFlag.ValueKind == JsonValueKind.True;
                if (isTrusted) trusted.Add(hex);
                else result.Add(hex);
            }
            result.ExceptWith(trusted);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException) { }
        return result;
    }

    private List<Guid> ReadMatchingPairedDeviceIds(HashSet<string> targetCertHashes)
    {
        var ids = new List<Guid>();
        var path = Path.Combine(profile, "state.json");
        if (!File.Exists(path)) return ids;
        try
        {
            using var doc = JsonDocument.Parse(File.ReadAllText(path));
            if (!doc.RootElement.TryGetProperty("root", out var root) ||
                !root.TryGetProperty("named_devices", out var named) ||
                named.ValueKind != JsonValueKind.Array)
                return ids;
            foreach (var entry in named.EnumerateArray())
            {
                if (!entry.TryGetProperty("uuid", out var uuidProp) || uuidProp.ValueKind != JsonValueKind.String ||
                    !Guid.TryParse(uuidProp.GetString(), out var deviceId) || deviceId == Guid.Empty)
                    continue;
                if (!entry.TryGetProperty("cert", out var certProp) || certProp.ValueKind != JsonValueKind.String ||
                    certProp.GetString() is not { } pem)
                    continue;
                if (TryHashPemCertificate(pem) is { } hash && targetCertHashes.Contains(hash))
                    ids.Add(deviceId);
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException) { }
        return ids;
    }

    private static string? TryHashPemCertificate(string pem)
    {
        const string begin = "-----BEGIN CERTIFICATE-----";
        const string end = "-----END CERTIFICATE-----";
        int start = pem.IndexOf(begin, StringComparison.Ordinal);
        int finish = pem.IndexOf(end, StringComparison.Ordinal);
        if (start < 0 || finish <= start) return null;
        var base64 = string.Concat(pem[(start + begin.Length)..finish].Where(c => !char.IsWhiteSpace(c)));
        try
        {
            var der = Convert.FromBase64String(base64);
            return Convert.ToHexString(SHA256.HashData(der));
        }
        catch (FormatException) { return null; }
    }

    private async Task<IReadOnlyList<MacHostDevice>> RequestDevicesAsync(Func<Guid, string> command,
        CancellationToken cancellationToken)
    {
        await lifecycle.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            return await RequestDevicesLockedAsync(command, cancellationToken).ConfigureAwait(false);
        }
        finally { lifecycle.Release(); }
    }

    private async Task<IReadOnlyList<MacHostDevice>> RequestDevicesLockedAsync(Func<Guid, string> command,
        CancellationToken cancellationToken)
    {
        try
        {
            var reply = await RequestAdminLockedAsync<DeviceReply>(DeviceReplyPrefix, command, TimeSpan.FromSeconds(12),
                cancellationToken).ConfigureAwait(false);
            if (!reply.Ok) throw new IOException(reply.Error switch
            {
                "bulk_revocation_pending" => "主机将停止，并在下次启动时继续撤销。",
                "bulk_revocation_unavailable" => "主机暂时无法保存本次撤销操作。",
                _ => reply.Error ?? "主机未接受设备管理请求。",
            });
            if (reply.Devices is not { } devices ||
                devices.Any(device => device is null || device.Id == Guid.Empty) ||
                devices.Select(device => device.Id).Distinct().Count() != devices.Length)
                throw new IOException("主机返回了无效的配对设备列表。");
            return devices;
        }
        catch (TimeoutException error)
        {
            throw new IOException("等待主机确认设备状态超时。请刷新列表。", error);
        }
    }

    internal Task<MacHostSessionReply> UpdateSessionAsync(Guid? session, CancellationToken cancellationToken) =>
        RequestSessionAsync(request => session is { } active ? $"disconnect-session {request:D} {active:D}" : $"session {request:D}",
            TimeSpan.FromSeconds(session.HasValue ? 12 : 3), cancellationToken);

    internal Task<MacHostSessionReply> ReleaseRetainedSessionAsync(Guid sessionId, CancellationToken cancellationToken)
    {
        if (sessionId == Guid.Empty) throw new ArgumentException("缺少可恢复会话 ID。", nameof(sessionId));
        return RequestSessionAsync(request => $"release-session {request:D} {sessionId:D}",
            TimeSpan.FromSeconds(3), cancellationToken);
    }

    internal Task<MacHostSessionReply> SetSessionGuardianAsync(bool enabled, CancellationToken cancellationToken) =>
        RequestSessionAsync(request => $"session-guardian {request:D} {(enabled ? "true" : "false")}",
            TimeSpan.FromSeconds(3), cancellationToken);

    internal Task<MacHostSessionReply> SwitchSessionDisplayAsync(Guid sessionId, uint displayId, CancellationToken cancellationToken)
    {
        if (sessionId == Guid.Empty || displayId == 0) throw new ArgumentException("请选择活动串流和可用屏幕。");
        return RequestSessionAsync(request => FormattableString.Invariant($"switch-display {request:D} {sessionId:D} {displayId}"),
            TimeSpan.FromSeconds(12), cancellationToken);
    }

    private async Task<MacHostSessionReply> RequestSessionAsync(Func<Guid, string> command, TimeSpan timeout,
        CancellationToken cancellationToken)
    {
        try
        {
            var reply = await RequestAdminAsync<MacHostSessionReply>(SessionReplyPrefix, command, timeout, cancellationToken)
                .ConfigureAwait(false);
            if (reply.RetainedSessionId == Guid.Empty || (reply.RetainedSessionId.HasValue && reply.Session is not null) ||
                reply.Session is { } snapshot &&
                (snapshot.Id == Guid.Empty || !IPAddress.TryParse(snapshot.Address, out _) ||
                 snapshot.Width <= 0 || snapshot.Height <= 0 || snapshot.Fps <= 0 ||
                 snapshot.Phase is not ("starting" or "streaming") || snapshot.DisplayId == 0))
                throw new IOException("主机返回了无效的串流会话状态。");
            return reply;
        }
        catch (TimeoutException error)
        {
            throw new IOException("主机没有及时返回串流会话状态。", error);
        }
    }

    internal Task<IReadOnlyList<MacHostApp>> ListAppsAsync(CancellationToken cancellationToken) =>
        UpdateAppsAsync(request => $"apps {request:D}", cancellationToken);

    internal Task<IReadOnlyList<MacHostApp>> PublishAppAsync(string name, string path, CancellationToken cancellationToken) =>
        UpdateAppsAsync(request => $"publish-app {request:D} " +
            JsonSerializer.Serialize(new { name, path }, ReplyJsonOptions), cancellationToken);

    internal Task<IReadOnlyList<MacHostApp>> UnpublishAppAsync(int id, CancellationToken cancellationToken)
    {
        if (id <= 1) throw new ArgumentException("桌面不能取消发布。", nameof(id));
        return UpdateAppsAsync(request => FormattableString.Invariant($"unpublish-app {request:D} {id}"), cancellationToken);
    }

    internal Task<MacHostAccessSettings> ReadDeviceAccessAsync(CancellationToken cancellationToken) =>
        UpdateDeviceAccessAsync(request => $"device-access {request:D}", cancellationToken);

    internal async Task<string> RevealDeviceAccessPasswordAsync(CancellationToken token)
    {
        var access = await UpdateDeviceAccessAsync(request => $"device-access-reveal-password {request:D}", token, includePassword: true);
        return access.CurrentPassword is { Length: > 0 and <= 128 } password ? password
            : throw new IOException("主机没有可查看的连接密码。历史密码可通过重新设置更新。");
    }

    internal async Task<MacHostAccessSettings> SaveDeviceAccessAsync(bool enabled, string? password, CancellationToken cancellationToken)
    {
        var settings = await UpdateDeviceAccessAsync(request => $"device-access-set {request:D} " +
            JsonSerializer.Serialize(new { enabled, password }, ReplyJsonOptions), cancellationToken).ConfigureAwait(false);
        lock (state) ++deviceAccessRevision;
        return settings;
    }

    internal async Task VerifyDeviceAccessPasswordAsync(string password, CancellationToken cancellationToken)
    {
        PasswordVerifyReply reply;
        try
        {
            reply = await RequestAdminAsync<PasswordVerifyReply>(AccessReplyPrefix,
                request => $"device-access-verify-password {request:D} " +
                    JsonSerializer.Serialize(new { password }, ReplyJsonOptions),
                TimeSpan.FromSeconds(8), cancellationToken).ConfigureAwait(false);
        }
        catch (TimeoutException error)
        {
            throw new IOException("主机没有及时验证连接密码。", error);
        }
        if (!reply.Ok) throw new IOException(reply.Error ?? "连接密码不正确，请重试。");
    }

    internal Task<MacHostAccessSettings> DecideDeviceAccessAsync(Guid approval, string decision, CancellationToken cancellationToken)
    {
        if (decision is not ("once" or "trust" or "deny")) throw new ArgumentException("无效的授权决定。", nameof(decision));
        return UpdateDeviceAccessAsync(request =>
        {
            if (PendingAccessApproval is not { } pending || pending.Id != approval || (decision == "trust" && !pending.CanTrust))
                throw new IOException("该授权请求已结束或不可用。");
            return $"device-access-decide {request:D} {approval:D} {decision}";
        }, cancellationToken);
    }

    internal Task<MacHostAccessSettings> RevokeDeviceTrustAsync(string fingerprint, CancellationToken cancellationToken)
    {
        if (!IsFingerprint(fingerprint))
            throw new ArgumentException("无效的设备标识。", nameof(fingerprint));
        return UpdateDeviceAccessAsync(request => $"device-access-revoke-trust {request:D} {fingerprint.ToUpperInvariant()}",
            cancellationToken);
    }

    private async Task<MacHostAccessSettings> UpdateDeviceAccessAsync(Func<Guid, string> command, CancellationToken cancellationToken, bool includePassword = false)
    {
        AccessReply reply;
        try
        {
            reply = await RequestAdminAsync<AccessReply>(AccessReplyPrefix, command, TimeSpan.FromSeconds(8), cancellationToken)
                .ConfigureAwait(false);
        }
        catch (TimeoutException error)
        {
            throw new IOException("主机没有及时返回设备授权状态。", error);
        }
        if (!reply.Ok) throw new IOException(reply.Error ?? "主机未接受设备授权操作。");
        if (reply.Settings is not { } settings || !IsFingerprint(settings.HostFingerprint))
            throw new IOException("主机返回了无效的设备授权状态。");
        if (settings.TrustedDevices is { } trusted &&
            (trusted.Length > 128 ||
             trusted.Any(device => device is null || !IsFingerprint(device.Fingerprint) ||
                 string.IsNullOrWhiteSpace(device.Name) || device.Name.Length > 80 || device.Name.Any(char.IsControl)) ||
             trusted.Select(device => device.Fingerprint).Distinct(StringComparer.OrdinalIgnoreCase).Count() != trusted.Length))
            throw new IOException("主机返回了无效的受信设备列表。");
        return includePassword ? settings : settings with { CurrentPassword = null };
    }

    private static bool IsFingerprint(string? value) => value is { Length: 64 } && value.All(Uri.IsHexDigit);

    internal async Task<IReadOnlyList<FilePeer>> ListFilePeersAsync(CancellationToken cancellationToken)
    {
        var reply = await RequestAdminAsync<FilePeersReply>(FilePeersReplyPrefix, request => $"file-peers {request:D}",
            TimeSpan.FromSeconds(5), cancellationToken).ConfigureAwait(false);
        if (!reply.Ok) throw FileTransferError(reply.Error);
        if (reply.Peers is not { } peers ||
            peers.Any(peer => peer is null || !IsFingerprint(peer.Id) || string.IsNullOrWhiteSpace(peer.Name) ||
                peer.Name.Any(char.IsControl)) ||
            peers.Select(peer => peer.Id).Distinct(StringComparer.OrdinalIgnoreCase).Count() != peers.Length)
            throw new IOException("主机返回了无效的收件设备列表。");
        return peers;
    }

    internal async Task SendFileAsync(string peerId, string absolutePath, IProgress<(long Sent, long Total)>? progress,
        CancellationToken cancellationToken, bool directory = false)
    {
        if (!IsFingerprint(peerId) || !Path.IsPathFullyQualified(absolutePath))
            throw new ArgumentException("请选择有效的收件设备和本机文件。");
        var request = new FileSendRequest(Guid.NewGuid(), progress,
            new TaskCompletionSource<FileSendReply>(TaskCreationOptions.RunContinuationsAsynchronously));
        Process process;
        await lifecycle.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            lock (state)
            {
                process = engine is not null && ready ? engine : throw new IOException("主机未运行。");
                if (fileSend != null) throw new IOException("主机正在发送另一个文件。");
                fileSend = request;
            }
            try
            {
                string body = directory
                    ? JsonSerializer.Serialize(new { peerId, path = absolutePath, directory = true }, ReplyJsonOptions)
                    : JsonSerializer.Serialize(new { peerId, path = absolutePath }, ReplyJsonOptions);
                // Once queued, always finish writing the complete command line before sending its cancellation.
                await process.StandardInput.WriteLineAsync($"file-send {request.Id:D} {body}").ConfigureAwait(false);
            }
            catch
            {
                lock (state) fileSend = null;
                throw;
            }
        }
        finally { lifecycle.Release(); }

        try
        {
            var reply = await request.Completion.Task.WaitAsync(cancellationToken).ConfigureAwait(false);
            if (!reply.Ok) throw FileTransferError(reply.Error);
        }
        catch (OperationCanceledException) when (cancellationToken.IsCancellationRequested)
        {
            await CancelFileSendAsync(process, request).ConfigureAwait(false);
            if (request.Completion.Task.IsCompletedSuccessfully && request.Completion.Task.Result.Ok) return;
            throw;
        }
        finally
        {
            lock (state)
                if (fileSend == request) fileSend = null;
        }
    }

    private async Task CancelFileSendAsync(Process process, FileSendRequest request)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(3));
        try
        {
            await lifecycle.WaitAsync(timeout.Token).ConfigureAwait(false);
            try
            {
                lock (state)
                    if (engine != process || !ready || request.Completion.Task.IsCompleted) return;
                await process.StandardInput.WriteLineAsync($"file-send-cancel {request.Id:D}".AsMemory(), timeout.Token)
                    .ConfigureAwait(false);
            }
            finally { lifecycle.Release(); }
            await request.Completion.Task.WaitAsync(timeout.Token).ConfigureAwait(false);
        }
        catch (IOException) { }
        catch (OperationCanceledException) when (timeout.IsCancellationRequested) { }
    }

    private static IOException FileTransferError(string? code) => new(code switch
    {
        "peer_unavailable" or "not_paired" => "收件设备当前没有文件传输授权。请在对方打开 PiuLink 后刷新。",
        "transfer_busy" => "主机正在发送另一个文件。",
        "transfer_unavailable" => "主机文件服务未启动。请查看主机日志。",
        "peer_unreachable" => "暂时没有收件设备的局域网地址。请在对方打开 PiuLink 后刷新。",
        "directory_unsupported" => "此收件设备尚未开放文件夹接收。请在对方打开 PiuLink 后刷新。",
        "folder_prepare_failed" => "无法准备所选文件夹。请检查文件夹可读取且不超过接收端限制。",
        "invalid_request" or "invalid_file" => "无法读取所选文件，请检查文件是否存在且不超过 2 GiB。",
        "cancelled" => "发送已停止。",
        _ => "对方未确认保存。请检查接收设备和网络。"
    });

    internal async Task<bool> ReadInputAccessAsync(bool prompt, CancellationToken cancellationToken)
    {
        if (!IsRunning)
        {
            string output = await ReadHelperOutputAsync(EnginePath, prompt ? "--input-access-request" : "--input-access",
                cancellationToken).ConfigureAwait(false);
            return ParsePermission(output);
        }
        string command = prompt ? "input-access-request" : "input-access";
        InputAccessReply reply;
        try
        {
            reply = await RequestAdminAsync<InputAccessReply>(InputAccessReplyPrefix, request => $"{command} {request:D}",
                TimeSpan.FromSeconds(5), cancellationToken).ConfigureAwait(false);
        }
        catch (TimeoutException error)
        {
            throw new IOException("主机没有及时返回辅助功能授权状态。", error);
        }
        if (!reply.Ok || reply.Allowed is not { } allowed)
            throw new IOException(reply.Error ?? "主机未返回有效的辅助功能授权状态。");
        return allowed;
    }

    internal async Task<bool> ReadGamepadSupportAsync(CancellationToken cancellationToken)
    {
        var reply = await RequestAdminAsync<GamepadStatusReply>(GamepadStatusReplyPrefix,
            request => $"gamepad-status {request:D}", TimeSpan.FromSeconds(4), cancellationToken).ConfigureAwait(false);
        if (!reply.Ok || reply.Authorized is not { } authorized)
            throw new IOException("主机未返回有效的手柄授权状态。");
        return authorized;
    }

    private static bool ValidMicrophoneId(string? value) =>
        value is { Length: > 0 and <= 128 } && value.All(character => char.IsAsciiLetterOrDigit(character) || character is '_' or '-');

    private static bool ValidMicrophoneName(string? value) =>
        value is { Length: > 0 and <= 128 } && !string.IsNullOrWhiteSpace(value) && !value.Any(char.IsControl);

    internal async Task<IReadOnlyList<MacHostMicrophoneDevice>> ListMicrophonesAsync(CancellationToken cancellationToken)
    {
        if (!File.Exists(MicrophonePath)) throw new IOException("此安装包缺少虚拟麦克风查询组件。");
        var start = new ProcessStartInfo(MicrophonePath)
        {
            WorkingDirectory = EngineDirectory,
            UseShellExecute = false,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            ArgumentList = { "--list" }
        };
        using var process = Process.Start(start) ?? throw new IOException("无法启动虚拟麦克风查询组件。");
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        deadline.CancelAfter(TimeSpan.FromSeconds(4));
        try
        {
            var output = process.StandardOutput.ReadToEndAsync(deadline.Token);
            var stderr = process.StandardError.ReadToEndAsync(deadline.Token);
            await Task.WhenAll(output, stderr, process.WaitForExitAsync(deadline.Token)).ConfigureAwait(false);
            if (process.ExitCode != 0) throw new IOException("无法枚举可用的虚拟麦克风。");
            var devices = JsonSerializer.Deserialize<MacHostMicrophoneDevice[]>(await output.ConfigureAwait(false), ReplyJsonOptions);
            if (devices == null || devices.Length > 16 ||
                devices.Any(device => device is null || !ValidMicrophoneId(device.Id) || !ValidMicrophoneName(device.Name)) ||
                devices.Select(device => device.Id).Distinct(StringComparer.Ordinal).Count() != devices.Length)
                throw new IOException("虚拟麦克风组件返回了无效的设备列表。");
            return devices;
        }
        catch (JsonException error)
        {
            throw new IOException("无法读取虚拟麦克风设备列表。", error);
        }
        finally
        {
            if (!process.HasExited)
            {
                try { process.Kill(); }
                catch (InvalidOperationException) when (process.HasExited) { }
                await process.WaitForExitAsync().ConfigureAwait(false);
            }
        }
    }

    internal async Task<MacHostMicrophoneStatus> ReadMicrophoneStatusAsync(CancellationToken cancellationToken)
    {
        var reply = await RequestAdminAsync<MicrophoneStatusReply>(MicrophoneStatusReplyPrefix,
            request => $"microphone-status {request:D}", TimeSpan.FromSeconds(4), cancellationToken).ConfigureAwait(false);
        if (!reply.Ok || (reply.Enabled
            ? !ValidMicrophoneId(reply.DeviceId) || !ValidMicrophoneName(reply.DeviceName)
            : reply.Active || reply.DeviceId != null || reply.DeviceName != null))
            throw new IOException("主机未返回有效的麦克风状态。");
        return new MacHostMicrophoneStatus(reply.Enabled, reply.DeviceId, reply.DeviceName, reply.Active);
    }

    internal Task<MacHostVirtualDisplayState> ListVirtualDisplaysAsync(CancellationToken cancellationToken) =>
        RequestVirtualDisplaysAsync(request => $"virtual-list {request:D}", cancellationToken);

    internal Task<MacHostVirtualDisplayState> CreateVirtualDisplayAsync(int width, int height, int fps,
        CancellationToken cancellationToken)
    {
        if (width is < 320 or > 3840 || height is < 240 or > 2160 || width % 2 != 0 || height % 2 != 0 ||
            fps is < 24 or > 240)
            throw new ArgumentException("请选择支持的虚拟显示器模式。");
        return RequestVirtualDisplaysAsync(request =>
            FormattableString.Invariant($"virtual-create {request:D} {width} {height} {fps}"), cancellationToken);
    }

    internal Task<MacHostVirtualDisplayState> RemoveVirtualDisplayAsync(uint id, CancellationToken cancellationToken)
    {
        if (id == 0) throw new ArgumentException("请选择有效的虚拟显示器。", nameof(id));
        return RequestVirtualDisplaysAsync(request => FormattableString.Invariant($"virtual-remove {request:D} {id}"),
            cancellationToken);
    }

    private async Task<MacHostVirtualDisplayState> RequestVirtualDisplaysAsync(Func<Guid, string> command,
        CancellationToken cancellationToken)
    {
        var reply = await RequestAdminAsync<MacHostVirtualDisplayState>(VirtualDisplaysReplyPrefix, command,
            TimeSpan.FromSeconds(9), cancellationToken).ConfigureAwait(false);
        if (reply.Displays is not { Length: <= 4 } screens ||
            screens.Any(screen => screen is null || screen.Id == 0 || screen.Width is < 320 or > 3840 ||
                screen.Height is < 240 or > 2160 || screen.Fps is < 24 or > 120) ||
            screens.Select(screen => screen.Id).Distinct().Count() != screens.Length)
            throw new IOException("主机返回了无效的虚拟显示器列表。");
        return reply;
    }

    internal async Task<int> OpenFileTunnelAsync(Guid inviteId, string peerFingerprint, Guid routeId,
        CancellationToken cancellationToken)
    {
        var reply = await FileTunnelCommandAsync("file-tunnel-open", inviteId, peerFingerprint, routeId,
            null, cancellationToken).ConfigureAwait(false);
        if (reply.Port is { } port && port is >= 1024 and <= 65535) return port;
        throw new IOException("主机返回了无效的文件接收端口。");
    }

    internal Task RegisterFileTunnelAsync(Guid inviteId, string peerFingerprint, Guid routeId, int port,
        CancellationToken cancellationToken) =>
        FileTunnelCommandAsync("file-tunnel-register", inviteId, peerFingerprint, routeId, port, cancellationToken);

    internal Task RemoveFileTunnelAsync(Guid inviteId, string peerFingerprint, Guid routeId,
        CancellationToken cancellationToken) =>
        FileTunnelCommandAsync("file-tunnel-remove", inviteId, peerFingerprint, routeId, null, cancellationToken);

    private async Task<FileTunnelReply> FileTunnelCommandAsync(string command, Guid inviteId, string peerFingerprint,
        Guid routeId, int? port, CancellationToken cancellationToken)
    {
        if (inviteId == Guid.Empty || routeId == Guid.Empty || peerFingerprint.Length != 64 ||
            !peerFingerprint.All(char.IsAsciiHexDigitLower) || port is < 1024 or > 65535)
            throw new ArgumentException("邀请文件路由无效。");
        var payload = port is { } reversePort
            ? JsonSerializer.Serialize(new { inviteId, peerFingerprint, routeId, port = reversePort })
            : JsonSerializer.Serialize(new { inviteId, peerFingerprint, routeId });
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        deadline.CancelAfter(TimeSpan.FromSeconds(3));
        var reply = await RequestAdminAsync<FileTunnelReply>(FileTunnelReplyPrefix,
            request => $"{command} {request:D} {payload}", TimeSpan.FromSeconds(3), deadline.Token).ConfigureAwait(false);
        if (!reply.Ok) throw new IOException("主机未接受邀请文件路由。");
        return reply;
    }

    internal Task<MacHostInviteState> ListInvitesAsync(CancellationToken cancellationToken) =>
        UpdateInvitesAsync(request => $"invite-list {request:D}", false, cancellationToken);

    internal async Task<MacHostInviteState> CreateInviteAsync(string address, CancellationToken cancellationToken)
    {
        if (!IsDirectInviteAddress(address)) throw new ArgumentException("无效的邀请直连地址。", nameof(address));
        var state = await UpdateInvitesAsync(request => $"invite-create {request:D} {address}", true, cancellationToken)
            .ConfigureAwait(false);
        if (state.Invitation is not { IsExternal: false } invitation || invitation.Addresses[0] != address)
            throw new IOException("主机未返回所选地址的新邀请。");
        return state;
    }

    internal async Task<MacHostInviteState> CreateExternalInviteAsync(CancellationToken cancellationToken)
    {
        var state = await UpdateInvitesAsync(request => $"invite-create {request:D} p2p", true, cancellationToken)
            .ConfigureAwait(false);
        if (state.Invitation is not { IsExternal: true }) throw new IOException("主机未返回外部 P2P 邀请。");
        return state;
    }

    internal async Task<MacHostInviteState> RevokeInviteAsync(Guid invitation, CancellationToken cancellationToken)
    {
        if (invitation == Guid.Empty) throw new ArgumentException("无效的邀请标识。", nameof(invitation));
        var state = await UpdateInvitesAsync(request => $"invite-revoke {request:D} {invitation:D}", false, cancellationToken)
            .ConfigureAwait(false);
        if (state.Invitation is not null)
            throw new IOException("主机未确认邀请已撤销。");
        return state;
    }

    internal static bool IsDirectInviteAddress(string? value)
    {
        if (!IPAddress.TryParse(value, out var address) || address.AddressFamily != AddressFamily.InterNetwork ||
            address.ToString() != value || !HostInvite.IsCandidate(address)) return false;
        var bytes = address.GetAddressBytes();
        return bytes[0] == 10 || (bytes[0] == 172 && bytes[1] is >= 16 and <= 31) ||
            (bytes[0] == 192 && bytes[1] == 168) || (bytes[0] == 100 && bytes[1] is >= 64 and <= 127);
    }

    private async Task<MacHostInviteState> UpdateInvitesAsync(Func<Guid, string> command, bool includeSecret,
        CancellationToken cancellationToken)
    {
        InviteReply reply;
        try
        {
            reply = await RequestAdminAsync<InviteReply>(InviteReplyPrefix, command, TimeSpan.FromSeconds(8), cancellationToken)
                .ConfigureAwait(false);
        }
        catch (TimeoutException error)
        {
            throw new IOException("主机没有及时返回邀请状态。", error);
        }
        if (!reply.Ok) throw new IOException(reply.Error ?? "主机未接受邀请操作。");
        int port = HttpPort;
        if (reply.Addresses is not { } addresses || addresses.Any(value => !IsDirectInviteAddress(value)) ||
            (reply.Invitation is { } invite &&
            (invite.Id == Guid.Empty || invite.HostId == Guid.Empty || !IsFingerprint(invite.HostFingerprint) ||
             invite.HostFingerprint != invite.HostFingerprint.ToUpperInvariant() ||
             invite.ExpiresAtUnixSeconds is <= 0 or > 253402300799 ||
             invite.Mode is not (null or "direct" or "p2p") ||
             (invite.HttpPort is { } advertised ? advertised != port :
                 port is not (MacHostPortConfig.DefaultHttpPort or MacHostPortConfig.LegacyHttpPort)) ||
             (invite.IsExternal ? invite.Addresses is not { Length: 0 }
                 : invite.Addresses is not { Length: 1 } || !IsDirectInviteAddress(invite.Addresses[0])) ||
             (includeSecret ? !IsFingerprint(invite.Secret) || invite.Secret != invite.Secret?.ToUpperInvariant() : invite.Secret is not null))))
            throw new IOException("主机返回了无效的邀请状态。");
        return new MacHostInviteState(addresses, reply.Invitation);
    }

    private async Task<IReadOnlyList<MacHostApp>> UpdateAppsAsync(Func<Guid, string> command, CancellationToken cancellationToken)
    {
        AppReply reply;
        try
        {
            reply = await RequestAdminAsync<AppReply>(AppReplyPrefix, command, TimeSpan.FromSeconds(8), cancellationToken)
                .ConfigureAwait(false);
        }
        catch (TimeoutException error)
        {
            throw new IOException("主机没有及时回复应用管理请求。", error);
        }
        if (!reply.Ok) throw new IOException(reply.Error ?? "主机未接受应用管理请求。");
        if (reply.Apps is not { } apps ||
            apps.Any(app => app is null || app.Id < 1 || string.IsNullOrWhiteSpace(app.Name) ||
                (app.Desktop ? app.Id != 1 || app.Path is not null : app.Id == 1 || app.Path is null ||
                 !Path.IsPathFullyQualified(app.Path) || !app.Path.EndsWith(".app", StringComparison.OrdinalIgnoreCase))) ||
            !apps.Any(app => app.Desktop) || apps.Select(app => app.Id).Distinct().Count() != apps.Length)
            throw new IOException("主机返回了无效的发布应用列表。");
        return apps;
    }

    private async Task<T> RequestAdminAsync<T>(string prefix, Func<Guid, string> createCommand, TimeSpan timeout,
        CancellationToken cancellationToken, Process? expectedProcess = null) where T : class
    {
        await lifecycle.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            return await RequestAdminLockedAsync<T>(prefix, createCommand, timeout, cancellationToken, expectedProcess)
                .ConfigureAwait(false);
        }
        finally { lifecycle.Release(); }
    }

    private async Task<T> RequestAdminLockedAsync<T>(string prefix, Func<Guid, string> createCommand, TimeSpan timeout,
        CancellationToken cancellationToken, Process? expectedProcess = null) where T : class
    {
        var request = Guid.NewGuid();
        var completion = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
        Process process;
        lock (state)
        {
            process = engine is not null && ready ? engine : throw new InvalidOperationException("主机未运行。");
            if (expectedProcess is not null && !ReferenceEquals(process, expectedProcess))
                throw new InvalidOperationException("主机进程已更换。");
            adminRequestId = request;
            adminReplyPrefix = prefix;
            adminReply = completion;
        }
        try
        {
            await process.StandardInput.WriteLineAsync(createCommand(request).AsMemory(), cancellationToken).ConfigureAwait(false);
            string json = await completion.Task.WaitAsync(timeout, cancellationToken).ConfigureAwait(false);
            return JsonSerializer.Deserialize<T>(json, ReplyJsonOptions) ?? throw new JsonException();
        }
        catch (JsonException error)
        {
            throw new IOException("无法读取主机返回的管理结果。", error);
        }
        finally
        {
            lock (state)
            {
                adminRequestId = null;
                adminReplyPrefix = null;
                adminReply = null;
            }
        }
    }

    private void HandleOutput(Process process, string? line, TaskCompletionSource started)
    {
        if (line is null) return;
        if (line.StartsWith(FileSendReplyPrefix, StringComparison.Ordinal))
        {
            HandleFileSendOutput(process, line, FileSendReplyPrefix);
            return;
        }
        if (line.StartsWith(FileSendProgressPrefix, StringComparison.Ordinal))
        {
            HandleFileSendOutput(process, line, FileSendProgressPrefix);
            return;
        }
        lock (state)
        {
            if (engine != process || stopping) return;
            if (line.StartsWith(HostIdentityPrefix, StringComparison.Ordinal))
            {
                if (!ready && !identityAnnounced)
                {
                    identityAnnounced = true;
                    if (line.Length == HostIdentityPrefix.Length + 36 &&
                        Guid.TryParseExact(line.AsSpan(HostIdentityPrefix.Length), "D", out var id) && id != Guid.Empty)
                        hostIdentity = id;
                }
                return;
            }
            if (line.StartsWith("Host ready: ", StringComparison.Ordinal))
            {
                ready = true;
                started.TrySetResult();
            }
            else if (line.StartsWith(PairedPrefix, StringComparison.Ordinal))
            {
                if (IPAddress.TryParse(line[PairedPrefix.Length..], out var address))
                {
                    pairedAddress = address.ToString();
                    ++pairingRevision;
                }
                return;
            }
            else if (line.StartsWith(AccessApprovalEndedPrefix, StringComparison.Ordinal))
            {
                if (Guid.TryParseExact(line.AsSpan(AccessApprovalEndedPrefix.Length), "D", out var approval) &&
                    accessApproval?.Id == approval)
                    accessApproval = null;
                return;
            }
            else if (line.StartsWith(AccessApprovalPrefix, StringComparison.Ordinal))
            {
                try
                {
                    var approval = JsonSerializer.Deserialize<MacHostAccessApproval>(line[AccessApprovalPrefix.Length..], ReplyJsonOptions);
                    if (approval is { Id: var id, Name.Length: > 0 and <= 160 } && id != Guid.Empty &&
                        !approval.Name.Any(char.IsControl) && IPAddress.TryParse(approval.Address, out _) &&
                        (approval.Fingerprint is null ? !approval.CanTrust : IsFingerprint(approval.Fingerprint)))
                    {
                        accessApproval = approval;
                        accessApprovalSince = Stopwatch.GetTimestamp();
                    }
                }
                catch (JsonException) { }
                return;
            }
            else if (line.StartsWith(DeviceReplyPrefix, StringComparison.Ordinal) ||
                line.StartsWith(SessionReplyPrefix, StringComparison.Ordinal) ||
                line.StartsWith(AppReplyPrefix, StringComparison.Ordinal) ||
                line.StartsWith(AccessReplyPrefix, StringComparison.Ordinal) ||
                line.StartsWith(InputAccessReplyPrefix, StringComparison.Ordinal) ||
                line.StartsWith(GamepadStatusReplyPrefix, StringComparison.Ordinal) ||
                line.StartsWith(MicrophoneStatusReplyPrefix, StringComparison.Ordinal) ||
                line.StartsWith(VirtualDisplaysReplyPrefix, StringComparison.Ordinal) ||
                line.StartsWith(FilePeersReplyPrefix, StringComparison.Ordinal) ||
                line.StartsWith(FileTunnelReplyPrefix, StringComparison.Ordinal) ||
                line.StartsWith(DiagnosticsReplyPrefix, StringComparison.Ordinal) ||
                line.StartsWith(InviteReplyPrefix, StringComparison.Ordinal))
            {
                if (adminReplyPrefix is { } prefix && line.StartsWith(prefix, StringComparison.Ordinal))
                {
                    int space = line.IndexOf(' ', prefix.Length);
                    if (space > prefix.Length &&
                        Guid.TryParseExact(line.AsSpan(prefix.Length, space - prefix.Length), "D", out var request) &&
                        request == adminRequestId)
                        adminReply?.TrySetResult(line[(space + 1)..]);
                }
                return;
            }
            AppendLog(line);
        }
    }

    private void HandleFileSendOutput(Process process, string line, string prefix)
    {
        int space = line.IndexOf(' ', prefix.Length);
        if (space < 0 || !Guid.TryParseExact(line.AsSpan(prefix.Length, space - prefix.Length), "D", out var id)) return;
        FileSendRequest request;
        lock (state)
        {
            if (engine != process || stopping || fileSend is not { } pending || pending.Id != id) return;
            request = pending;
        }
        try
        {
            string json = line[(space + 1)..];
            if (prefix == FileSendReplyPrefix)
            {
                var reply = JsonSerializer.Deserialize<FileSendReply>(json, ReplyJsonOptions) ?? throw new JsonException();
                request.Completion.TrySetResult(reply);
            }
            else if (JsonSerializer.Deserialize<FileProgress>(json, ReplyJsonOptions) is { } bytes &&
                bytes.Sent >= 0 && bytes.Sent <= bytes.Total && bytes.Total <= 2_147_483_648)
                request.Progress?.Report((bytes.Sent, bytes.Total));
        }
        catch (JsonException error)
        {
            if (prefix == FileSendReplyPrefix)
                request.Completion.TrySetException(new IOException("主机返回了无效的文件发送结果。", error));
        }
    }

    private void ObserveLog(Process process, string? line)
    {
        if (line is null) return;
        lock (state)
        {
            if (engine == process) AppendLog(line);
        }
    }

    private void AppendLog(string line)
    {
        try
        {
            if (File.Exists(LogPath) && new FileInfo(LogPath).Length < LogLimit)
                File.AppendAllText(LogPath, line + Environment.NewLine);
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }

    private async Task StopProcessAsync()
    {
        Process? process;
        lock (state)
        {
            process = engine;
            stopping = true;
            ready = false;
            hostIdentity = null;
            pairedAddress = null;
            accessApproval = null;
            fileSend?.Completion.TrySetException(new IOException("主机已停止。"));
        }
        if (process is null)
        {
            lock (state) stopping = false;
            return;
        }
        try
        {
            if (process.HasExited) return;
            using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(3));
            try
            {
                await process.StandardInput.WriteLineAsync("quit".AsMemory(), timeout.Token).ConfigureAwait(false);
            }
            catch (Exception error) when (error is IOException or OperationCanceledException) { }
            try { await process.WaitForExitAsync(timeout.Token).ConfigureAwait(false); }
            catch (OperationCanceledException)
            {
                try { if (!process.HasExited) process.Kill(entireProcessTree: true); }
                catch (InvalidOperationException) when (process.HasExited) { }
                await process.WaitForExitAsync().ConfigureAwait(false);
            }
        }
        finally
        {
            lock (state)
            {
                engine = null;
                stopping = false;
            }
            process.Dispose();
        }
    }

    internal static (string[] Preferred, string[] Additional) GetConnectionAddresses()
    {
        try
        {
            var addresses = NetworkInterface.GetAllNetworkInterfaces()
                .Where(adapter => adapter.OperationalStatus == OperationalStatus.Up)
                .SelectMany(adapter => adapter.GetIPProperties().UnicastAddresses.Select(entry =>
                    (entry.Address, IsLocalAdapter: adapter.NetworkInterfaceType is
                        NetworkInterfaceType.Ethernet or NetworkInterfaceType.Wireless80211
                        or NetworkInterfaceType.GigabitEthernet or NetworkInterfaceType.FastEthernetT
                        or NetworkInterfaceType.FastEthernetFx)))
                .Where(entry => !IPAddress.IsLoopback(entry.Address) &&
                    (entry.Address.AddressFamily == AddressFamily.InterNetwork ||
                     entry.Address.AddressFamily == AddressFamily.InterNetworkV6 &&
                     !entry.Address.IsIPv6LinkLocal && !entry.Address.IsIPv6Multicast))
                .ToArray();
            var all = addresses.Select(entry => entry.Address).Distinct()
                .OrderBy(address => address.AddressFamily == AddressFamily.InterNetworkV6).ToArray();
            var local = addresses.Where(entry => entry.IsLocalAdapter).Select(entry => entry.Address)
                .Distinct().ToArray();
            var preferred = local.Where(address =>
            {
                if (address.AddressFamily != AddressFamily.InterNetwork) return false;
                var bytes = address.GetAddressBytes();
                return bytes[0] != 169 || bytes[1] != 254;
            }).ToArray();
            if (preferred.Length == 0)
                preferred = local.Where(address => address.AddressFamily == AddressFamily.InterNetworkV6).ToArray();
            if (preferred.Length == 0)
                preferred = all;
            return (preferred.Select(address => address.ToString()).ToArray(),
                all.Except(preferred).Select(address => address.ToString()).ToArray());
        }
        catch (NetworkInformationException) { return ([], []); }
    }

    public void Dispose()
    {
        bool acquired = lifecycle.Wait(TimeSpan.FromSeconds(3));
        try
        {
            if (disposed) return;
            disposed = true;
            var stopTask = Task.Run(StopProcessAsync);
            if (!stopTask.Wait(TimeSpan.FromSeconds(4)))
            {
                Process? hanging;
                lock (state)
                {
                    hanging = engine;
                    engine = null;
                }
                try { if (hanging is { HasExited: false }) hanging.Kill(entireProcessTree: true); } catch { }
                try { hanging?.Dispose(); } catch { }
            }
        }
        finally
        {
            if (acquired) lifecycle.Release();
        }
    }
}
