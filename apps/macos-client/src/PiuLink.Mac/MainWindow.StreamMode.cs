using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Data;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Threading;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Streaming;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private readonly Button liveStreamModeButton = new() { Content = "调整当前串流画面", IsVisible = false };
    private LiveModeSession? activeLiveMode;

    private Task OpenActiveStreamModeAsync() => activeLiveMode?.OpenAsync() ?? Task.CompletedTask;
    private object GetLiveStreamSnapshot() => activeLiveMode?.ToWebSnapshot(IsClientStreamActive, IsLiveStreamModeAvailable, !liveStreamModeButton.IsEnabled)
        ?? new
        {
            Active = IsClientStreamActive,
            Available = IsLiveStreamModeAvailable,
            Busy = !liveStreamModeButton.IsEnabled,
            Muted = false,
            MicState = "off",
            MicDetail = "",
            Hud = false,
            LocalCursor = true,
            Compact = false,
            Fullscreen = false,
            AutoBitrate = false,
            BitrateKbps = 0,
            CeilingKbps = 0,
            BitrateStatus = "",
            Telemetry = (object?)null,
            DisplayDetail = "",
            Outputs = Array.Empty<object>(),
            Resolutions = Array.Empty<string>(),
            FpsOptions = Array.Empty<int>(),
            CurrentWidth = 0,
            CurrentHeight = 0,
            CurrentFps = 0,
            CanCreateVirtualDisplay = false,
            WindowsSuperScreen = (bool?)null,
        };

    private Task InvokeLiveStreamCommandAsync(string command, string? value = null, int? width = null, int? height = null, int? fps = null) =>
        activeLiveMode?.ExecuteCommandAsync(command, value, width, height, fps) ?? Task.CompletedTask;

    private sealed class LiveModeSession : IDisposable
    {
        private readonly MainWindow owner;
        private readonly Guid hostId;
        private readonly HostCompanionClient companion;
        private readonly GameStreamSessionControl control;
        private readonly string lease;
        private readonly CancellationTokenSource session;
        private readonly CancellationToken sessionToken;
        private Action? refreshControls;
        private Window? window;
        private bool hardwareReady;
        private bool canSave;
        private bool restoringPhysicalMode;
        private bool restoredPhysicalModeOnConnect;
        private bool disposed;
        private HostCompanionClient.LiveSessionModes? latestSnapshot;
        private bool? latestWindowsSuperScreen;
        private bool muted;
        private string micState = "off";
        private string micDetail = "正在确认主机虚拟麦克风。";
        private bool micAvailable;
        private readonly string microphoneBackend;
        private CancellationTokenSource? activeMicrophone;
        private static string CaptureHelper => Path.Combine(DesktopPlatform.MacHelpers, "PiuLinkMicrophoneCapture");
        private bool hudVisible;
        private bool localCursor = true;
        private bool compactMode;
        private bool fullscreenMode;
        private bool autoBitrate;
        private int bitrateKbps;
        private int ceilingKbps;
        private string bitrateStatus = "";
        private double telemetryFps;
        private double telemetryRenderedFps;
        private double telemetryMbps;
        private double telemetryLoss;
        private double telemetryRtt;
        private bool hasTelemetry;
        private sealed record IpcClientPipe(StreamWriter Writer, SemaphoreSlim Gate);
        private sealed record TelemetrySample(double? Fps, double? RenderedFps, double? Mbps, double? Loss, double? Rtt,
            bool? AutoBitrate, int? TargetKbps, int BitrateAck);

        private readonly int receiverPid;
        private readonly string ipcSocketPath;
        private Socket? ipcListener;
        private readonly List<IpcClientPipe> ipcClients = [];
        private readonly object ipcLock = new();

        public LiveModeSession(MainWindow owner, Guid hostId, HostCompanionClient companion, GameStreamSessionControl control,
            string lease, string microphoneBackend, int receiverPid, StreamReader output, TaskCompletionSource<bool> firstFrame)
        {
            this.owner = owner;
            this.hostId = hostId;
            this.microphoneBackend = microphoneBackend;
            this.companion = companion;
            this.control = control;
            this.lease = lease;
            this.receiverPid = receiverPid;
            var profile = owner.saved.FirstOrDefault(h => h.Id == hostId)?.StreamSettings ?? StreamProfile.Default;
            autoBitrate = profile.AutoBitrate;
            bitrateKbps = profile.BitrateKbps;
            ceilingKbps = Math.Max(profile.BitrateKbps, 20000);
            fullscreenMode = string.Equals(profile.DisplayMode, "fullscreen", StringComparison.OrdinalIgnoreCase);
            ipcSocketPath = Path.Combine(Path.GetTempPath(), $"piulink-stream-{Environment.ProcessId}.sock");
            session = CancellationTokenSource.CreateLinkedTokenSource(owner.lifetime.Token);
            sessionToken = session.Token;
            owner.activeLiveMode = this;
            StartIpcServer();
            _ = ObserveOutputAsync(output, firstFrame, () => Dispatcher.UIThread.Post(() =>
            {
                if (sessionToken.IsCancellationRequested || owner.activeLiveMode != this) return;
                hardwareReady = true;
                owner.liveStreamModeButton.IsVisible = true;
                refreshControls?.Invoke();
            }), sessionToken);
            _ = ObserveSessionOutputsAsync(sessionToken);
            _ = ObserveMicrophoneCapabilityAsync(firstFrame.Task);
        }

        private async Task ObserveMicrophoneCapabilityAsync(Task<bool> firstFrame)
        {
            try { if (!await firstFrame.WaitAsync(sessionToken)) return; }
            catch (OperationCanceledException) { return; }
            if (File.Exists(CaptureHelper))
            {
                // The Host only grants input-status once the receiver has started this lease.
                for (int attempt = 0; attempt < 15 && !sessionToken.IsCancellationRequested; attempt++)
                {
                    using var probe = CancellationTokenSource.CreateLinkedTokenSource(sessionToken);
                    probe.CancelAfter(TimeSpan.FromSeconds(2));
                    try
                    {
                        if (await companion.SupportsMicrophoneAsync(control, lease, probe.Token, microphoneBackend))
                        {
                            micAvailable = true;
                            break;
                        }
                    }
                    catch (Exception e) when (MacStreamClipboard.IsUnavailable(e) || e is JsonException or InvalidOperationException) { }
                    try { await Task.Delay(1000, sessionToken); } catch (OperationCanceledException) { return; }
                }
            }
            if (disposed) return;
            micDetail = micAvailable ? "可将本机输入共享到主机虚拟麦克风。" : "主机未确认可用的虚拟麦克风，或本机缺少采集组件。";
            RefreshMicrophone();
        }

        private void RefreshMicrophone()
        {
            BroadcastIpcState();
            refreshControls?.Invoke();
            owner.RefreshWebMatte();
        }

        private async Task ShareMicrophoneAsync(CancellationTokenSource capture)
        {
            try
            {
                using var probe = CancellationTokenSource.CreateLinkedTokenSource(capture.Token);
                probe.CancelAfter(TimeSpan.FromSeconds(3));
                if (!await companion.SupportsMicrophoneAsync(control, lease, probe.Token, microphoneBackend))
                    throw new IOException("主机未确认所选麦克风后端，请检查设置或改用主机默认。");
                using var process = new System.Diagnostics.Process
                {
                    StartInfo = new(CaptureHelper) { UseShellExecute = false, RedirectStandardOutput = true }
                };
                if (!process.Start()) throw new IOException("无法打开本机麦克风采集组件。");
                using var stop = capture.Token.Register(() =>
                {
                    try { if (!process.HasExited) process.Kill(); }
                    catch (Exception error) when (error is InvalidOperationException or System.ComponentModel.Win32Exception) { }
                });
                try
                {
                    await companion.StreamMicrophoneAsync(control, lease, process.StandardOutput.BaseStream,
                        device => Dispatcher.UIThread.Post(() =>
                        {
                            if (disposed || capture.IsCancellationRequested || activeMicrophone != capture) return;
                            micState = "on";
                            micDetail = $"主机已收到本机音频 · {device}";
                            RefreshMicrophone();
                        }), capture.Token, microphoneBackend);
                }
                catch (EndOfStreamException)
                {
                    await process.WaitForExitAsync(capture.Token);
                    throw new IOException(process.ExitCode switch
                    {
                        2 => "macOS 未授予麦克风权限。请在系统设置的隐私与安全性中允许 PiuLink。",
                        3 => "找不到可用的本机麦克风。",
                        _ => "本机麦克风采集已中断。"
                    });
                }
                finally
                {
                    if (!process.HasExited) process.Kill();
                }
            }
            catch (Exception) when (capture.IsCancellationRequested) { }
            catch (Exception e)
            {
                micState = "failed";
                micDetail = e is OperationCanceledException ? "主机没有及时确认麦克风音频。" : e.Message;
            }
            finally
            {
                if (capture.IsCancellationRequested) { micState = "off"; micDetail = "麦克风已停止共享。"; }
                activeMicrophone = null;
                capture.Dispose();
                if (!disposed) RefreshMicrophone();
            }
        }

        public void EnableSaving()
        {
            canSave = true;
            refreshControls?.Invoke();
        }

        internal static async Task ObserveOutputAsync(StreamReader output, TaskCompletionSource<bool> firstFrame, Action? hardwareReady, CancellationToken token)
        {
            try
            {
                bool announced = false;
                while (await output.ReadLineAsync(token).ConfigureAwait(false) is { } line)
                {
                    if (line == "PIULINK_FIRST_FRAME") firstFrame.TrySetResult(true);
                    if (announced || line != MoonlightQtCommandService.LiveStreamModeReadySignal) continue;
                    announced = true;
                    hardwareReady?.Invoke();
                }
            }
            catch (Exception error) when (error is IOException or OperationCanceledException or ObjectDisposedException) { }
            finally { firstFrame.TrySetResult(false); }
        }

        private static bool HasSessionOutputs(HostCompanionClient.LiveSessionModes snapshot) =>
            snapshot.CanCreateVirtualDisplay || snapshot.Outputs.Any(row =>
                row.Virtual || (row.Active && !row.Capture && row.CaptureAllowed));

        private async Task ObserveSessionOutputsAsync(CancellationToken token)
        {
            bool hasSavedMode = owner.saved.Any(host => host.Id == hostId && host.PhysicalMode is not null);
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
            deadline.CancelAfter(TimeSpan.FromSeconds(25));
            try
            {
                while (!hardwareReady || hasSavedMode)
                {
                    await Task.Delay(1200, deadline.Token);
                    if (hardwareReady && !hasSavedMode) return;
                    HostCompanionClient.LiveSessionModes? snapshot;
                    try { snapshot = await companion.ReadLiveSessionModesAsync(control, lease, deadline.Token); }
                    catch (Exception error) when (!deadline.IsCancellationRequested && MacStreamClipboard.IsUnavailable(error))
                    { continue; }
                    if (deadline.IsCancellationRequested || owner.activeLiveMode != this) return;
                    if (snapshot is null) continue;
                    if (hasSavedMode && !hardwareReady) continue;
                    if (hasSavedMode && window is null && SavedPhysicalMode(snapshot) is not null && !restoredPhysicalModeOnConnect)
                    {
                        restoredPhysicalModeOnConnect = true;
                        restoringPhysicalMode = true;
                        owner.liveStreamModeButton.IsEnabled = false;
                        try { await RestorePhysicalModeAsync(snapshot, deadline.Token); }
                        finally
                        {
                            restoringPhysicalMode = false;
                            owner.liveStreamModeButton.IsEnabled = true;
                        }
                    }
                    if (snapshot.CaptureUnidentified || snapshot.Stream is not null || HasSessionOutputs(snapshot))
                        owner.liveStreamModeButton.IsVisible = true;
                    latestSnapshot = snapshot;
                    BroadcastIpcDisplays();
                    owner.RefreshWebMatte();
                    return;
                }
            }
            catch (Exception error) when (error is ObjectDisposedException || MacStreamClipboard.IsUnavailable(error)) { }
        }

        private HostDisplayMode? SavedPhysicalMode(HostCompanionClient.LiveSessionModes current)
        {
            var savedMode = owner.saved.FirstOrDefault(host => host.Id == hostId)?.PhysicalMode;
            if (savedMode is null || current.Physical is not { } physical ||
                !string.Equals(savedMode.OutputKey, physical.Key, StringComparison.OrdinalIgnoreCase)) return null;
            var mode = new HostDisplayMode(savedMode.Width, savedMode.Height, savedMode.RefreshRate);
            return mode != physical.Current && mode.Fps == physical.Current.Fps && physical.Modes.Contains(mode) ? mode : null;
        }

        private async Task<HostCompanionClient.LiveSessionModes> RestorePhysicalModeAsync(
            HostCompanionClient.LiveSessionModes current, CancellationToken token)
        {
            if (SavedPhysicalMode(current) is not { } mode) return current;
            try { return await companion.ChangeLivePhysicalDisplayAsync(control, lease, current, mode, token); }
            catch (Exception error) when (!token.IsCancellationRequested && MacStreamClipboard.IsUnavailable(error))
            {
                await LocalLog.WriteAsync("Could not restore the saved physical display mode: " + error.Message);
                return current;
            }
        }

        private void StartIpcServer()
        {
            try
            {
                if (File.Exists(ipcSocketPath)) File.Delete(ipcSocketPath);
                ipcListener = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
                ipcListener.Bind(new UnixDomainSocketEndPoint(ipcSocketPath));
                ipcListener.Listen(4);
                _ = AcceptIpcClientsAsync();
            }
            catch (Exception error) when (error is IOException or SocketException or UnauthorizedAccessException)
            {
                _ = LocalLog.WriteAsync("Could not start live stream IPC socket: " + error.Message);
            }
        }

        private async Task AcceptIpcClientsAsync()
        {
            while (ipcListener is { } listener && !sessionToken.IsCancellationRequested)
            {
                Socket? client = null;
                try
                {
                    client = await listener.AcceptAsync(sessionToken).ConfigureAwait(false);
                    uint size = sizeof(int);
                    // macOS LOCAL_PEERPID verifies the launched receiver before it can request microphone capture.
                    if (GetPeerPid(client.SafeHandle, 0, 2, out int peerPid, ref size) != 0 || size != sizeof(int) || peerPid != receiverPid)
                    {
                        client.Dispose();
                        continue;
                    }
                    _ = HandleIpcClientAsync(client);
                }
                catch (Exception error) when (error is OperationCanceledException or ObjectDisposedException or SocketException)
                {
                    client?.Dispose();
                    break;
                }
            }
        }

        [System.Runtime.InteropServices.DllImport("libc", EntryPoint = "getsockopt")]
        private static extern int GetPeerPid(System.Runtime.InteropServices.SafeHandle socket, int level,
            int option, out int value, ref uint length);

        private async Task HandleIpcClientAsync(Socket client)
        {
            IpcClientPipe? pipe = null;
            try
            {
                using var stream = new NetworkStream(client, ownsSocket: true);
                using var reader = new StreamReader(stream, Encoding.UTF8, leaveOpen: true);
                var writer = new StreamWriter(stream, new UTF8Encoding(false), leaveOpen: true) { AutoFlush = true };
                pipe = new IpcClientPipe(writer, new SemaphoreSlim(1, 1));
                lock (ipcLock) ipcClients.Add(pipe);
                await SendIpcLineAsync(pipe, BuildIpcStatePayload()).ConfigureAwait(false);
                if (localCursor) await SendIpcLineAsync(pipe, new { type = "command", cmd = "set-cursor", value = true }).ConfigureAwait(false);
                if (latestSnapshot is not null) await SendIpcLineAsync(pipe, BuildIpcDisplaysPayload()).ConfigureAwait(false);
                while (!sessionToken.IsCancellationRequested && await reader.ReadLineAsync(sessionToken).ConfigureAwait(false) is { } line)
                {
                    if (string.IsNullOrWhiteSpace(line)) continue;
                    using var doc = JsonDocument.Parse(line);
                    var root = doc.RootElement;
                    var type = root.TryGetProperty("type", out var t) && t.ValueKind == JsonValueKind.String ? t.GetString() : null;
                    if (type == "telemetry")
                    {
                        var sample = ParseTelemetrySample(root);
                        Dispatcher.UIThread.Post(() =>
                        {
                            try { ApplyTelemetry(sample); }
                            catch (Exception ex) { _ = LocalLog.WriteAsync("LiveMode telemetry UI update failed: " + ex.Message); }
                        });
                    }
                    else if (type == "action" && root.TryGetProperty("cmd", out var cmdProp) && cmdProp.ValueKind == JsonValueKind.String)
                    {
                        var cmd = cmdProp.GetString()!;
                        string? val = root.TryGetProperty("value", out var v) ? v.ValueKind == JsonValueKind.String ? v.GetString() : v.GetRawText() : null;
                        Dispatcher.UIThread.Post(async () =>
                        {
                            try { await ExecuteCommandAsync(cmd, val); }
                            catch (Exception ex) { await LocalLog.WriteAsync("LiveMode IPC command failed: " + ex.Message); }
                        });
                    }
                }
            }
            catch (Exception error) when (error is IOException or SocketException or ObjectDisposedException or OperationCanceledException or JsonException) { }
            finally
            {
                if (pipe != null)
                {
                    lock (ipcLock) ipcClients.Remove(pipe);
                    try { pipe.Writer.Dispose(); } catch { }
                    try { pipe.Gate.Dispose(); } catch { }
                }
            }
        }

        private static TelemetrySample ParseTelemetrySample(JsonElement root)
        {
            static double? OptDouble(JsonElement el, string key) =>
                el.TryGetProperty(key, out var p) && p.TryGetDouble(out var val) && double.IsFinite(val) ? val : null;
            static int? OptInt(JsonElement el, string key) =>
                el.TryGetProperty(key, out var p) && p.TryGetInt32(out var val) ? val : null;
            static bool? OptBool(JsonElement el, string key) =>
                el.TryGetProperty(key, out var p) && p.ValueKind is JsonValueKind.True or JsonValueKind.False ? p.GetBoolean() : null;

            return new TelemetrySample(
                OptDouble(root, "fps"),
                OptDouble(root, "renderedFps"),
                OptDouble(root, "receivedMbps"),
                OptDouble(root, "lossPercent"),
                OptDouble(root, "rttMs"),
                OptBool(root, "autoBitrateActive"),
                OptInt(root, "targetKbps"),
                OptInt(root, "bitrateAck") ?? 0);
        }

        private void ApplyTelemetry(TelemetrySample sample)
        {
            if (disposed || sessionToken.IsCancellationRequested) return;
            hasTelemetry = true;
            if (!hardwareReady)
            {
                hardwareReady = true;
                owner.liveStreamModeButton.IsVisible = true;
            }
            if (sample.Fps is { } fps) telemetryFps = fps;
            if (sample.RenderedFps is { } rfps) telemetryRenderedFps = rfps;
            if (sample.Mbps is { } mbps) telemetryMbps = mbps;
            if (sample.Loss is { } loss) telemetryLoss = loss;
            if (sample.Rtt is { } rtt) telemetryRtt = rtt;
            if (sample.AutoBitrate is { } ab) autoBitrate = ab;
            if (sample.TargetKbps is { } target && target >= 500) bitrateKbps = target;
            if (sample.BitrateAck > 0) bitrateStatus = "主机已确认";
            else if (sample.BitrateAck < 0) bitrateStatus = "主机未确认码率变更";
            refreshControls?.Invoke();
            owner.RefreshWebMatte();
        }

        private static async Task SendIpcLineAsync(IpcClientPipe pipe, object payload)
        {
            await SendIpcRawLineAsync(pipe, JsonSerializer.Serialize(payload)).ConfigureAwait(false);
        }

        private static async Task SendIpcRawLineAsync(IpcClientPipe pipe, string json)
        {
            bool acquired = false;
            try
            {
                await pipe.Gate.WaitAsync().ConfigureAwait(false);
                acquired = true;
                await pipe.Writer.WriteLineAsync(json).ConfigureAwait(false);
            }
            catch (Exception error) when (error is IOException or ObjectDisposedException or InvalidOperationException) { }
            finally
            {
                if (acquired)
                {
                    try { pipe.Gate.Release(); } catch (ObjectDisposedException) { }
                }
            }
        }

        private void BroadcastIpc(object payload)
        {
            var json = JsonSerializer.Serialize(payload);
            IpcClientPipe[] targets;
            lock (ipcLock) targets = [.. ipcClients];
            foreach (var pipe in targets)
            {
                _ = SendIpcRawLineAsync(pipe, json);
            }
        }

        private object BuildIpcStatePayload() => new
        {
            type = "state",
            muted,
            micAvailable,
            mic = micState,
            micDetail,
            hud = hudVisible,
            localCursor,
            compact = compactMode,
            fullscreen = fullscreenMode,
            autoBitrate,
            bitrateKbps,
            ceilingKbps,
            bitrateStatus,
            displayStatus = latestSnapshot?.CaptureUnidentified == true ? "未确认采集屏幕" : "",
        };

        private object BuildIpcDisplaysPayload()
        {
            var screen = latestSnapshot?.Virtual ?? latestSnapshot?.Physical;
            var mode = latestSnapshot?.Stream?.Mode;
            int currentW = screen?.Current.Width ?? mode?.Width ?? 0;
            int currentH = screen?.Current.Height ?? mode?.Height ?? 0;
            int currentFps = mode?.Fps ?? screen?.Current.Fps ?? 0;
            return new
            {
                type = "displays",
                canCreateVirtual = latestSnapshot?.CanCreateVirtualDisplay == true,
                canChangeMode = latestSnapshot?.Stream is not null,
                items = (latestSnapshot?.Outputs ?? []).Select(o => new
                {
                    key = o.Key, name = o.Name, @virtual = o.Virtual, capture = o.Capture, active = o.Active, captureAllowed = o.CaptureAllowed
                }).ToArray(),
                resolutions = (screen is { Modes.Count: > 0 }
                    ? screen.Modes.Select(m => $"{m.Width}x{m.Height}").Distinct()
                    : ["1280x720", "1920x1080", "2560x1440", "3840x2160"]).ToArray(),
                fps = new[] { 30, 60, 90, 120, 144, 165 },
                currentW,
                currentH,
                currentFps,
            };
        }

        private void BroadcastIpcState() => BroadcastIpc(BuildIpcStatePayload());
        private void BroadcastIpcDisplays() => BroadcastIpc(BuildIpcDisplaysPayload());
        private void SendIpcCommand(string cmd, object? value = null) => BroadcastIpc(new { type = "command", cmd, value });
        public void SendDisconnectCommand() => SendIpcCommand("disconnect");

        private static readonly int[] BitratePresetMbps = [2, 5, 8, 10, 15, 20, 35, 50, 80, 100];

        public object ToWebSnapshot(bool isActive, bool isAvailable, bool isBusy)
        {
            var screen = latestSnapshot?.Virtual ?? latestSnapshot?.Physical;
            var mode = latestSnapshot?.Stream?.Mode;
            int currentW = screen?.Current.Width ?? mode?.Width ?? 0;
            int currentH = screen?.Current.Height ?? mode?.Height ?? 0;
            int currentFps = mode?.Fps ?? screen?.Current.Fps ?? 0;
            var resolutions = (screen is { Modes.Count: > 0 }
                ? screen.Modes.Select(m => new HostResolution(m.Width, m.Height)).Distinct().OrderBy(r => r.Width).ThenBy(r => r.Height).Select(r => r.Id)
                : new[] { "1280x720", "1920x1080", "2560x1440", "3840x2160" }).ToArray();
            var outputs = (latestSnapshot?.Outputs ?? []).Where(r => r.Active || r.Virtual)
                .OrderByDescending(r => r.Capture)
                .Select(r => new
                {
                    r.Key, r.Name, r.Virtual, r.Capture, r.Active, r.CaptureAllowed, r.RemoveAllowed
                }).ToArray();
            var activeOut = outputs.FirstOrDefault(o => o.Capture);
            string displayDetail = activeOut != null
                ? $"当前串流屏幕 · {activeOut.Name}"
                : latestSnapshot?.CaptureUnidentified == true ? "主机未报告当前采集的屏幕"
                : currentW > 0 ? $"{currentW} × {currentH} · {currentFps} fps" : "";
            return new
            {
                Active = isActive,
                Available = isAvailable,
                Busy = isBusy,
                Muted = muted,
                MicAvailable = micAvailable,
                MicState = micState,
                MicDetail = micDetail,
                Hud = hudVisible,
                LocalCursor = localCursor,
                Compact = compactMode,
                Fullscreen = fullscreenMode,
                AutoBitrate = autoBitrate,
                BitrateKbps = bitrateKbps,
                CeilingKbps = ceilingKbps,
                BitratePresetsMbps = BitratePresetMbps.Where(mbps => mbps * 1000 < ceilingKbps).ToArray(),
                BitrateStatus = bitrateStatus,
                Telemetry = hasTelemetry ? new
                {
                    Fps = Math.Round(telemetryFps, 1),
                    RenderedFps = Math.Round(telemetryRenderedFps, 1),
                    ReceivedMbps = Math.Round(telemetryMbps, 2),
                    LossPercent = Math.Round(telemetryLoss, 2),
                    RttMs = Math.Round(telemetryRtt, 1),
                } : null,
                DisplayDetail = displayDetail,
                Outputs = outputs,
                Resolutions = resolutions,
                FpsOptions = new[] { 30, 60, 90, 120, 144, 165 },
                CurrentWidth = currentW,
                CurrentHeight = currentH,
                CurrentFps = currentFps,
                CanCreateVirtualDisplay = latestSnapshot?.CanCreateVirtualDisplay == true,
                WindowsSuperScreen = latestWindowsSuperScreen,
            };
        }

        public async Task ExecuteCommandAsync(string cmd, string? value = null, int? width = null, int? height = null, int? fps = null)
        {
            if (disposed || sessionToken.IsCancellationRequested) return;
            switch (cmd)
            {
                case "disconnect":
                    owner.DisconnectActiveClientStream();
                    return;
                case "toggle-mute":
                    muted = !muted;
                    SendIpcCommand("set-mute", muted);
                    break;
                case "toggle-mic":
                    if (!micAvailable) return;
                    if (activeMicrophone is { } running)
                    {
                        micState = "stopping";
                        running.Cancel();
                    }
                    else
                    {
                        micState = "starting";
                        micDetail = "等待本机麦克风权限与主机音频回执。";
                        activeMicrophone = CancellationTokenSource.CreateLinkedTokenSource(sessionToken);
                        _ = ShareMicrophoneAsync(activeMicrophone);
                    }
                    break;
                case "toggle-hud":
                    hudVisible = !hudVisible;
                    SendIpcCommand("set-hud", hudVisible);
                    break;
                case "toggle-cursor":
                    localCursor = !localCursor;
                    SendIpcCommand("set-cursor", localCursor);
                    break;
                case "toggle-compact":
                    compactMode = !compactMode;
                    SendIpcCommand("set-compact", compactMode);
                    break;
                case "toggle-fullscreen":
                    fullscreenMode = !fullscreenMode;
                    SendIpcCommand("set-fullscreen", fullscreenMode);
                    break;
                case "set-auto-bitrate":
                    autoBitrate = true;
                    bitrateStatus = "等待主机确认";
                    SendIpcCommand("set-auto-bitrate", true);
                    break;
                case "set-bitrate":
                    if (int.TryParse(value, out var kbps) && kbps >= 500)
                    {
                        autoBitrate = false;
                        bitrateKbps = kbps;
                        bitrateStatus = "等待主机确认";
                        SendIpcCommand("set-bitrate", kbps);
                    }
                    break;
                case "refresh":
                case "refresh-displays":
                    await RefreshSnapshotAsync(null, sessionToken);
                    break;
                case "create-virtual":
                    if (latestSnapshot is { CanCreateVirtualDisplay: true } prevCreate)
                        await RefreshSnapshotAsync(async t => await companion.CreateLiveVirtualDisplayAsync(control, lease, prevCreate, t), sessionToken);
                    break;
                case "capture-output":
                case "select-display":
                    if (latestSnapshot is { } prevCap && !string.IsNullOrEmpty(value))
                        await RefreshSnapshotAsync(async t => await companion.CaptureLiveSessionOutputAsync(control, lease, prevCap, value, t), sessionToken);
                    break;
                case "remove-virtual":
                    if (latestSnapshot is { } prevRem && !string.IsNullOrEmpty(value))
                        await RefreshSnapshotAsync(async t => await companion.RemoveLiveVirtualDisplayAsync(control, lease, prevRem, value, t), sessionToken);
                    break;
                case "toggle-super-screen":
                    if (latestSnapshot is { } prevSuper && latestWindowsSuperScreen is bool superOn)
                        await RefreshSnapshotAsync(async t =>
                        {
                            var actual = await companion.ChangeWindowsSuperScreenAsync(control, lease, prevSuper, !superOn, t);
                            return superOn ? await RestorePhysicalModeAsync(actual, t) : actual;
                        }, sessionToken, TimeSpan.FromSeconds(55));
                    break;
                case "set-mode":
                case "select-mode":
                    if (latestSnapshot is { Stream: { } stream } prevMode)
                    {
                        int targetW = width ?? prevMode.Stream.Mode.Width;
                        int targetH = height ?? prevMode.Stream.Mode.Height;
                        int targetFps = fps ?? prevMode.Stream.Mode.Fps;
                        if (!string.IsNullOrEmpty(value) && value.Contains('x', StringComparison.OrdinalIgnoreCase))
                        {
                            var parts = value.Split('x', '@');
                            if (parts.Length >= 2 && int.TryParse(parts[0], out var pw) && int.TryParse(parts[1], out var ph))
                            { targetW = pw; targetH = ph; }
                            if (parts.Length >= 3 && int.TryParse(parts[2], out var pf)) targetFps = pf;
                        }
                        var selected = new HostDisplayMode(targetW, targetH, targetFps);
                        var screen = prevMode.Virtual ?? prevMode.Physical;
                        var targetDesktopMode = screen?.Modes
                            .Where(m => m.Width == selected.Width && m.Height == selected.Height)
                            .OrderByDescending(m => m.Fps == screen.Current.Fps).ThenByDescending(m => m.Fps).FirstOrDefault();
                        bool resizeDesktop = screen is not null && targetDesktopMode is not null &&
                            (selected.Width != screen.Current.Width || selected.Height != screen.Current.Height ||
                             selected.Width != stream.Mode.Width || selected.Height != stream.Mode.Height);
                        await RefreshSnapshotAsync(async t =>
                        {
                            if (!resizeDesktop)
                                return await companion.ChangeLiveSessionStreamModeAsync(control, lease, stream.Key, selected, t);
                            var actual = prevMode.Virtual is not null
                                ? await companion.ChangeLiveVirtualDisplayModeAsync(control, lease, prevMode, targetDesktopMode!, t)
                                : await companion.ChangeLivePhysicalDisplayAsync(control, lease, prevMode, targetDesktopMode!, t);
                            if (actual.Stream is { } updatedStream && updatedStream.Mode.Fps != selected.Fps)
                                actual = await companion.ChangeLiveSessionStreamModeAsync(control, lease, updatedStream.Key,
                                    new HostDisplayMode(updatedStream.Mode.Width, updatedStream.Mode.Height, selected.Fps), t);
                            return actual;
                        }, sessionToken);
                    }
                    break;
            }
            BroadcastIpcState();
            refreshControls?.Invoke();
            owner.RefreshWebMatte();
        }

        private async Task RefreshSnapshotAsync(Func<CancellationToken, Task<HostCompanionClient.LiveSessionModes?>>? change,
            CancellationToken token, TimeSpan? timeout = null)
        {
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
            deadline.CancelAfter(timeout ?? TimeSpan.FromSeconds(15));
            try
            {
                var snapshot = change is null
                    ? await companion.ReadLiveSessionModesAsync(control, lease, deadline.Token)
                    : await change(deadline.Token);
                latestWindowsSuperScreen = snapshot is null ? null :
                    await companion.ReadWindowsSuperScreenAsync(control, snapshot, deadline.Token);
                latestSnapshot = snapshot;
                BroadcastIpcDisplays();
            }
            catch (Exception error) when (MacStreamClipboard.IsUnavailable(error)) { }
        }

        public async Task OpenAsync()
        {
            if (window is not null || restoringPhysicalMode || sessionToken.IsCancellationRequested) return;
            using var lifetime = CancellationTokenSource.CreateLinkedTokenSource(sessionToken);
            var size = new ComboBox { MinWidth = 148, DisplayMemberBinding = new Binding(nameof(HostResolution.Id)) };
            var fps = new ComboBox { MinWidth = 100 };
            var detail = new TextBlock { TextWrapping = TextWrapping.Wrap, Classes = { "hint" } };
            var apply = new Button { Content = "应用到当前串流", Classes = { "connect" } };
            var remember = new Button { Content = "记住当前画面" };
            var modeEditor = new StackPanel { Spacing = 8,
                Children = { Flow(Label("分辨率", size), Label("帧率", fps)), Flow(apply) } };
            var encodedControls = new StackPanel { Spacing = 8, Children = { modeEditor, Flow(remember) } };
            var outputs = new ComboBox { MinWidth = 220, PlaceholderText = "选择屏幕",
                DisplayMemberBinding = new Binding(nameof(SessionOutputChoice.Label)) };
            var outputDetail = new TextBlock { TextWrapping = TextWrapping.Wrap, Classes = { "hint" } };
            var create = new Button { Content = "创建虚拟屏幕" };
            var capture = new Button { Content = "切换串流到此屏幕" };
            var remove = new Button { Content = "移除虚拟屏幕" };
            var superScreen = new Button();
            var outputControls = new StackPanel { Spacing = 8,
                Children = { outputDetail, outputs, Flow(superScreen, create, capture, remove) } };
            var refresh = new Button { Content = "读取当前画面" };
            var close = new Button { Content = "关闭" };

            // Windows-parity dark floating bar (#101113 44px) + live bitrate + audio/mic/HUD/cursor/compact/fullscreen controls
            var compactToggle = new Button { Content = "小窗", Padding = new Thickness(10, 4) };
            var fullscreenToggle = new Button { Content = "全屏", Padding = new Thickness(10, 4) };
            var disconnectBarBtn = new Button
            {
                Content = "断开串流", Background = Brush.Parse("#AE5550"), Foreground = Brushes.White, Padding = new Thickness(12, 4)
            };
            var headerBar = new Border
            {
                Height = 44, Background = Brush.Parse("#101113"), Padding = new Thickness(14, 0),
                Child = new DockPanel
                {
                    Children =
                    {
                        new StackPanel
                        {
                            Orientation = Orientation.Horizontal, Spacing = 8, VerticalAlignment = VerticalAlignment.Center,
                            [DockPanel.DockProperty] = Dock.Right,
                            Children = { compactToggle, fullscreenToggle, disconnectBarBtn }
                        },
                        new StackPanel
                        {
                            Orientation = Orientation.Horizontal, Spacing = 8, VerticalAlignment = VerticalAlignment.Center,
                            Children =
                            {
                                new Border { Width = 8, Height = 8, CornerRadius = new CornerRadius(4), Background = Brush.Parse("#2E7D5B") },
                                new TextBlock { Text = "PiuLink · 远程桌面", Foreground = Brushes.White, FontWeight = FontWeight.SemiBold, VerticalAlignment = VerticalAlignment.Center }
                            }
                        }
                    }
                }
            };

            var bitrateBox = new ComboBox { MinWidth = 132 };
            var applyBitrate = new Button { Content = "应用码率" };
            var autoBitrateBtn = new Button { Content = "自动码率" };
            var bitrateHint = new TextBlock { Classes = { "hint" }, TextWrapping = TextWrapping.Wrap };
            var bitrateControls = new StackPanel
            {
                Spacing = 8,
                Children =
                {
                    new TextBlock { Text = "视频码率控制", FontWeight = FontWeight.SemiBold },
                    Flow(bitrateBox, applyBitrate, autoBitrateBtn),
                    bitrateHint
                }
            };

            var muteBtn = new Button { Content = "静音串流声音" };
            var micBtn = new Button();
            var cursorBtn = new Button { Content = "切换本地鼠标指针" };
            var hudBtn = new Button { Content = "性能数据 HUD" };
            var telemetryLine = new TextBlock { Classes = { "hint" }, TextWrapping = TextWrapping.Wrap };
            var quickControls = new StackPanel
            {
                Spacing = 8,
                Children =
                {
                    new TextBlock { Text = "音频、输入与实时状态", FontWeight = FontWeight.SemiBold },
                    Flow(muteBtn, micBtn, cursorBtn, hudBtn),
                    telemetryLine
                }
            };

            var dialog = new Window {
                Title = "调整当前串流画面", Width = 540, MinWidth = 420, MaxHeight = 740,
                SizeToContent = SizeToContent.Height, WindowStartupLocation = WindowStartupLocation.CenterOwner,
                Content = new DockPanel
                {
                    Children =
                    {
                        new DockPanel { [DockPanel.DockProperty] = Dock.Top, Children = { headerBar } },
                        new ScrollViewer { Content = new StackPanel {
                            Margin = new Thickness(22), Spacing = 14,
                            Children = { detail, encodedControls, outputControls, bitrateControls, quickControls, Flow(refresh, close) }
                        } }
                    }
                }
            };
            window = dialog;
            HostCompanionClient.LiveSessionModes? current = null;
            bool? windowsSuperScreen = null;
            bool pending = false;

            HostDisplayMode? SelectedMode() => size.SelectedItem is HostResolution resolution && fps.SelectedItem is int rate
                ? new HostDisplayMode(resolution.Width, resolution.Height, rate) : null;

            static string DesktopModeLabel(HostDisplayMode mode) =>
                $"{mode.Width} × {mode.Height} · " + (mode.Fps == 0 ? "系统刷新率" : $"{mode.Fps} Hz");

            HostCompanionClient.LiveSessionOutput? SelectedOutput() => (outputs.SelectedItem as SessionOutputChoice)?.Output;

            void UpdateControls()
            {
                micBtn.IsEnabled = micAvailable && micState != "stopping";
                micBtn.Content = !micAvailable ? "麦克风回传不可用" : activeMicrophone == null ? "共享本机麦克风" : "停止共享麦克风";
                encodedControls.IsVisible = current?.Stream is not null;
                modeEditor.IsVisible = hardwareReady;
                size.IsEnabled = fps.IsEnabled = modeEditor.IsVisible && !pending;
                refresh.IsEnabled = !pending;
                var activeScreen = current?.Virtual ?? current?.Physical;
                apply.IsEnabled = modeEditor.IsVisible && current?.Stream is { } stream && !pending && SelectedMode() is { } selected &&
                    (selected != stream.Mode || (activeScreen is not null &&
                        (selected.Width != activeScreen.Current.Width || selected.Height != activeScreen.Current.Height)));
                remember.IsEnabled = canSave && encodedControls.IsVisible && !pending;
                var selectedOutput = SelectedOutput();
                create.IsVisible = current?.CanCreateVirtualDisplay == true;
                capture.IsVisible = selectedOutput is { Active: true, Capture: false, CaptureAllowed: true };
                remove.IsVisible = selectedOutput is { Virtual: true, Capture: false, RemoveAllowed: true };
                superScreen.IsVisible = windowsSuperScreen.HasValue;
                superScreen.Content = windowsSuperScreen == true ? "返回实体屏幕" : "切换到超级屏幕";
                superScreen.IsEnabled = !pending;
                outputs.IsEnabled = create.IsEnabled = capture.IsEnabled = remove.IsEnabled = !pending;
                outputControls.IsVisible = windowsSuperScreen.HasValue || current is { } snapshot && (HasSessionOutputs(snapshot) || snapshot.CreateStatus is
                        "driver_required" or "enable_driver" or "driver_unavailable" or "physical_capture_required" or "limit_reached" or
                        "desktop_locked" or "desktop_unavailable" or "virtual_display_unsupported");

                var presets = BitratePresetMbps.Where(mbps => mbps * 1000 < ceilingKbps).Select(mbps => $"{mbps} Mbps").Append($"会话上限 ({ceilingKbps / 1000} Mbps)").ToArray();
                if (bitrateBox.ItemsSource is not string[] existing || !existing.SequenceEqual(presets))
                    bitrateBox.ItemsSource = presets;
                if (bitrateBox.SelectedIndex < 0 && presets.Length > 0)
                    bitrateBox.SelectedIndex = Math.Max(0, presets.Length - 1);
                autoBitrateBtn.Content = autoBitrate ? "自动码率（已启用）" : "自动码率";
                bitrateHint.Text = string.IsNullOrEmpty(bitrateStatus)
                    ? (autoBitrate ? $"当前：自动码率（上限 {ceilingKbps / 1000} Mbps）" : $"当前固定：{bitrateKbps / 1000.0:0.#} Mbps")
                    : $"{bitrateStatus} · " + (autoBitrate ? "自动" : $"{bitrateKbps / 1000.0:0.#} Mbps");
                muteBtn.Content = muted ? "取消静音" : "静音串流声音";
                cursorBtn.Content = localCursor ? "隐藏本地鼠标" : "显示本地鼠标";
                hudBtn.Content = hudVisible ? "隐藏性能 HUD" : "显示性能 HUD";
                compactToggle.Content = compactMode ? "退出小窗" : "小窗";
                fullscreenToggle.Content = fullscreenMode ? "退出全屏" : "全屏";
                telemetryLine.Text = hasTelemetry
                    ? $"实时：{telemetryFps:0.#} / {telemetryRenderedFps:0.#} FPS · {telemetryMbps:0.##} Mb/s · 丢帧 {telemetryLoss:0.##}% · RTT {telemetryRtt:0.#} ms" +
                      (string.IsNullOrEmpty(micDetail) ? "" : $" · {micDetail}")
                    : (string.IsNullOrEmpty(micDetail) ? "正在等待接收器遥测…" : micDetail);
            }

            void ShowOutputs(HostCompanionClient.LiveSessionModes? snapshot)
            {
                string? selectedKey = SelectedOutput()?.Key;
                var choices = snapshot?.Outputs
                    .Where(row => row.Active || row.Virtual)
                    .OrderByDescending(row => row.Capture)
                    .Select(row => new SessionOutputChoice(row)).ToArray() ?? [];
                outputs.ItemsSource = choices;
                outputs.SelectedItem = choices.FirstOrDefault(choice =>
                    string.Equals(choice.Output.Key, selectedKey, StringComparison.OrdinalIgnoreCase))
                    ?? choices.FirstOrDefault(choice => choice.Output.Capture);
                outputs.IsVisible = choices.Length > 0;
                string status = snapshot?.CreateStatus switch
                {
                    "driver_required" => "Host 需要安装虚拟屏幕驱动。",
                    "enable_driver" => "请在 Host 上启用虚拟屏幕驱动。",
                    "driver_unavailable" => "Host 的虚拟屏幕功能暂不可用。",
                    "desktop_locked" or "desktop_unavailable" or "virtual_display_unsupported" =>
                        HostVirtualDisplayUnavailableMessage(snapshot.CreateStatus),
                    "physical_capture_required" => "请先切回物理屏幕，再创建虚拟屏幕。",
                    "limit_reached" => "Host 已达到虚拟屏幕数量上限。",
                    _ => ""
                };
                outputDetail.Text = choices.FirstOrDefault(choice => choice.Output.Capture) is { } active
                    ? $"当前串流屏幕 · {active.Output.Name}" + (status.Length == 0 ? "" : "\n" + status)
                    : status;
            }

            void ShowModes(HostCompanionClient.LiveSessionModes? snapshot, string prefix)
            {
                current = snapshot;
                ShowOutputs(snapshot);
                string desktopName = snapshot?.Virtual is null ? "物理屏幕" : "虚拟屏幕";
                var screen = snapshot?.Virtual ?? snapshot?.Physical;
                if (snapshot?.Stream is not { Mode: { } mode })
                {
                    detail.Text = snapshot?.CaptureUnidentified == true
                        ? "主机未报告当前采集的屏幕。请退出串流，在「画面与输入」读取主机屏幕，指定屏幕后再连接。"
                        : screen is not null
                        ? prefix + $"{desktopName} {DesktopModeLabel(screen.Current)}"
                        : snapshot?.Outputs.Count > 0
                            ? prefix + "会话屏幕"
                            : "主机暂未提供可调整的当前会话画面模式。";
                    return;
                }
                var activeWidth = screen?.Current.Width ?? mode.Width;
                var activeHeight = screen?.Current.Height ?? mode.Height;
                var resolution = new HostResolution(activeWidth, activeHeight);
                HostResolution[] resolutions = screen is { Modes.Count: > 0 }
                    ? screen.Modes.Select(item => new HostResolution(item.Width, item.Height)).Append(resolution).ToArray()
                    : [new(1280, 720), new(1920, 1080), new(2560, 1440), new(3840, 2160), resolution];
                int[] rates = [30, 60, 90, 120, 144, 165, mode.Fps];
                size.ItemsSource = resolutions.Distinct().OrderBy(item => item.Width).ThenBy(item => item.Height).ToArray();
                fps.ItemsSource = rates.Distinct().Order().ToArray();
                size.SelectedItem = resolution;
                fps.SelectedItem = mode.Fps;
                detail.Text = $"{prefix}{activeWidth} × {activeHeight} · {mode.Fps} fps";
            }

            async Task RefreshAsync(Func<CancellationToken, Task<HostCompanionClient.LiveSessionModes?>>? change = null,
                string working = "正在读取串流画面…", string confirmed = "已应用 · ", TimeSpan? timeout = null)
            {
                if (pending || lifetime.IsCancellationRequested) return;
                pending = true;
                UpdateControls();
                detail.Text = working;
                using var deadline = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token);
                deadline.CancelAfter(timeout ?? TimeSpan.FromSeconds(15));
                try
                {
                    var snapshot = change is null
                        ? await companion.ReadLiveSessionModesAsync(control, lease, deadline.Token)
                        : await change(deadline.Token);
                    if (change is null && hardwareReady && snapshot is not null && !restoredPhysicalModeOnConnect &&
                        SavedPhysicalMode(snapshot) is not null)
                    {
                        restoredPhysicalModeOnConnect = true;
                        snapshot = await RestorePhysicalModeAsync(snapshot, deadline.Token);
                    }
                    windowsSuperScreen = snapshot is null ? null :
                        await companion.ReadWindowsSuperScreenAsync(control, snapshot, deadline.Token);
                    latestSnapshot = snapshot;
                    latestWindowsSuperScreen = windowsSuperScreen;
                    BroadcastIpcDisplays();
                    owner.RefreshWebMatte();
                    if (!lifetime.IsCancellationRequested)
                        ShowModes(snapshot, change is null ? "当前画面 · " : confirmed);
                }
                catch (Exception error) when (MacStreamClipboard.IsUnavailable(error))
                {
                    current = null;
                    windowsSuperScreen = null;
                    if (!lifetime.IsCancellationRequested)
                        detail.Text = error is OperationCanceledException ? "等待主机响应超时。请读取当前画面。"
                            : "未确认串流屏幕状态。请读取当前画面后重试。\n" + error.Message;
                }
                finally
                {
                    pending = false;
                    if (!lifetime.IsCancellationRequested) UpdateControls();
                }
            }

            size.SelectionChanged += (_, _) => UpdateControls();
            fps.SelectionChanged += (_, _) => UpdateControls();
            outputs.SelectionChanged += (_, _) => UpdateControls();
            refresh.Click += async (_, _) => await RefreshAsync();
            apply.Click += async (_, _) =>
            {
                if (!hardwareReady || SelectedMode() is not { } selected || current is not { Stream: { } stream } previous) return;
                var screen = previous.Virtual ?? previous.Physical;
                var targetDesktopMode = screen?.Modes
                    .Where(mode => mode.Width == selected.Width && mode.Height == selected.Height)
                    .OrderByDescending(mode => mode.Fps == screen.Current.Fps)
                    .ThenByDescending(mode => mode.Fps)
                    .FirstOrDefault();
                bool resizeDesktopTogether = screen is not null && targetDesktopMode is not null &&
                    (selected.Width != screen.Current.Width || selected.Height != screen.Current.Height ||
                     selected.Width != stream.Mode.Width || selected.Height != stream.Mode.Height);
                if (resizeDesktopTogether)
                {
                    await RefreshAsync(async token =>
                    {
                        HostCompanionClient.LiveSessionModes actual;
                        if (previous.Virtual is not null)
                        {
                            actual = await companion.ChangeLiveVirtualDisplayModeAsync(control, lease, previous, targetDesktopMode!, token);
                        }
                        else
                        {
                            actual = await companion.ChangeLivePhysicalDisplayAsync(control, lease, previous, targetDesktopMode!, token);
                            if (canSave && actual.Physical is { } physical)
                            {
                                var mode = physical.Current;
                                var preference = new HostPhysicalModePreference(physical.Key, mode.Width, mode.Height, mode.Fps);
                                try
                                {
                                    await owner.repository.MutateAsync(hosts => hosts.Select(host =>
                                        host.Id == hostId ? host with { PhysicalMode = preference } : host).ToArray(), token);
                                    int index = owner.saved.FindIndex(host => host.Id == hostId);
                                    if (index >= 0) owner.saved[index] = owner.saved[index] with { PhysicalMode = preference };
                                }
                                catch (Exception error) when (error is IOException or UnauthorizedAccessException)
                                { await LocalLog.WriteAsync("Could not save the confirmed physical display mode: " + error.Message); }
                            }
                        }
                        if (actual.Stream is { } updatedStream && updatedStream.Mode.Fps != selected.Fps)
                        {
                            actual = await companion.ChangeLiveSessionStreamModeAsync(control, lease, updatedStream.Key,
                                new HostDisplayMode(updatedStream.Mode.Width, updatedStream.Mode.Height, selected.Fps), token);
                        }
                        return actual;
                    }, "主机正在调整画面分辨率与帧率…");
                }
                else
                {
                    await RefreshAsync(async token => await companion.ChangeLiveSessionStreamModeAsync(control, lease, stream.Key,
                        selected, token), "主机正在调整串流画面…");
                }
            };
            remember.Click += async (_, _) =>
            {
                if (!canSave || pending || current?.Stream is not { Mode: { } mode }) return;
                var host = owner.saved.FirstOrDefault(item => item.Id == hostId);
                if (host is null) return;
                var activeScreen = current?.Virtual ?? current?.Physical;
                var width = activeScreen?.Current.Width ?? mode.Width;
                var height = activeScreen?.Current.Height ?? mode.Height;
                var profile = (host.StreamSettings ?? StreamProfile.Default with { DisplayMode = "windowed" }) with
                {
                    Resolution = $"{width}x{height}",
                    FramesPerSecond = mode.Fps,
                };
                pending = true;
                UpdateControls();
                try
                {
                    profile.Validate();
                    var next = owner.saved.Select(item => item.Id == hostId ? item with { StreamSettings = profile } : item).ToList();
                    await owner.repository.SaveAsync(next, lifetime.Token);
                    owner.saved = next;
                    if (owner.hosts.SelectedIndex >= 0 && owner.SelectedHost().Id == hostId)
                    {
                        SelectOption(owner.resolution, profile.Resolution);
                        SelectOption(owner.fps, profile.FramesPerSecond.ToString());
                    }
                    detail.Text = $"下次连接将使用 {width} × {height} · {mode.Fps} fps。";
                }
                catch (OperationCanceledException) when (lifetime.IsCancellationRequested) { }
                catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException)
                {
                    detail.Text = "无法保存当前画面设置。 " + error.Message;
                }
                finally
                {
                    pending = false;
                    if (!lifetime.IsCancellationRequested) UpdateControls();
                }
            };
            superScreen.Click += async (_, _) =>
            {
                if (current is not { } previous || windowsSuperScreen is not bool enabled) return;
                await RefreshAsync(async token =>
                    {
                        var actual = await companion.ChangeWindowsSuperScreenAsync(control, lease, previous, !enabled, token);
                        return enabled ? await RestorePhysicalModeAsync(actual, token) : actual;
                    }, "主机正在切换串流屏幕…", "已切换串流屏幕 · ", TimeSpan.FromSeconds(55));
            };
            create.Click += async (_, _) =>
            {
                if (current is { CanCreateVirtualDisplay: true } previous)
                    await RefreshAsync(async token => await companion.CreateLiveVirtualDisplayAsync(control, lease, previous, token),
                        "Host 正在创建虚拟屏幕…", "已创建虚拟屏幕 · ");
            };
            capture.Click += async (_, _) =>
            {
                if (current is { } previous && SelectedOutput() is { Active: true, Capture: false, CaptureAllowed: true } selected)
                    await RefreshAsync(async token => await companion.CaptureLiveSessionOutputAsync(control, lease, previous,
                        selected.Key, token), "Host 正在切换串流屏幕…", "已切换串流屏幕 · ");
            };
            remove.Click += async (_, _) =>
            {
                if (current is { } previous && SelectedOutput() is { Virtual: true, Capture: false, RemoveAllowed: true } selected)
                    await RefreshAsync(async token => await companion.RemoveLiveVirtualDisplayAsync(control, lease, previous,
                        selected.Key, token), "Host 正在移除虚拟屏幕…", "已移除虚拟屏幕 · ");
            };
            close.Click += (_, _) => dialog.Close();
            compactToggle.Click += async (_, _) => await ExecuteCommandAsync("toggle-compact");
            fullscreenToggle.Click += async (_, _) => await ExecuteCommandAsync("toggle-fullscreen");
            disconnectBarBtn.Click += async (_, _) => await ExecuteCommandAsync("disconnect");
            muteBtn.Click += async (_, _) => await ExecuteCommandAsync("toggle-mute");
            micBtn.Click += async (_, _) => await ExecuteCommandAsync("toggle-mic");
            cursorBtn.Click += async (_, _) => await ExecuteCommandAsync("toggle-cursor");
            hudBtn.Click += async (_, _) => await ExecuteCommandAsync("toggle-hud");
            autoBitrateBtn.Click += async (_, _) => await ExecuteCommandAsync("set-auto-bitrate");
            applyBitrate.Click += async (_, _) =>
            {
                if (bitrateBox.SelectedItem is string label)
                {
                    var digits = new string(label.Where(char.IsDigit).ToArray());
                    if (int.TryParse(digits, out var mbps))
                        await ExecuteCommandAsync("set-bitrate", (mbps * 1000).ToString());
                }
            };
            dialog.Closing += (_, _) => lifetime.Cancel();
            dialog.Opened += async (_, _) => await RefreshAsync();
            refreshControls = UpdateControls;
            UpdateControls();
            try { await dialog.ShowDialog(owner); }
            finally { refreshControls = null; window = null; }
        }

        private sealed record SessionOutputChoice(HostCompanionClient.LiveSessionOutput Output)
        {
            public string Label => $"{Output.Name} · {(Output.Virtual ? "虚拟屏幕" : "物理屏幕")}" +
                (Output.Capture ? " · 串流中" : Output.Active ? "" : " · 未启用");
        }

        public void Dispose()
        {
            if (disposed) return;
            disposed = true;
            session.Cancel();
            try { ipcListener?.Dispose(); } catch { }
            ipcListener = null;
            lock (ipcLock)
            {
                foreach (var p in ipcClients)
                {
                    try { p.Writer.Dispose(); } catch { }
                    try { p.Gate.Dispose(); } catch { }
                }
                ipcClients.Clear();
            }
            try { if (File.Exists(ipcSocketPath)) File.Delete(ipcSocketPath); } catch { }
            if (owner.activeLiveMode == this)
            {
                owner.activeLiveMode = null;
                owner.liveStreamModeButton.IsVisible = false;
            }
            window?.Close();
            session.Dispose();
        }
    }
}
