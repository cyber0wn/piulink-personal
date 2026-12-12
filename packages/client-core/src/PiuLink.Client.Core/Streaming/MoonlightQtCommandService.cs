using System.Diagnostics;
using System.Net;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;

namespace PiuLink.Client.Core.Streaming;

public sealed record MoonlightQtEngineLocation(bool IsAvailable, string? ExecutablePath, string Detail);

/// <summary>
/// Locates the complete PiuLink runtime packaged with the WPF client.
/// Its pairing certificate and application list are intentionally kept in the
/// Qt engine, rather than sharing the managed in-process streaming identity.
/// </summary>
public sealed class MoonlightQtEngineLocator
{
    public MoonlightQtEngineLocation Locate()
    {
        foreach (var candidate in GetCandidates().Where(path => !string.IsNullOrWhiteSpace(path)))
        {
            var fullPath = Path.GetFullPath(candidate!);
            if (File.Exists(fullPath))
            {
                return new MoonlightQtEngineLocation(true, fullPath, "PiuLink pairing engine is ready.");
            }
        }

        return new MoonlightQtEngineLocation(
            false,
            null,
            "PiuLink pairing engine is missing. Install the complete PiuLink Client package.");
    }

    private static IEnumerable<string?> GetCandidates()
    {
        yield return Environment.GetEnvironmentVariable("PIULINK_MOONLIGHT_QT_EXE_PATH");
        yield return Path.Combine(Path.GetDirectoryName(typeof(MoonlightQtEngineLocator).Assembly.Location) ?? AppContext.BaseDirectory, "moonlight-qt", "PiuLink-Stream.exe");
        yield return Path.Combine(Path.GetDirectoryName(typeof(MoonlightQtEngineLocator).Assembly.Location) ?? AppContext.BaseDirectory, "moonlight-qt", "PiuLink-Moonlight.exe");
    }
}

public sealed class MoonlightQtCommandService
{
    public const string LiveStreamModeReadySignal = "PIULINK_LIVE_STREAM_MODE_READY";
    private const string ReportLiveStreamModeVariable = "PIULINK_REPORT_LIVE_STREAM_MODE";

    public MoonlightQtCommandService(string executablePath)
    {
        ExecutablePath = Path.GetFullPath(executablePath);
        if (!File.Exists(ExecutablePath))
        {
            throw new FileNotFoundException("PiuLink executable was not found.", ExecutablePath);
        }
    }

    public string ExecutablePath { get; }

    public async Task OpenKeyboardMappingsAsync()
    {
        using var process = Process.Start(new ProcessStartInfo
        {
            FileName = ExecutablePath,
            WorkingDirectory = Path.GetDirectoryName(ExecutablePath)!,
            UseShellExecute = false,
            ArgumentList = { "--piulink-key-mappings" },
        });
        if (process is null) throw new InvalidOperationException("无法打开键盘按键映射。");
        using var startupWindow = new CancellationTokenSource(TimeSpan.FromSeconds(2));
        try
        {
            await process.WaitForExitAsync(startupWindow.Token).ConfigureAwait(false);
            if (process.ExitCode != 0)
                throw new InvalidOperationException("当前串流引擎无法打开键盘按键映射，请使用新版 PiuLink 接收引擎。");
        }
        catch (OperationCanceledException) when (startupWindow.IsCancellationRequested) { }
    }

    public Task<MoonlightCommandResult> ListAppsAsync(
        HostEndpoint endpoint,
        TimeSpan timeout,
        CancellationToken cancellationToken = default) =>
        ExecuteAsync(MoonlightCommandBuilder.ListApps(endpoint), timeout, cancellationToken);

    public Task<MoonlightCommandResult> QuitAsync(HostEndpoint endpoint, TimeSpan timeout, CancellationToken cancellationToken = default) =>
        ExecuteAsync(MoonlightCommandBuilder.Quit(endpoint), timeout, cancellationToken);

    public async Task<MoonlightQtStreamSession> LaunchStreamAsync(
        HostEndpoint endpoint,
        string appName,
        StreamProfile profile,
        CancellationToken cancellationToken = default,
        bool sessionDisplayControl = false)
    {
        var channel = new PiuLinkEngineChannel();
        MoonlightQtStreamSession? session = null;
        try
        {
            var arguments = MoonlightCommandBuilder.Stream(endpoint, appName, profile).ToList();
            if (string.Equals(Environment.GetEnvironmentVariable("PIULINK_DEBUG_DISABLE_VSYNC"), "1", StringComparison.Ordinal))
            {
                // Diagnostic-only renderer baseline. It is inserted before
                // host/app positional arguments and never persists a Qt pref.
                arguments.InsertRange(1, ["--no-vsync", "--no-frame-pacing", "--video-decoder", "hardware"]);
            }
            var codecPolicy = AutoCodecPolicy.Decide(endpoint, profile);
            var process = StartInteractiveProcess(arguments, channel.PipeName, profile, endpoint, codecPolicy,
                GameStreamHttpClient.PreparedRequests.GetValueOrDefault(endpoint.Host, ""), sessionDisplayControl: sessionDisplayControl);
            session = new MoonlightQtStreamSession(process, channel);
            using var startupWaitCancellation = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
            var pipeWait = channel.WaitForConnectionAsync(TimeSpan.FromSeconds(10), startupWaitCancellation.Token);
            var processExit = session.WaitForExitAsync(startupWaitCancellation.Token);
            try
            {
                var completed = await Task.WhenAny(pipeWait, processExit).ConfigureAwait(false);
                cancellationToken.ThrowIfCancellationRequested();
                if (completed == processExit)
                {
                    await processExit.ConfigureAwait(false);
                    throw new IOException($"PiuLink exited before opening the stream window ({session.ExitCode}).");
                }

                await pipeWait.ConfigureAwait(false);
                cancellationToken.ThrowIfCancellationRequested();
                if (processExit.IsCompletedSuccessfully)
                {
                    await processExit.ConfigureAwait(false);
                    throw new IOException($"PiuLink exited before opening the stream window ({session.ExitCode}).");
                }
            }
            finally
            {
                startupWaitCancellation.Cancel();
                await Task.WhenAll(pipeWait, processExit)
                    .ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
            }

            return session;
        }
        catch
        {
            if (session is not null)
            {
                await session.DisposeAsync().ConfigureAwait(false);
            }
            else
            {
                await channel.DisposeAsync().ConfigureAwait(false);
            }
            throw;
        }
    }

    // Stock Moonlight.app supports Qt command-line options but has no PiuLink telemetry pipe.
    public Process LaunchExternalStream(HostEndpoint endpoint, string app, StreamProfile profile, string? displayLease = null,
        bool reportLiveStreamMode = false, bool preferSharedRustClient = false) =>
        StartInteractiveProcess(MoonlightCommandBuilder.Stream(endpoint, app, profile, integratedEngine: false), null, profile, endpoint,
            AutoCodecPolicy.Decide(endpoint, profile), displayLease ?? GameStreamHttpClient.PreparedRequests.GetValueOrDefault(endpoint.Host, ""),
            reportLiveStreamMode: reportLiveStreamMode, preferSharedRustClient: preferSharedRustClient);

    public async Task<MoonlightCommandResult> ExecuteAsync(
        IReadOnlyList<string> arguments,
        TimeSpan timeout,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(arguments);
        if (arguments.Count == 0 || arguments.Any(string.IsNullOrWhiteSpace))
        {
            throw new ArgumentException("PiuLink command arguments must not be empty.", nameof(arguments));
        }

        using var process = new Process
        {
            StartInfo = new ProcessStartInfo
            {
                FileName = ExecutablePath,
                WorkingDirectory = Path.GetDirectoryName(ExecutablePath) ?? AppContext.BaseDirectory,
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                RedirectStandardInput = false
            }
        };
        process.StartInfo.Environment["PIULINK_QT_HEADLESS"] = "1";
        foreach (var argument in arguments)
        {
            process.StartInfo.ArgumentList.Add(argument);
        }

        if (!process.Start())
        {
            throw new InvalidOperationException("PiuLink command could not be started.");
        }

        var outputTask = process.StandardOutput.ReadToEndAsync();
        var errorTask = process.StandardError.ReadToEndAsync();
        using var timeoutCancellation = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        timeoutCancellation.CancelAfter(timeout);

        try
        {
            await process.WaitForExitAsync(timeoutCancellation.Token).ConfigureAwait(false);
            return new MoonlightCommandResult(process.ExitCode, await outputTask.ConfigureAwait(false), await errorTask.ConfigureAwait(false));
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
        {
            await StopProcessAsync(process).ConfigureAwait(false);
            return new MoonlightCommandResult(
                -1,
                await outputTask.ConfigureAwait(false),
                $"PiuLink command timed out after {timeout.TotalSeconds:0} seconds.{Environment.NewLine}{await errorTask.ConfigureAwait(false)}");
        }
        finally
        {
            if (!process.HasExited)
            {
                await StopProcessAsync(process).ConfigureAwait(false);
            }
        }
    }

    private static async Task StopProcessAsync(Process process)
    {
        try
        {
            if (!process.HasExited)
            {
                process.Kill(entireProcessTree: true);
            }

            await process.WaitForExitAsync(CancellationToken.None).ConfigureAwait(false);
        }
        catch (InvalidOperationException)
        {
            // The process already exited between the state check and cleanup.
        }
    }

    private static string AutoBitrateRoute(HostEndpoint endpoint)
    {
        if (endpoint.IsTailscaleAddress) return "2";
        if (!IPAddress.TryParse(endpoint.Host, out var address) || IPAddress.IsLoopback(address)) return "0";
        if (address.IsIPv4MappedToIPv6) address = address.MapToIPv4();
        if (address.IsIPv6LinkLocal) return "1";
        var bytes = address.GetAddressBytes();
        if (bytes.Length == 4 && (bytes[0] == 10 || (bytes[0] == 172 && bytes[1] is >= 16 and <= 31)
            || (bytes[0] == 192 && bytes[1] == 168))) return "1";
        return "0";
    }

    private Process StartInteractiveProcess(IReadOnlyList<string> arguments, string? enginePipeName, StreamProfile profile,
        HostEndpoint endpoint, AutoCodecDecision codecPolicy, string displayLease,
        bool sessionDisplayControl = false, bool reportLiveStreamMode = false, bool preferSharedRustClient = false)
    {
        var process = new Process
        {
            StartInfo = new ProcessStartInfo
            {
                FileName = ExecutablePath,
                WorkingDirectory = Path.GetDirectoryName(ExecutablePath) ?? AppContext.BaseDirectory,
                UseShellExecute = false,
                CreateNoWindow = false,
                RedirectStandardOutput = reportLiveStreamMode
            }
        };
        if (reportLiveStreamMode) process.StartInfo.Environment[ReportLiveStreamModeVariable] = "1";
        else process.StartInfo.Environment.Remove(ReportLiveStreamModeVariable);
        if (preferSharedRustClient) process.StartInfo.Environment["PIULINK_MAC_RUST_CLIENT"] = "1";
        else process.StartInfo.Environment.Remove("PIULINK_MAC_RUST_CLIENT");
        process.StartInfo.Environment["PIULINK_QT_HEADLESS"] = "1";
        if (enginePipeName != null) process.StartInfo.Environment["PIULINK_ENGINE_PIPE"] = enginePipeName;
        process.StartInfo.Environment["PIULINK_SESSION_DISPLAY_CONTROL"] = sessionDisplayControl ? "1" : "0";
        process.StartInfo.Environment["PIULINK_AUTO_BITRATE"] = profile.AutoBitrate ? "1" : "0";
        process.StartInfo.Environment["PIULINK_AUTO_BITRATE_ROUTE"] = AutoBitrateRoute(endpoint);
        process.StartInfo.Environment["PIULINK_AUTO_BITRATE_PREFERENCE"] = profile.AutoBitratePreference switch
        {
            "stable" => "1",
            "quality" => "2",
            _ => "0"
        };
        process.StartInfo.Environment["PIULINK_AUTO_BITRATE_HOLD_QUALITY_ON_LOSS"] =
            profile.HoldQualityOnLoss ? "1" : "0";
        process.StartInfo.Environment["PIULINK_CODEC_POLICY"] = codecPolicy.PreferAv1 ? "efficiency" : "balanced";
        process.StartInfo.Environment["PIULINK_DISPLAY_LEASE"] = displayLease;
        if (profile.HostGamepad is "ds5" or "ds4" or "x360") process.StartInfo.Environment["PIULINK_HOST_GAMEPAD"] = profile.HostGamepad;
        else process.StartInfo.Environment.Remove("PIULINK_HOST_GAMEPAD");
        if (profile.ColorRange == "limited") process.StartInfo.Environment["COLOR_RANGE_OVERRIDE"] = "0";
        else if (profile.ColorRange == "full") process.StartInfo.Environment["COLOR_RANGE_OVERRIDE"] = "1";
        foreach (var argument in arguments)
        {
            process.StartInfo.ArgumentList.Add(argument);
        }

        if (!process.Start())
        {
            process.Dispose();
            throw new InvalidOperationException("PiuLink stream process could not be started.");
        }

        return process;
    }
}

public sealed class MoonlightQtStreamSession : IStreamSession
{
    private readonly Process _process;
    private readonly PiuLinkEngineChannel _channel;
    private readonly Task _completion;

    internal MoonlightQtStreamSession(Process process, PiuLinkEngineChannel channel)
    {
        _process = process;
        _channel = channel;
        _completion = MonitorAsync();
    }

    public PiuLinkEngineChannel Channel => _channel;
    public int ExitCode { get; private set; } = -1;

    public async Task RequestStopAsync()
    {
        try
        {
            if (_completion.IsCompleted) return;
            _process.Refresh();
            if (OperatingSystem.IsWindows() && _process.CloseMainWindow())
            {
                await _completion.WaitAsync(TimeSpan.FromMilliseconds(750)).ConfigureAwait(false);
                return;
            }
        }
        catch (TimeoutException)
        {
            // A hung renderer still needs to release the local session.
        }
        catch (InvalidOperationException) when (_completion.IsCompleted)
        {
            return;
        }
        Stop();
    }

    public void Stop()
    {
        try
        {
            if (!_process.HasExited)
            {
                _process.Kill(entireProcessTree: true);
            }
        }
        catch (InvalidOperationException)
        {
            // The process ended between checking and stopping it.
        }
    }

    public Task WaitForExitAsync(CancellationToken token = default) => _completion.WaitAsync(token);

    public int MousePosition(short x, short y, short width, short height) => 0;
    public int MouseMove(short x, short y) => 0;
    public int MouseButton(int action, int button) => 0;
    public int Scroll(short amount) => 0;
    public int HScroll(short amount) => 0;
    public int Keyboard(short key, int action, byte modifiers) => 0;

    public async ValueTask DisposeAsync()
    {
        Stop();
        try
        {
            await _completion.ConfigureAwait(false);
        }
        catch (InvalidOperationException)
        {
            // Process cleanup raced with its normal exit.
        }
        _process.Dispose();
        await _channel.DisposeAsync().ConfigureAwait(false);
    }

    private async Task MonitorAsync()
    {
        try
        {
            await _process.WaitForExitAsync().ConfigureAwait(false);
            ExitCode = _process.ExitCode;
        }
        catch (InvalidOperationException)
        {
            // A startup failure is reported by the caller that created us.
        }
    }
}
