using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Storage;
using PiuLink.Client.Core.Streaming;
using System.IO.Pipes;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

if (Environment.GetEnvironmentVariable("PIULINK_TEST_PROTECTED_SIGNER") is { } signerMode && args.Length >= 3)
{
    bool qt = args[0] == "--piulink-access-sign";
    var transcript = qt ? args[1..] : args;
    if (!transcript.SequenceEqual([new string('A', 64), new string('B', 64), new string('C', 64)])) return 17;
    if ((qt && signerMode != "qt-available") || (!qt && signerMode == "unavailable")) return 19;
    Console.WriteLine(qt ? """{"key":"AQ==","signature":"Ag=="}""" : """{"key":"Aw==","signature":"BA=="}""");
    return 0;
}

if (args.Length > 2 && args[0] == "stream" &&
    Environment.GetEnvironmentVariable("PIULINK_TEST_EXTERNAL_LEASE_RECORD") is { } leaseRecord)
{
    await File.WriteAllTextAsync(leaseRecord, $"{args[^2]}|{Environment.GetEnvironmentVariable("PIULINK_DISPLAY_LEASE")}");
    return 0;
}

if (args.FirstOrDefault() == "stream" && Environment.GetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER") is { } helperMode &&
    Environment.GetEnvironmentVariable("PIULINK_ENGINE_PIPE") is { } pipeName)
{
    if (Environment.GetEnvironmentVariable("PIULINK_TEST_STREAM_PID_PATH") is { } pidPath)
        await File.WriteAllTextAsync(pidPath, Environment.ProcessId.ToString());
    if (helperMode == "early-exit") return 17;
    if (helperMode == "late-exit")
    {
        await Task.Delay(650);
        return 17;
    }
    if (helperMode == "missing-pipe") await Task.Delay(Timeout.InfiniteTimeSpan);
    if (Environment.GetEnvironmentVariable("PIULINK_TEST_CODEC_RECORD") is { } resultPath)
        await File.WriteAllTextAsync(resultPath, $"{Environment.GetEnvironmentVariable("PIULINK_CODEC_POLICY")}|{Environment.GetEnvironmentVariable("PIULINK_HOST_GAMEPAD")}");
    if (Environment.GetEnvironmentVariable("PIULINK_TEST_AUTO_RATE_RECORD") is { } autoRatePath)
        await File.WriteAllTextAsync(autoRatePath,
            Environment.GetEnvironmentVariable("PIULINK_AUTO_BITRATE_HOLD_QUALITY_ON_LOSS") ?? "<missing>");
    using var pipe = new NamedPipeClientStream(".", pipeName, PipeDirection.InOut, PipeOptions.Asynchronous);
    await pipe.ConnectAsync(5000);
    await pipe.ReadAsync(new byte[1]);
    return 0;
}

if (args is ["--game-stream-shutdown"])
{
    await CompanionTests.VerifyGameStreamShutdown();
    Console.WriteLine("PASS Direct GameStream cancel keeps the paired HTTPS route and confirms idle.");
    return 0;
}

if (args is ["--linux-pulse-microphone-loopback"])
{
    await GameStreamHostProbeTests.MicrophoneLoopback(null, linuxPulse: true);
    await GameStreamHostProbeTests.MicrophoneLoopback(null, linuxPulse: true, backend: "usbip");
    Console.WriteLine("Private PulseAudio capture, 500 Hz PCM, paired TLS/ACK and recording cancellation passed.");
    return 0;
}

var tests = new (string Name, Func<Task> Run)[]
{
    ("Transient invitation lookup falls back to P2P and respects caller cancellation", TestInviteDirectoryFallback),
    ("Windows device identity produces verifiable signatures without exporting its key", DeviceKeyTests.Run),
    ("Matches Host companion contract and preserves desktop preferences", CompanionTests.Run),
    ("Changes a live stream only after the Host confirms the requested mode", CompanionTests.VerifyLiveStreamModes),
    ("Switches and resizes live displays by their confirmed session identity", CompanionTests.VerifyLiveDisplays),
    ("Reads a validated companion port from serverinfo with a legacy fallback", CompanionTests.VerifyCompanionAdvertisement),
    ("Times out on incomplete serverinfo without treating caller cancellation as timeout", CompanionTests.IncompleteServerInfo),
    ("macOS retries a read-only serverinfo request after a stale network route", CompanionTests.RetryMacRouteRefresh),
    ("Clipboard keeps newer copies and does not echo remotely applied text", StreamClipboardTests.Run),
    ("Clipboard discovery carries no text and exchange uses its exact prepared session", CompanionTests.VerifyClipboardSession),
    ("Live stream mode uses paired HTTPS, the prepared session, and exact output acknowledgement", CompanionTests.VerifyLiveStreamMode),
    ("Physical mode uses advertised same-refresh choices and confirms both desktop and encoder", CompanionTests.VerifyLivePhysicalDisplay),
    ("Virtual desktop resize requires combined capability and confirms desktop and encoder", CompanionTests.VerifyLiveVirtualDisplayMode),
    ("Virtual screens use session-scoped create, advertised capture, and owned removal", CompanionTests.VerifyLiveVirtualDisplays),
    ("Windows Super Screen enters and exits on the same paired session", CompanionTests.VerifyWindowsSuperScreen),
    ("macOS unlock is bound to the authenticated host and certificate", CompanionTests.VerifyBoundUnlock),
    ("Live display and microphone requests carry a known byte count", CompanionTests.CompanionJsonHasContentLength),
    ("Microphone sends real PCM over paired TLS and waits for the Host ACK", GameStreamHostProbeTests.MicrophoneLoopback),
    ("File registration uses the Windows TLS v2 companion contract", CompanionTests.VerifyFileTransferRegistration),
    ("Invite uploads require the exact active sidecar and its isolated listener", PairedFileSenderTests.VerifyInviteFileRoute),
    ("Direct uploads verify the selected custom GameStream endpoint before authorizing transfer", PairedFileSenderTests.VerifyDirectFileRouteUsesSelectedHost),
    ("Wake address is read through the paired HTTPS identity", CompanionTests.VerifyPairedWakeAddress),
    ("LAN discovery retains a valid Host alongside a malformed response", CompanionTests.DiscoverMixedResponses),
    ("Verifies HTTP XML status, quit, fast 409 failure, bounded discovery, and identity disposal", CompanionTests.VerifyBugfixContracts),
    ("Direct GameStream cancel keeps the paired HTTPS route and confirms idle", CompanionTests.VerifyGameStreamShutdown),
    ("Direct GameStream app list uses the paired HTTPS route", CompanionTests.VerifyGameStreamAppList),
    ("Headless GameStream probe reads only the existing paired identity and HTTPS app list", GameStreamHostProbeTests.Run),
    ("Qt child receives the selected codec and validated per-host gamepad policy", TestQtCodecEnvironment),
    ("Local protected device signer is used only when the established Qt signer fails", TestProtectedDeviceSigner),
    ("External Qt receives only the lease selected for its exact endpoint", TestExternalDisplayLease),
    ("Loss hold setting remains opt-in across saved profiles and reaches Qt", TestHoldQualityOnLossSetting),
    ("Qt startup races pipe readiness, child exit, and cancellation", TestQtStartupRace),
    ("Parses DNS host with default port", ParseDnsHost),
    ("Parses host with explicit port", ParseHostPort),
    ("Parses bracketed IPv6", ParseIpv6),
    ("Rejects URL input", RejectUrl),
    ("Host invitation matches the directory protocol and supports explicit HTTPS services", TestHostInvitation),
    ("Explicit LAN invitation ports never use alternate ports, cached routes or P2P", CompanionTests.VerifyExactInviteEndpoints),
    ("Presentation links open only the HTTPS presentation route", TestPresentationInvitation),
    ("Recognizes Tailscale IPv4", RecognizeTailscaleIpv4),
    ("Recognizes Tailscale IPv6", RecognizeTailscaleIpv6),
    ("Recognizes Tailscale MagicDNS", RecognizeTailscaleDns),
    ("Locates packaged Qt Moonlight engine", LocateQtMoonlightEngine),
    ("Builds stream preferences", BuildStreamCommand),
    ("Validates stream range", ValidateStreamRange),
    ("Parses Moonlight app list", ParseAppList),
    ("Persists hosts locally", PersistHosts),
    ("Rejects invalid writes without losing saved hosts", InvalidWritesPreserveHosts)
    ,("Reconnect policy distinguishes abnormal and user exits", ReconnectPolicy)
    ,("Serializes validated PiuLink engine commands", PiuLinkEngineCommands)
    ,("Parses complete PiuLink engine telemetry", PiuLinkEngineTelemetry)
    ,("Exchanges commands and telemetry over the engine pipe", PiuLinkEnginePipe)
    ,("Video throughput history uses a 60-second diagnostic window", ThroughputHistory)
    ,("Auto codec policy separates efficiency and latency routes", AutoCodecSelection)
    ,("Parses Host Wake-on-LAN and PiuLink capabilities", ParseHostCapabilities)
    ,("Builds a valid Wake-on-LAN magic packet", WakeOnLanPacket)
    ,("Stores and removes per-host auto-unlock credentials safely", UnlockCredentialStoreRoundTrip)
};

var failures = 0;
foreach (var test in tests)
{
    try
    {
        await test.Run();
        Console.WriteLine($"PASS {test.Name}");
    }
    catch (Exception exception)
    {
        failures++;
        Console.Error.WriteLine($"FAIL {test.Name}: {exception}");
    }
}

Console.WriteLine($"{tests.Length - failures}/{tests.Length} tests passed.");
return failures == 0 ? 0 : 1;

static Task TestPresentationInvitation()
{
    var suffix = $"{new string('a', 64)}.{new string('b', 64)}.present";
    Equal(8443, PresentationInvite.Parse($"https://relay.example:8443/piulink/web#{suffix}")?.Port ?? 0);
    True(PresentationInvite.Parse($"http://relay.example/piulink/web#{suffix}") == null);
    True(PresentationInvite.Parse($"https://user@relay.example/piulink/web#{suffix}") == null);
    True(PresentationInvite.Parse($"https://relay.example/piulink/web?unused=1#{suffix}") == null);
    True(PresentationInvite.Parse($"https://relay.example/piulink/join#{suffix}") == null);
    return Task.CompletedTask;
}

static Task ReconnectPolicy()
{
    True(StreamReconnectPolicy.ShouldReconnect(1, false, 0));
    True(StreamReconnectPolicy.ShouldReconnect(-1, false, 2));
    True(!StreamReconnectPolicy.ShouldReconnect(0, false, 0));
    True(!StreamReconnectPolicy.ShouldReconnect(1, true, 0));
    True(!StreamReconnectPolicy.ShouldReconnect(1, false, 3));
    Equal(TimeSpan.FromSeconds(2), StreamReconnectPolicy.DelayForAttempt(0));
    Equal(TimeSpan.FromSeconds(10), StreamReconnectPolicy.DelayForAttempt(2));
    return Task.CompletedTask;
}

static Task ThroughputHistory()
{
    var throughput = new VideoThroughputHistory();
    var healthy = Telemetry(loss: 0, jitter: 0, rtt: 15, variance: 2) with { ReceivedMbps = 19 };
    throughput.Observe(healthy, 0);
    throughput.Observe(healthy with { ReceivedMbps = 600 }, 1000);
    throughput.Observe(healthy, 2000);
    Equal(19000, throughput.HistoricalThroughputKbps);
    throughput.Observe(healthy with { ReceivedMbps = 0 }, 62000);
    Equal(0, throughput.HistoricalThroughputKbps);
    Equal("balanced", StreamProfile.Default.AutoBitratePreference);
    (StreamProfile.Default with { AutoBitratePreference = "stable" }).Validate();
    Throws<ArgumentException>(() => (StreamProfile.Default with { AutoBitratePreference = "invalid" }).Validate());
    return Task.CompletedTask;
}

static async Task TestQtCodecEnvironment()
{
    var result = Path.Combine(Path.GetTempPath(), "piulink-codec-" + Guid.NewGuid().ToString("N"));
    var previous = Environment.GetEnvironmentVariable("PIULINK_TEST_CODEC_RECORD");
    var previousMode = Environment.GetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER");
    var inheritedGamepad = Environment.GetEnvironmentVariable("PIULINK_HOST_GAMEPAD");
    Environment.SetEnvironmentVariable("PIULINK_HOST_GAMEPAD", "ds4");
    Environment.SetEnvironmentVariable("PIULINK_TEST_CODEC_RECORD", result);
    Environment.SetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER", "pipe-ready");
    try
    {
        var engine = new MoonlightQtCommandService(Path.Combine(AppContext.BaseDirectory,
            "PiuLink.Client.Core.Tests" + (OperatingSystem.IsWindows() ? ".exe" : "")));
        var profile = StreamProfile.Default with { Resolution = "1920x1080", VideoCodec = "auto" };
        foreach (var (host, settings, expected) in new[] { ("100.64.0.10", profile, "efficiency|"),
                 ("192.168.1.10", profile with { HostGamepad = "ds5" }, "balanced|ds5"),
                 ("100.64.0.10", profile with { VideoCodec = "H.264", HostGamepad = "unsupported" }, "balanced|") })
        {
            await using var child = await engine.LaunchStreamAsync(HostEndpoint.Parse(host), "Desktop", settings);
            Equal(expected, await File.ReadAllTextAsync(result));
        }
    }
    finally
    {
        Environment.SetEnvironmentVariable("PIULINK_HOST_GAMEPAD", inheritedGamepad);
        Environment.SetEnvironmentVariable("PIULINK_TEST_CODEC_RECORD", previous);
        Environment.SetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER", previousMode);
        File.Delete(result);
    }
}

static async Task TestProtectedDeviceSigner()
{
    const string variable = "PIULINK_TEST_PROTECTED_SIGNER";
    string? previous = Environment.GetEnvironmentVariable(variable);
    var executable = Path.Combine(AppContext.BaseDirectory,
        "PiuLink.Client.Core.Tests" + (OperatingSystem.IsWindows() ? ".exe" : ""));
    var engine = new MoonlightQtCommandService(executable);
    using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(10));
    Task<(byte[] Key, byte[] Signature)> Sign(MoonlightQtCommandService? fallback) =>
        UnixAccessTarget.SignWithProtectedKeyAsync(engine, fallback, new string('A', 64), new string('B', 64),
            new string('C', 64), timeout.Token);
    try
    {
        Environment.SetEnvironmentVariable(variable, "qt-available");
        var established = await Sign(engine);
        Equal((byte)1, established.Key.Single());
        Equal((byte)2, established.Signature.Single());

        Environment.SetEnvironmentVariable(variable, "fallback-required");
        var fallback = await Sign(engine);
        Equal((byte)3, fallback.Key.Single());
        Equal((byte)4, fallback.Signature.Single());
        await ThrowsAsync<IOException>(() => Sign(null));

        Environment.SetEnvironmentVariable(variable, "unavailable");
        await ThrowsAsync<IOException>(() => Sign(engine));
    }
    finally
    {
        Environment.SetEnvironmentVariable(variable, previous);
    }
}

static async Task TestExternalDisplayLease()
{
    var result = Path.Combine(Path.GetTempPath(), "piulink-external-lease-" + Guid.NewGuid().ToString("N"));
    var previous = Environment.GetEnvironmentVariable("PIULINK_TEST_EXTERNAL_LEASE_RECORD");
    Environment.SetEnvironmentVariable("PIULINK_TEST_EXTERNAL_LEASE_RECORD", result);
    var endpoint = HostEndpoint.Parse("same-host.example:49189");
    var alternate = HostEndpoint.Parse("same-host.example:49289");
    string lease = Guid.NewGuid().ToString();
    string legacy = Guid.NewGuid().ToString();
    GameStreamHttpClient.PreparedRequests[endpoint.Host] = legacy;
    try
    {
        var receiver = new MoonlightQtCommandService(Path.Combine(AppContext.BaseDirectory,
            "PiuLink.Client.Core.Tests" + (OperatingSystem.IsWindows() ? ".exe" : "")));
        foreach (var (target, value, expected) in new[]
        {
            (endpoint, lease, lease),
            (alternate, "", ""),
            (alternate, (string?)null, legacy)
        })
        {
            using var child = receiver.LaunchExternalStream(target, "Desktop", StreamProfile.Default, value);
            await child.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(5));
            Equal(0, child.ExitCode);
            Equal($"{target.MoonlightTarget}|{expected}", await File.ReadAllTextAsync(result));
        }
    }
    finally
    {
        GameStreamHttpClient.PreparedRequests.TryRemove(endpoint.Host, out _);
        Environment.SetEnvironmentVariable("PIULINK_TEST_EXTERNAL_LEASE_RECORD", previous);
        File.Delete(result);
    }
}

static async Task TestHoldQualityOnLossSetting()
{
    var options = new JsonSerializerOptions(JsonSerializerDefaults.Web);
    var oldProfile = JsonSerializer.SerializeToNode(StreamProfile.Default, options)!.AsObject();
    oldProfile.Remove("holdQualityOnLoss");
    var restoredOld = oldProfile.Deserialize<StreamProfile>(options)!;
    Equal(false, restoredOld.HoldQualityOnLoss);
    var saved = StreamProfile.Default with { HoldQualityOnLoss = true };
    var roundTrip = JsonSerializer.Deserialize<StreamProfile>(JsonSerializer.Serialize(saved, options), options)!;
    Equal(true, roundTrip.HoldQualityOnLoss);

    var result = Path.Combine(Path.GetTempPath(), "piulink-hold-quality-" + Guid.NewGuid().ToString("N"));
    var previous = Environment.GetEnvironmentVariable("PIULINK_TEST_AUTO_RATE_RECORD");
    var previousMode = Environment.GetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER");
    Environment.SetEnvironmentVariable("PIULINK_TEST_AUTO_RATE_RECORD", result);
    Environment.SetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER", "pipe-ready");
    try
    {
        var engine = new MoonlightQtCommandService(Path.Combine(AppContext.BaseDirectory,
            "PiuLink.Client.Core.Tests" + (OperatingSystem.IsWindows() ? ".exe" : "")));
        foreach (var (profile, expected) in new[] { (saved, "1"), (saved with { HoldQualityOnLoss = false }, "0") })
        {
            await using var child = await engine.LaunchStreamAsync(HostEndpoint.Parse("192.168.1.10"), "Desktop", profile);
            Equal(expected, await File.ReadAllTextAsync(result));
        }
    }
    finally
    {
        Environment.SetEnvironmentVariable("PIULINK_TEST_AUTO_RATE_RECORD", previous);
        Environment.SetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER", previousMode);
        if (File.Exists(result)) File.Delete(result);
    }
}

static async Task TestQtStartupRace()
{
    var engine = new MoonlightQtCommandService(Path.Combine(AppContext.BaseDirectory,
        "PiuLink.Client.Core.Tests" + (OperatingSystem.IsWindows() ? ".exe" : "")));
    var endpoint = HostEndpoint.Parse("192.168.1.10");
    var profile = StreamProfile.Default with { Resolution = "1920x1080" };
    var previousMode = Environment.GetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER");
    var previousPidPath = Environment.GetEnvironmentVariable("PIULINK_TEST_STREAM_PID_PATH");
    var pidPath = Path.Combine(Path.GetTempPath(), "piulink-stream-child-" + Guid.NewGuid().ToString("N"));
    Environment.SetEnvironmentVariable("PIULINK_TEST_STREAM_PID_PATH", pidPath);
    try
    {
        Environment.SetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER", "pipe-ready");
        var readyTimer = System.Diagnostics.Stopwatch.StartNew();
        await using (var ready = await engine.LaunchStreamAsync(endpoint, "Desktop", profile))
        {
            True(ready.Channel.IsConnected);
        }
        Console.WriteLine($"  Qt pipe-ready startup: {readyTimer.Elapsed.TotalMilliseconds:0} ms");

        Environment.SetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER", "early-exit");
        var exitTimer = System.Diagnostics.Stopwatch.StartNew();
        var exit = await ThrowsAsync<IOException>(() => engine.LaunchStreamAsync(endpoint, "Desktop", profile));
        True(exit.Message.Contains("(17)", StringComparison.Ordinal));
        Console.WriteLine($"  Qt immediate-exit detection: {exitTimer.Elapsed.TotalMilliseconds:0} ms");

        Environment.SetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER", "late-exit");
        var delayedExitTimer = System.Diagnostics.Stopwatch.StartNew();
        var delayedExit = await ThrowsAsync<IOException>(() => engine.LaunchStreamAsync(endpoint, "Desktop", profile));
        True(delayedExit.Message.Contains("(17)", StringComparison.Ordinal));
        True(delayedExitTimer.Elapsed < TimeSpan.FromSeconds(3));
        Console.WriteLine($"  Qt 650 ms post-start exit detection: {delayedExitTimer.Elapsed.TotalMilliseconds:0} ms");

        Environment.SetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER", "missing-pipe");
        using var cancellation = new CancellationTokenSource();
        var cancelTimer = System.Diagnostics.Stopwatch.StartNew();
        var missingPipe = engine.LaunchStreamAsync(endpoint, "Desktop", profile, cancellation.Token);
        await WaitUntilAsync(() => File.Exists(pidPath), TimeSpan.FromSeconds(3));
        cancellation.Cancel();
        await ThrowsAsync<OperationCanceledException>(() => missingPipe);
        True(cancelTimer.Elapsed < TimeSpan.FromSeconds(2));
        True(File.Exists(pidPath));
        var childId = int.Parse(await File.ReadAllTextAsync(pidPath));
        await WaitUntilAsync(() =>
        {
            try { using var child = System.Diagnostics.Process.GetProcessById(childId); return child.HasExited; }
            catch (ArgumentException) { return true; }
        }, TimeSpan.FromSeconds(2));
    }
    finally
    {
        Environment.SetEnvironmentVariable("PIULINK_TEST_STREAM_HELPER", previousMode);
        Environment.SetEnvironmentVariable("PIULINK_TEST_STREAM_PID_PATH", previousPidPath);
        File.Delete(pidPath);
    }
}

static Task AutoCodecSelection()
{
    var local = HostEndpoint.Parse("192.168.1.20");
    var tailscale = HostEndpoint.Parse("100.100.20.30");
    var fullHd = new StreamProfile("1920x1080", 60, 20000, "fullscreen", "auto", false, true);
    var fourK = fullHd with { Resolution = "3840x2160", BitrateKbps = 60000 };
    Equal(AutoCodecMode.Balanced, AutoCodecPolicy.Decide(local, fullHd).Mode);
    Equal("auto:local-low-latency", AutoCodecPolicy.Decide(local, fullHd).Reason);
    Equal(AutoCodecMode.Efficiency, AutoCodecPolicy.Decide(tailscale, fullHd).Mode);
    Equal("auto:tailscale", AutoCodecPolicy.Decide(tailscale, fullHd).Reason);
    Equal(AutoCodecMode.Efficiency, AutoCodecPolicy.Decide(local, fourK).Mode);
    Equal("auto:high-resolution", AutoCodecPolicy.Decide(local, fourK).Reason);
    Equal("manual:H.264", AutoCodecPolicy.Decide(local, fullHd with { VideoCodec = "H.264" }).Reason);
    return Task.CompletedTask;
}

static Task ParseHostCapabilities()
{
    const string xml = "<root><appversion>7.1.431.-1</appversion><HttpsPort>47984</HttpsPort><ServerCodecModeSupport>257</ServerCodecModeSupport><currentgame>0</currentgame><PairStatus>1</PairStatus><mac>00:11:22:AA:BB:CC</mac><piulink_control>1</piulink_control></root>";
    var info = GameStreamHttpClient.ParseServerInfo(xml);
    Equal("00:11:22:AA:BB:CC", info.MacAddress);
    True(info.SupportsPiuLinkControl);
    return Task.CompletedTask;
}

static Task WakeOnLanPacket()
{
    var packet = WakeOnLanService.CreateMagicPacket("00:11:22:AA:BB:CC");
    Equal(102, packet.Length);
    True(packet.Take(6).All(value => value == 0xFF));
    var mac = Convert.FromHexString("001122AABBCC");
    for (var offset = 6; offset < packet.Length; offset += 6)
        True(packet.AsSpan(offset, 6).SequenceEqual(mac));
    Throws<FormatException>(() => WakeOnLanService.CreateMagicPacket("not-a-mac"));
    Throws<FormatException>(() => WakeOnLanService.CreateMagicPacket("00:00:00:00:00:00"));
    Throws<FormatException>(() => WakeOnLanService.CreateMagicPacket("01:11:22:33:44:55"));
    Throws<FormatException>(() => WakeOnLanService.CreateMagicPacket("xyz 00:11:22:33:44:55"));
    Equal("192.168.1.255", WakeOnLanService.SubnetBroadcast(
        System.Net.IPAddress.Parse("192.168.1.42"),
        System.Net.IPAddress.Parse("255.255.255.0"))?.ToString());
    Equal(null, WakeOnLanService.SubnetBroadcast(
        System.Net.IPAddress.Parse("192.168.1.42"),
        System.Net.IPAddress.Parse("255.255.255.255")));
    return Task.CompletedTask;
}

static PiuLinkEngineTelemetry Telemetry(double loss, double jitter, int rtt, int variance) =>
    new(1, 1, "streaming", "HEVC", 80000, 80000, 80000, 60,
        true, true, "active-full", 60, loss, jitter, rtt, variance, 1, 1);

static Task ParseDnsHost()
{
    var endpoint = HostEndpoint.Parse("gaming-pc.tail1234.ts.net");
    Equal("gaming-pc.tail1234.ts.net", endpoint.Host);
    Equal(48989, endpoint.Port);
    Equal("gaming-pc.tail1234.ts.net:48989", endpoint.MoonlightTarget);

    var customEndpoint = HostEndpoint.Parse("gaming-pc.tail1234.ts.net", 49100);
    Equal(49100, customEndpoint.Port);
    Equal("gaming-pc.tail1234.ts.net:49100", customEndpoint.MoonlightTarget);

    var explicitOverride = HostEndpoint.Parse("192.168.1.50:47989", 49100);
    Equal(47989, explicitOverride.Port);
    Equal("192.168.1.50:47989", explicitOverride.MoonlightTarget);

    var standardEndpoints = HostEndpoint.StandardEndpoints("192.168.1.50", 49100).ToArray();
    SequenceEqual(
        [new HostEndpoint("192.168.1.50", 49100), new HostEndpoint("192.168.1.50", 48989), new HostEndpoint("192.168.1.50", 47989)],
        standardEndpoints);
    return Task.CompletedTask;
}

static Task ParseHostPort()
{
    var endpoint = HostEndpoint.Parse("192.168.1.50:48000");
    Equal("192.168.1.50", endpoint.Host);
    Equal(48000, endpoint.Port);
    Equal("192.168.1.50:48000", endpoint.MoonlightTarget);
    return Task.CompletedTask;
}

static Task ParseIpv6()
{
    var endpoint = HostEndpoint.Parse("[fd00::20]:48000");
    Equal("fd00::20", endpoint.Host);
    Equal(48000, endpoint.Port);
    Equal("[fd00::20]:48000", endpoint.MoonlightTarget);
    Equal("[fd00::20]:48989", HostEndpoint.Parse("fd00::20").MoonlightTarget);
    Throws<FormatException>(() => HostEndpoint.Parse("[example.com]:48000"));
    Throws<FormatException>(() => HostEndpoint.Parse("--help"));
    return Task.CompletedTask;
}

static Task RejectUrl()
{
    Throws<FormatException>(() => HostEndpoint.Parse("https://192.168.1.50"));
    return Task.CompletedTask;
}

static async Task TestHostInvitation()
{
    var id = Guid.Parse("12345678-1234-1234-1234-123456789abc");
    var invitation = PiuLink.Rendezvous.HostInvite.FromOwner(new string('a', 64), id);
    Equal("459617d8c4ee175243e93401e6f519aac468220ae2e04d14fae2457320c2ff53", invitation.Room);
    True(PiuLink.Rendezvous.HostInvite.Parse(invitation.Link) == invitation);
    var selfHosted = PiuLink.Rendezvous.HostInvite.FromOwner(new string('a', 64), id, "https://example.test/piulink/");
    True(PiuLink.Rendezvous.HostInvite.Parse(selfHosted.Link) == selfHosted);
    Throws<FormatException>(() => PiuLink.Rendezvous.HostInvite.Parse(selfHosted.Link.Replace("https:", "http:")));
    var access = invitation.WithDeviceAccess(new string('a', 64), new string('B', 64),
        new[] { System.Net.IPAddress.Parse("192.168.1.8"), System.Net.IPAddress.Parse("100.70.102.126"),
            System.Net.IPAddress.Parse("fd7a:115c:a1e0::123"), System.Net.IPAddress.Parse("203.0.113.4") });
    True(PiuLink.Rendezvous.HostInvite.Parse(access.Link) == access);
    Equal("192.168.1.8~100.70.102.126~fd7a:115c:a1e0::123", access.LocalHints);
    True(!string.Equals(access.AccessSecret, access.Room, StringComparison.OrdinalIgnoreCase));
    True(!access.IsDirectOnly);
    var explicitInvite = access with { LocalHints = "192.168.1.8:1024~[fd7a:115c:a1e0::123]:65514~100.70.102.126" };
    var parsed = PiuLink.Rendezvous.HostInvite.Parse(explicitInvite.Link);
    True(explicitInvite == parsed && parsed.IsDirectOnly);
    foreach (var invalid in new[]
    {
        "192.168.1.8:1023", "192.168.1.8:65515", "192.168.1.8:", "192.168.1.8:+49189",
        "192.168.000.8:49189", "192.168.1.8:%34", "[192.168.1.8]:49189",
        "fd00::1:65514", "[fd00::1%0]:49189", "fd00::1%7", "[::ffff:192.168.1.8]:49189",
        "[2001:db8::1]:49189", "127.0.0.1:49189", "203.0.113.4:49189",
        "192.168.1.8:49189~", string.Join('~', Enumerable.Repeat("192.168.1.8:49189", 5))
    })
        Throws<FormatException>(() => PiuLink.Rendezvous.HostInvite.Parse((access with { LocalHints = invalid }).Link));
    Throws<FormatException>(() => PiuLink.Rendezvous.HostInvite.Parse(access.Link.Replace("192.168.1.8", "127.0.0.1")));
    Throws<FormatException>(() => PiuLink.Rendezvous.HostInvite.Parse(access.Link.Replace("192.168.1.8", "example.test")));
    Throws<FormatException>(() => PiuLink.Rendezvous.HostInvite.Parse(invitation.Link[..^1]));
    True(!PiuLink.Rendezvous.HostInvite.IsCandidate(System.Net.IPAddress.Parse("::ffff:127.0.0.1")));
    True(!PiuLink.Rendezvous.HostInvite.IsCandidate(System.Net.IPAddress.Parse("169.254.1.1")));
    Equal("[fd00::20]:48000", (await HostEndpoint.ResolveAsync("[fd00::20]:48000")).MoonlightTarget);
}

static async Task TestInviteDirectoryFallback()
{
    var listener = new System.Net.Sockets.TcpListener(System.Net.IPAddress.Loopback, 0);
    listener.Start();
    try
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        var refusedHandshake = Task.Run(async () =>
        {
            using var connection = await listener.AcceptTcpClientAsync(timeout.Token);
            // An interrupted directory connection must still reach the independent P2P path.
        });
        var port = ((System.Net.IPEndPoint)listener.LocalEndpoint).Port;
        var invite = new PiuLink.Rendezvous.HostInvite(new string('0', 64), Guid.Empty, $"https://127.0.0.1:{port}/piulink/");
        int calls = 0;
        Task<string> Punch(CancellationToken token)
        {
            token.ThrowIfCancellationRequested();
            calls++;
            return Task.FromResult("127.0.0.2");
        }

        Equal("127.0.0.2", await invite.ResolveAsync(null, timeout.Token, Punch));
        await refusedHandshake;
        Equal(1, calls);
        using var cancelled = new CancellationTokenSource();
        cancelled.Cancel();
        try
        {
            await invite.ResolveAsync(null, cancelled.Token, Punch);
            throw new InvalidOperationException("The canceled lookup should have stopped.");
        }
        catch (OperationCanceledException) when (cancelled.IsCancellationRequested) { }
        Equal(1, calls);
    }
    finally { listener.Stop(); }
}

static Task RecognizeTailscaleIpv4()
{
    True(HostEndpoint.Parse("100.100.20.30").IsTailscaleAddress);
    True(!HostEndpoint.Parse("192.168.50.30").IsTailscaleAddress);
    return Task.CompletedTask;
}

static Task RecognizeTailscaleIpv6()
{
    True(HostEndpoint.Parse("fd7a:115c:a1e0::2d3b:667f").IsTailscaleAddress);
    True(!HostEndpoint.Parse("fd00::20").IsTailscaleAddress);
    return Task.CompletedTask;
}

static Task RecognizeTailscaleDns()
{
    True(HostEndpoint.Parse("gaming-pc.tail1234.ts.net").IsTailscaleAddress);
    return Task.CompletedTask;
}

static Task LocateQtMoonlightEngine()
{
    var original = Environment.GetEnvironmentVariable("PIULINK_MOONLIGHT_QT_EXE_PATH");
    var directory = Path.Combine(Path.GetTempPath(), $"piulink-qt-engine-{Guid.NewGuid():N}");
    Directory.CreateDirectory(directory);
    var executable = Path.Combine(directory, "PiuLink-Moonlight.exe");
    try
    {
        File.WriteAllBytes(executable, []);
        Environment.SetEnvironmentVariable("PIULINK_MOONLIGHT_QT_EXE_PATH", executable);
        var location = new MoonlightQtEngineLocator().Locate();
        True(location.IsAvailable);
        Equal(Path.GetFullPath(executable), location.ExecutablePath);
    }
    finally
    {
        Environment.SetEnvironmentVariable("PIULINK_MOONLIGHT_QT_EXE_PATH", original);
        Directory.Delete(directory, recursive: true);
    }

    return Task.CompletedTask;
}

static Task BuildStreamCommand()
{
    var profile = new StreamProfile("2560x1440", 120, 50000, "borderless", "HEVC", true, false);
    var command = MoonlightCommandBuilder.Stream(HostEndpoint.Parse("100.80.1.2"), "Desktop", profile);
    True(command.Contains("--resolution"));
    True(command.Contains("2560x1440"));
    True(command.Contains("--hdr"));
    True(command.Contains("--no-absolute-mouse"));
    True(command.Contains("--game-optimization"));
    True(command.Contains("--gamepad-deadzone"));
    True(command.Contains("7"));
    Equal("Desktop", command[^1]);

    var customized = profile with
    {
        ShowPerformanceOverlay = false,
        EnableVsync = false,
        FramePacing = true,
        AudioConfiguration = "5.1-surround",
        MultiController = false,
        PlayAudioOnHost = true,
        MuteOnFocusLoss = true,
        BackgroundGamepad = true,
        SwapGamepadFaceButtons = true,
        EnableYuv444 = true,
        CaptureSystemKeys = "always",
        GamepadDeadzonePercent = 15
    };
    var customizedCommand = MoonlightCommandBuilder.Stream(HostEndpoint.Parse("pc.local"), "Desktop", customized);
    var external = MoonlightCommandBuilder.Stream(HostEndpoint.Parse("pc.local"), "Desktop", customized, integratedEngine: false);
    True(!external.Contains("--gamepad-deadzone"));
    True(external.Contains("--no-performance-overlay"));
    Equal("Desktop", external[^1]);
    foreach (var argument in new[]
    {
        "--no-performance-overlay", "--no-vsync", "--frame-pacing", "--audio-config", "5.1-surround",
        "--no-multi-controller", "--audio-on-host", "--mute-on-focus-loss", "--background-gamepad",
        "--swap-gamepad-buttons", "--yuv444", "--capture-system-keys", "always", "--gamepad-deadzone", "15"
    })
    {
        True(customizedCommand.Contains(argument));
    }
    Throws<ArgumentException>(() => MoonlightCommandBuilder.Stream(
        HostEndpoint.Parse("pc.local"), "  --help", profile));
    return Task.CompletedTask;
}

static Task ValidateStreamRange()
{
    Throws<ArgumentOutOfRangeException>(() =>
        new StreamProfile("1920x1080", 5, 20000, "fullscreen", "auto", false, true).Validate());
    return Task.CompletedTask;
}

static Task ParseAppList()
{
    var apps = MoonlightProcessService.ParseAppList("Desktop\r\nSteam Big Picture\r\nDesktop\r\n");
    SequenceEqual(["Desktop", "Steam Big Picture"], apps);
    return Task.CompletedTask;
}

static async Task PersistHosts()
{
    var directory = Path.Combine(Path.GetTempPath(), $"piulink-client-tests-{Guid.NewGuid():N}");
    Directory.CreateDirectory(directory);
    try
    {
        var repository = new JsonHostRepository(Path.Combine(directory, "hosts.json"));
        var expected = new HostProfile(Guid.NewGuid(), "Gaming PC", "192.168.1.50", DateTimeOffset.UtcNow,
            PhysicalMode: new(new string('a', 64), 1920, 1200, 60));
        await repository.SaveAsync([expected]);
        if (!OperatingSystem.IsWindows())
            Equal(UnixFileMode.UserRead | UnixFileMode.UserWrite, File.GetUnixFileMode(repository.FilePath));
        var actual = await repository.LoadAsync();
        Equal(1, actual.Count);
        Equal(expected with { Address = "192.168.1.50:48989" }, actual[0]);
        var additional = Enumerable.Range(1, 6)
            .Select(i => new HostProfile(Guid.NewGuid(), $"PC {i}", $"desk-{i}.local", DateTimeOffset.UtcNow))
            .ToArray();
        await Task.WhenAll(additional.Select(host =>
            new JsonHostRepository(repository.FilePath).MutateAsync(current => [.. current, host])));
        var updated = await repository.LoadAsync();
        Equal(1 + additional.Length, updated.Count);
        True(updated.Any(host => host.Id == expected.Id));
        True(additional.All(added => updated.Any(host => host.Id == added.Id)));
        var legacy = expected with { Id = Guid.NewGuid(), Address = "[fd00::20]" };
        var custom = expected with { Id = Guid.NewGuid(), Address = "pc.local:49089" };
        await File.WriteAllTextAsync(repository.FilePath,
            JsonSerializer.Serialize(new[] { legacy, custom }, new JsonSerializerOptions(JsonSerializerDefaults.Web)));
        var migrated = await repository.LoadAsync();
        Equal(legacy with { Address = "[fd00::20]:47989" }, migrated[0]);
        Equal(custom, migrated[1]);
        await repository.MutateAsync(hosts => hosts);
        SequenceEqual(migrated, await repository.LoadAsync());
    }
    finally
    {
        Directory.Delete(directory, recursive: true);
    }
}

static async Task InvalidWritesPreserveHosts()
{
    var directory = Path.Combine(Path.GetTempPath(), $"piulink-storage-{Guid.NewGuid():N}");
    Directory.CreateDirectory(directory);
    try
    {
        var file = Path.Combine(directory, "hosts.json");
        var repository = new JsonHostRepository(file);
        var original = new HostProfile(Guid.NewGuid(), "PC", "pc.local", DateTimeOffset.UtcNow);
        await repository.SaveAsync([original]);
        var before = await File.ReadAllTextAsync(file);
        try { await repository.SaveAsync([original, original]); throw new Exception("Duplicate ID accepted"); }
        catch (InvalidDataException) { }
        Equal(before, await File.ReadAllTextAsync(file));
        using var cancellation = new CancellationTokenSource(); cancellation.Cancel();
        try { await repository.SaveAsync([], cancellation.Token); throw new Exception("Cancelled write committed"); }
        catch (OperationCanceledException) { }
        Equal(before, await File.ReadAllTextAsync(file));
        await File.WriteAllTextAsync(file, "null");
        try { await repository.LoadAsync(); throw new Exception("Null document accepted as an empty list"); }
        catch (InvalidDataException) { }
    }
    finally { Directory.Delete(directory, true); }
}

static Task PiuLinkEngineCommands()
{
    var bitrate = PiuLinkEngineProtocol.SerializeCommand(PiuLinkEngineCommand.SetBitrate(45000));
    True(bitrate.Contains("\"command\":\"setBitrateKbps\"", StringComparison.Ordinal));
    True(bitrate.Contains("\"value\":45000", StringComparison.Ordinal));
    var adaptive = PiuLinkEngineProtocol.SerializeCommand(PiuLinkEngineCommand.SetContentAdaptive(true));
    True(adaptive.Contains("\"command\":\"setContentAdaptive\"", StringComparison.Ordinal));
    var displayResult = PiuLinkEngineProtocol.SerializeCommand(PiuLinkEngineCommand.ReportDisplayModeResult(120));
    True(displayResult.Contains("\"value\":120", StringComparison.Ordinal));
    Throws<InvalidDataException>(() => PiuLinkEngineProtocol.SerializeCommand(
        PiuLinkEngineCommand.ReportDisplayModeResult(241)));
    var gamepad = PiuLinkEngineProtocol.SerializeCommand(PiuLinkEngineCommand.SetVirtualGamepad(0x9001, -32767, 32767, 0, 1, 255, 0));
    True(gamepad.Contains("\"command\":\"setVirtualGamepad\"", StringComparison.Ordinal));
    True(gamepad.Contains("\"leftTrigger\":255", StringComparison.Ordinal));
    Throws<InvalidDataException>(() => PiuLinkEngineProtocol.SerializeCommand(
        new PiuLinkEngineCommand(PiuLinkEngineProtocol.CurrentVersion, "setBitrateKbps", 300)));
    Throws<InvalidDataException>(() => PiuLinkEngineProtocol.SerializeCommand(
        PiuLinkEngineCommand.SetVirtualGamepad(0, 0, 0, 0, 0, 256, 0)));
    Throws<ArgumentException>(() => (StreamProfile.Default with { ColorRange = "invalid" }).Validate());
    return Task.CompletedTask;
}

static Task PiuLinkEngineTelemetry()
{
    const string json = """
        {"protocolVersion":1,"sequence":7,"state":"streaming","codec":"HEVC 10-bit HDR","negotiatedCeilingKbps":80000,"autoTargetKbps":42000,"engineTargetKbps":25200,"receivedMbps":23.8,"contentAdaptiveRequested":true,"contentAdaptiveConfirmed":true,"contentAdaptiveState":"static-reduced","framesPerSecond":59.94,"networkDroppedPercent":0.12,"jitterDroppedPercent":0.03,"roundTripTimeMs":18,"roundTripVarianceMs":3,"decodeTimeMs":1.7,"renderTimeMs":2.1}
        """;
    var telemetry = PiuLinkEngineProtocol.ParseTelemetry(json);
    Equal(25200, telemetry.EngineTargetKbps);
    True(telemetry.ContentAdaptiveConfirmed);
    Equal("static-reduced", telemetry.ContentAdaptiveState);
    True(Math.Abs(telemetry.ReceivedMbps - 23.8) < 0.001);
    Equal<int?>(null, telemetry.HistoricalReceivedKbps);
    Equal(0, telemetry.DisplayModeRequest);
    Equal<bool?>(null, telemetry.AutoBitrateActive);
    var toolbar = json.Replace("\"sequence\":7", "\"sequence\":7,\"displayModeRequest\":-1920,\"autoBitrateActive\":false",
        StringComparison.Ordinal);
    var toolbarSample = PiuLinkEngineProtocol.ParseTelemetry(toolbar);
    Equal(-1920, toolbarSample.DisplayModeRequest);
    Equal<bool?>(false, toolbarSample.AutoBitrateActive);
    var withHistory = json.Replace("\"receivedMbps\":23.8", "\"receivedMbps\":23.8,\"historicalReceivedKbps\":18000",
        StringComparison.Ordinal);
    Equal<int?>(18000, PiuLinkEngineProtocol.ParseTelemetry(withHistory).HistoricalReceivedKbps);
    Throws<InvalidDataException>(() => PiuLinkEngineProtocol.ParseTelemetry(
        withHistory.Replace("\"historicalReceivedKbps\":18000", "\"historicalReceivedKbps\":-1", StringComparison.Ordinal)));
    Throws<InvalidDataException>(() => PiuLinkEngineProtocol.ParseTelemetry(
        json.Replace("\"protocolVersion\":1", "\"protocolVersion\":2", StringComparison.Ordinal)));
    return Task.CompletedTask;
}

static async Task PiuLinkEnginePipe()
{
    await using var server = new PiuLinkEngineChannel();
    using var client = new NamedPipeClientStream(".", server.PipeName, PipeDirection.InOut, PipeOptions.Asynchronous);
    var connect = client.ConnectAsync(2000);
    await server.WaitForConnectionAsync(TimeSpan.FromSeconds(2));
    await connect;
    using var reader = new StreamReader(client, new UTF8Encoding(false), false, leaveOpen: true);
    using var writer = new StreamWriter(client, new UTF8Encoding(false), leaveOpen: true) { AutoFlush = true, NewLine = "\n" };

    var readCommand = reader.ReadLineAsync();
    await server.SendAsync(PiuLinkEngineCommand.SetContentAdaptive(true)).WaitAsync(TimeSpan.FromSeconds(2));
    var command = await readCommand.WaitAsync(TimeSpan.FromSeconds(2));
    True(command?.Contains("setContentAdaptive", StringComparison.Ordinal) == true);

    const string telemetry = """
        {"protocolVersion":1,"sequence":1,"state":"streaming","codec":"AV1","negotiatedCeilingKbps":80000,"autoTargetKbps":50000,"engineTargetKbps":50000,"receivedMbps":48.2,"contentAdaptiveRequested":true,"contentAdaptiveConfirmed":true,"contentAdaptiveState":"active-full","framesPerSecond":120,"networkDroppedPercent":0,"jitterDroppedPercent":0,"roundTripTimeMs":9,"roundTripVarianceMs":1,"decodeTimeMs":0.8,"renderTimeMs":1.2}
        """;
    await using var samples = server.ReadTelemetryAsync().GetAsyncEnumerator();
    var readTelemetry = samples.MoveNextAsync().AsTask();
    await writer.WriteLineAsync(telemetry).WaitAsync(TimeSpan.FromSeconds(2));
    True(await readTelemetry.WaitAsync(TimeSpan.FromSeconds(2)));
    Equal("AV1", samples.Current.Codec);
    Equal(50000, samples.Current.EngineTargetKbps);
}

static void Equal<T>(T expected, T actual)
{
    if (!EqualityComparer<T>.Default.Equals(expected, actual))
    {
        throw new InvalidOperationException($"Expected '{expected}', got '{actual}'.");
    }
}

static void True(bool condition)
{
    if (!condition)
    {
        throw new InvalidOperationException("Expected condition to be true.");
    }
}

static void SequenceEqual<T>(IEnumerable<T> expected, IEnumerable<T> actual)
{
    if (!expected.SequenceEqual(actual))
    {
        throw new InvalidOperationException("Sequences differ.");
    }
}

static void Throws<TException>(Action action) where TException : Exception
{
    try
    {
        action();
    }
    catch (TException)
    {
        return;
    }

    throw new InvalidOperationException($"Expected {typeof(TException).Name}.");
}

static async Task<TException> ThrowsAsync<TException>(Func<Task> action) where TException : Exception
{
    try
    {
        await action();
    }
    catch (TException exception)
    {
        return exception;
    }

    throw new InvalidOperationException($"Expected {typeof(TException).Name}.");
}

static async Task WaitUntilAsync(Func<bool> condition, TimeSpan timeout)
{
    var timer = System.Diagnostics.Stopwatch.StartNew();
    while (!condition())
    {
        if (timer.Elapsed >= timeout) throw new TimeoutException("Condition did not become true before the test deadline.");
        await Task.Delay(10);
    }
}

static Task UnlockCredentialStoreRoundTrip()
{
    var dir = Path.Combine(Path.GetTempPath(), $"piulink-unlock-cs-{Guid.NewGuid():N}");
    try
    {
        var id = Guid.NewGuid();
        var other = Guid.NewGuid();
        True(!UnlockCredentialStore.HasInDirectory(dir, id));
        UnlockCredentialStore.SaveToDirectory(dir, id, "042001");
        True(UnlockCredentialStore.HasInDirectory(dir, id));
        True(!UnlockCredentialStore.HasInDirectory(dir, other));
        True(UnlockCredentialStore.TryLoadFromDirectory(dir, id, out var loaded));
        Equal("042001", loaded);
        Throws<ArgumentException>(() => UnlockCredentialStore.SaveToDirectory(dir, Guid.Empty, "042001"));
        Throws<ArgumentException>(() => UnlockCredentialStore.SaveToDirectory(dir, id, ""));
        UnlockCredentialStore.RemoveFromDirectory(dir, id);
        True(!UnlockCredentialStore.HasInDirectory(dir, id));
        True(!UnlockCredentialStore.TryLoadFromDirectory(dir, id, out _));
        return Task.CompletedTask;
    }
    finally
    {
        try { if (Directory.Exists(dir)) Directory.Delete(dir, true); } catch { }
    }
}
