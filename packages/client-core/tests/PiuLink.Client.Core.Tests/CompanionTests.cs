using System.IO.Pipes;
using System.Net;
using System.Net.Http.Json;
using System.Net.Sockets;
using System.Text.Json;
using System.Text.Json.Nodes;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Storage;
using PiuLink.Client.Core.Streaming;

internal static class CompanionTests
{
    public static async Task VerifyWindowsSuperScreen()
    {
        const string managed = "2be77985-808d-4ab4-8d1a-4428aa45642c";
        string session = Guid.NewGuid().ToString("D");
        string physical = new('a', 64), virtualKey = new('b', 64);
        string Inventory(bool exclusive) => JsonSerializer.Serialize(new
        {
            exclusiveDisplay = exclusive, supportsSessionDisplays = true,
            managedVirtualDisplay = new { deviceId = managed, enabled = exclusive },
            displays = new[] { new { captureIndex = 0, deviceId = managed, name = "Super Screen", isVirtual = true } },
            virtualResolutions = Array.Empty<object>(), virtualRefreshRates = Array.Empty<int>()
        });
        string Snapshot(bool exclusive, bool physicalStillActive = false) => JsonSerializer.Serialize(new
        {
            createStatus = "managed",
            outputs = new[]
            {
                new { key = physical, active = !exclusive || physicalStillActive, capture = !exclusive, @virtual = false },
                new { key = virtualKey, active = exclusive, capture = exclusive, @virtual = true }
            },
            encodedVideo = new { width = 1920, height = 1200, fps = 60 }
        });
        var replies = new Queue<(string? Action, string Body)>();
        using var companion = new HostCompanionClient();
        using var control = new GameStreamSessionControl(HostEndpoint.Parse("paired.example"), "pinned-host", 47984,
            new HttpClient(new Handler(async request =>
            {
                var reply = replies.Dequeue();
                Check(request.RequestUri is { Scheme: "https", Host: "paired.example", Port: 48011 },
                    "Super Screen uses the existing paired companion route");
                if (reply.Action is null)
                    Check(request.Method == HttpMethod.Get && request.RequestUri!.AbsolutePath == "/v1/displays",
                        "Super Screen inventory is read without a mutation");
                else
                {
                    Check(request.Method == HttpMethod.Post && request.RequestUri!.AbsolutePath == "/v1/displays/session",
                        "Super Screen uses the live session endpoint");
                    using var json = JsonDocument.Parse(await request.Content!.ReadAsStringAsync());
                    var command = json.RootElement;
                    Check(command.GetProperty("sessionId").GetString() == session &&
                        command.GetProperty("action").GetString() == reply.Action,
                        "Super Screen stays bound to the same active session");
                    Check(reply.Action == "enter-super-screen" ? command.GetProperty("key").GetString() == managed :
                        !command.TryGetProperty("key", out _), "only entering names the managed display alias");
                }
                return new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(reply.Body) };
            })));

        replies.Enqueue(("list", Snapshot(false)));
        var current = await companion.ReadLiveSessionModesAsync(control, session, default) ?? throw new Exception("Missing session.");
        replies.Enqueue((null, Inventory(false)));
        replies.Enqueue(("enter-super-screen", Snapshot(true, physicalStillActive: true)));
        replies.Enqueue((null, Inventory(true)));
        try
        {
            await companion.ChangeWindowsSuperScreenAsync(control, session, current, true, default);
            throw new Exception("A still-active physical screen did not invalidate exclusive mode.");
        }
        catch (IOException) { }

        replies.Enqueue((null, Inventory(false)));
        replies.Enqueue(("enter-super-screen", Snapshot(true)));
        replies.Enqueue((null, Inventory(true)));
        var switched = await companion.ChangeWindowsSuperScreenAsync(control, session, current, true, default);
        Check(switched.CaptureKey == virtualKey, "Super Screen confirms capture on the virtual display");
        replies.Enqueue((null, Inventory(true)));
        replies.Enqueue(("exit-super-screen", Snapshot(false)));
        replies.Enqueue((null, Inventory(false)));
        var restored = await companion.ChangeWindowsSuperScreenAsync(control, session, switched, false, default);
        Check(restored.CaptureKey == physical && replies.Count == 0, "return confirms the physical display and its live stream");
    }

    public static async Task VerifyPairedWakeAddress()
    {
        var endpoint = HostEndpoint.Parse("127.0.0.1:49189");
        const string mac = "02:11:22:AB:CD:EF";
        int requests = 0;
        using var control = new GameStreamSessionControl(endpoint, "paired-host", 49184,
            new HttpClient(new Handler(request =>
            {
                Check(request.Method == HttpMethod.Get && request.RequestUri is { Scheme: "https", Port: 49184, AbsolutePath: "/serverinfo" },
                    "MAC address must come from paired HTTPS on the announced port");
                string id = ++requests == 1 ? "paired-host" : "different-host";
                return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(
                    $$"""<root status_code="200"><uniqueid>{{id}}</uniqueid><PairStatus>1</PairStatus><mac>{{mac}}</mac></root>""") });
            })));
        Check(await control.ReadWakeAddressAsync(default) == mac, "paired connection returned the remote MAC address");
        try { await control.ReadWakeAddressAsync(default); }
        catch (IOException) { return; }
        throw new Exception("A different Host identity must not update the wake address.");
    }

    public static async Task VerifyBoundUnlock()
    {
        var expected = Guid.NewGuid();
        var other = Guid.NewGuid();
        string pin = new('A', 64);
        var saved = new UnlockCredentialStore.BoundCredential(expected, pin, "sample-credential");
        async Task<(int Probes, int Unlocks)> Execute(Guid advertised, Guid authenticated, string currentPin, bool paired)
        {
            int probes = 0, unlocks = 0;
            using var client = new HttpClient(new Handler(async request => {
                if (request.Method == HttpMethod.Post)
                {
                    unlocks++;
                    Check((await request.Content!.ReadAsStringAsync()).Contains("sample-credential"), "bound payload");
                    return new(HttpStatusCode.OK);
                }
                probes++;
                return new(HttpStatusCode.OK) { Content = new StringContent(
                    $"<root status_code=\"200\"><uniqueid>{authenticated:D}</uniqueid><PairStatus>{(paired ? 1 : 0)}</PairStatus></root>") };
            }));
            using var control = new GameStreamSessionControl(HostEndpoint.Parse("fixture.invalid"), advertised.ToString(),
                47984, client, pinnedFingerprint: currentPin);
            await control.TriggerBoundUnlockAsync(saved, default);
            return (probes, unlocks);
        }
        Check(await Execute(expected, expected, pin, true) == (1, 1), "expected pinned and paired host");
        Check(await Execute(other, other, pin, true) == (0, 0), "another advertised host");
        Check(await Execute(expected, expected, new string('B', 64), true) == (0, 0), "replacement certificate");
        Check(await Execute(expected, other, pin, true) == (1, 0), "inconsistent authenticated identity");
        Check(await Execute(expected, expected, pin, false) == (1, 0), "unpaired host");
    }

    public static async Task VerifyFileTransferRegistration()
    {
        var endpoint = HostEndpoint.Parse("127.0.0.1");
        string device = new('A', 64);
        string secret = new('B', 44);
        int requests = 0;
        using var companion = new HttpClient(new Handler(async request =>
        {
            Check(request.Method == HttpMethod.Post &&
                request.RequestUri?.AbsoluteUri == "https://127.0.0.1:48011/v1/transfer/pair",
                "file registration uses the paired companion route");
            var body = request.Content!;
            Check(body.Headers.ContentLength is > 20 and <= 4096, "Windows requires a bounded Content-Length");
            var json = JsonNode.Parse(await body.ReadAsStringAsync())!.AsObject();
            Check(json.Count == 3 && json["deviceId"]?.GetValue<string>() == device &&
                json["deviceName"]?.GetValue<string>() == "Mac" && json["transport"]?.GetValue<string>() == "tls-v2",
                "registration sends identity and transport but no file content");
            return ++requests switch
            {
                1 => new(HttpStatusCode.OK) { Content = new StringContent(
                    $$"""{"status":"ready","transport":"tls-v2","port":48012,"token":"{{secret}}"}""") },
                2 => new(HttpStatusCode.OK) { Content = new StringContent(
                    $$"""{"status":"ready","transport":"tls-v2","port":48012,"token":"{{secret}}","directoryV1":true}""") },
                3 => new(HttpStatusCode.OK) { Content = new StringContent(
                    $$"""{"status":"ready","transport":"tls-v2","port":48012,"token":"{{secret}}","directoryV1":"true"}""") },
                4 => new(HttpStatusCode.OK) { Content = new StringContent(
                    $$"""{"status":"ready","transport":"tls-v2","port":48013,"token":"{{secret}}","directoryV1":true}""") },
                _ => new(HttpStatusCode.Forbidden)
            };
        }));
        using var directCompanion = new HttpClient(new Handler(request =>
        {
            Check(request.RequestUri?.Port == 49202, "direct transfer registration uses the authenticated Companion port");
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK)
            {
                Content = new StringContent($$"""{"status":"ready","transport":"tls-v2","port":49203,"token":"{{secret}}"}""")
            });
        }));
        var direct = await PairedFileSender.RegisterWithCapabilityAsync(directCompanion, endpoint, device, "Mac", default,
            companionPort: 49202, requireStandardPort: false);
        Check(direct.Port == 49203, "direct transfer connects to the port in the Host grant");
        var legacy = await PairedFileSender.RegisterWithCapabilityAsync(companion, endpoint, device, "Mac\n", default);
        Check(legacy.Token == secret && !legacy.DirectoryV1, "legacy tls-v2 authorization keeps file-only sending available");
        var folders = await PairedFileSender.RegisterWithCapabilityAsync(companion, endpoint, device, "Mac", default);
        Check(folders.Token == secret && folders.DirectoryV1, "only authenticated Host grants enable folder sending");
        var invalidCapability = await PairedFileSender.RegisterWithCapabilityAsync(companion, endpoint, device, "Mac", default);
        Check(!invalidCapability.DirectoryV1, "folder transfer requires a Boolean capability");
        for (int denied = 0; denied < 2; denied++)
        {
            try { await PairedFileSender.RegisterAsync(companion, endpoint, device, "Mac", default); }
            catch (IOException) { continue; }
            throw new Exception("A mismatched port or denied registration must prevent sending.");
        }
    }

    public static async Task VerifyClipboardSession()
    {
        var endpoint = HostEndpoint.Parse("127.0.0.1");
        string activeSession = Guid.NewGuid().ToString("D");
        int requests = 0;
        using var control = new GameStreamSessionControl(endpoint, "paired-host", 47984, new HttpClient(new Handler(async request =>
        {
            Check(request.Method == HttpMethod.Post && request.RequestUri?.AbsoluteUri == "https://127.0.0.1:48011/v1/displays/clipboard",
                "clipboard exchange uses the authenticated companion route");
            var content = request.Content!;
            Check(content.Headers.ContentLength > 0, "clipboard request is bounded by Content-Length for Windows Host");
            var data = JsonNode.Parse(await content.ReadAsStringAsync())!.AsObject();
            string session = data["sessionId"]!.GetValue<string>();
            if (++requests <= 2)
            {
                Check(Guid.TryParseExact(session, "D", out _) && session != activeSession && data.Count == 1,
                    "clipboard discovery uses an inactive ID and contains no clipboard data");
                return requests == 1 ? new(HttpStatusCode.Forbidden) { Content = new StringContent("{\"error\":\"session_required\"}") }
                    : new(HttpStatusCode.NotFound) { Content = new StringContent("{\"error\":\"unsupported\"}") };
            }
            Check(session == activeSession && data["sequence"]?.GetValue<uint>() == 22 && data["text"]?.GetValue<string>() == "fixture",
                "clipboard text uses the exact prepared stream ID");
            return new(HttpStatusCode.OK) { Content = new StringContent("{\"sequence\":23,\"text\":null,\"applied\":true}") };
        })));
        using var companion = new HostCompanionClient();
        Check(await companion.SupportsSessionClipboardAsync(control, default), "the Windows inactive-session response advertises support");
        Check(!await companion.SupportsSessionClipboardAsync(control, default), "a disabled clipboard stays unavailable");
        using var channel = companion.OpenClipboard(control, activeSession);
        Check(await channel.ExchangeAsync(22, "fixture", default) is { Applied: true, Sequence: 23 }, "clipboard response was acknowledged");
    }

    public static async Task VerifyLiveStreamMode()
    {
        var endpoint = HostEndpoint.Parse("paired.example");
        var session = Guid.NewGuid().ToString("D");
        var key = new string('A', 64);
        var stale = new string('B', 64);
        var requested = new HostDisplayMode(1920, 1080, 60);
        var recentProbe = new HashSet<string>();
        using var fallback = new HttpClient(new Handler(_ => throw new Exception("Unexpected unpaired HTTP fallback")));
        using var companion = new HostCompanionClient(fallback);
        var replies = new Queue<(bool Probe, bool Change, HttpStatusCode Status, string Body)>();
        using var control = new GameStreamSessionControl(endpoint, "pinned-host", 47984, new HttpClient(new Handler(async request =>
        {
            var reply = replies.Dequeue();
            Check(request.Method == HttpMethod.Post && request.RequestUri?.AbsoluteUri == "https://paired.example:48011/v1/displays/session",
                "live mode requests use the paired companion HTTPS endpoint");
            Check(request.Content?.Headers.ContentLength is > 0 and <= 1024, "live mode requests include a bounded Content-Length");
            var body = JsonNode.Parse(await request.Content!.ReadAsStringAsync())!.AsObject();
            var lease = body["sessionId"]!.GetValue<string>();
            if (reply.Probe)
            {
                Check(Guid.TryParseExact(lease, "D", out _) && lease != session && recentProbe.Add(lease),
                    "capability probes use distinct inactive IDs");
            }
            else Check(lease == session, "the request uses the exact prepared session");
            if (reply.Change)
                Check(body.Count == 6 && body["action"]?.GetValue<string>() == "stream-mode" &&
                    body["key"]?.GetValue<string>() == key && body["width"]?.GetValue<int>() == requested.Width &&
                    body["height"]?.GetValue<int>() == requested.Height && body["fps"]?.GetValue<int>() == requested.Fps,
                    "the mode mutation uses the Windows wire request shape");
            else Check(body.Count == 2 && body["action"]?.GetValue<string>() == "list", "probes and readbacks only list");
            return new HttpResponseMessage(reply.Status) { Content = new StringContent(reply.Body) };
        })));

        foreach (var (status, body, supported) in new[]
        {
            (HttpStatusCode.Forbidden, """{"error":"session_required"}""", true),
            (HttpStatusCode.Forbidden, """{"error":"device_not_paired"}""", false),
            (HttpStatusCode.Forbidden, """{"error":"session_required","error":"session_required"}""", false),
            (HttpStatusCode.Forbidden, "<html>Forbidden</html>", false),
            (HttpStatusCode.NotFound, """{"error":"unsupported"}""", false),
            (HttpStatusCode.OK, "{}", false)
        })
        {
            replies.Enqueue((true, false, status, body));
            Check(await companion.SupportsSessionDisplayAsync(control, default) == supported,
                "only an exact inactive-session denial establishes route support");
        }

        string State(string output, string mode, bool enabled = true) => JsonSerializer.Serialize(new
        {
            outputs = new[] { new { key = output, active = enabled, capture = true } },
            encodedVideo = JsonNode.Parse(mode)
        });
        foreach (var (invalidSession, invalidKey, invalidMode) in new[]
        {
            ($" {session}", key, requested),
            (Guid.Empty.ToString("D"), key, requested),
            (session, "macos:12", requested),
            (session, key, requested with { Width = 1921 }),
            (session, key, requested with { Fps = 241 })
        })
        {
            try { await companion.ChangeLiveStreamModeAsync(control, invalidSession, invalidKey, invalidMode, default); }
            catch (ArgumentException) { continue; }
            throw new Exception("A malformed local mode change must be rejected before sending it.");
        }
        const string actualMode = """{"width":1920,"height":1080,"fps":60}""";
        replies.Enqueue((false, false, HttpStatusCode.OK, State(key, actualMode)));
        Check(await companion.ReadLiveStreamModeAsync(control, session, default) == new HostCompanionClient.LiveStreamMode(key, requested),
            "reads the active captured display and exact mode");
        foreach (var (status, body) in new[]
        {
            (HttpStatusCode.Forbidden, """{"error":"session_required"}"""),
            (HttpStatusCode.Conflict, """{"error":"outputs_changed"}"""),
            (HttpStatusCode.OK, State(key, """{"width":1920,"height":1080,"fps":null}""")),
            (HttpStatusCode.OK, State(key, """{"width":1920,"height":1080,"fps":0}""")),
            (HttpStatusCode.OK, State(key, "null")),
            (HttpStatusCode.OK, State(key, actualMode, enabled: false)),
            (HttpStatusCode.OK, State("macos:12", actualMode))
        })
        {
            replies.Enqueue((false, false, status, body));
            Check(await companion.ReadLiveStreamModeAsync(control, session, default) is null, "an inactive or unsupported mode is unavailable");
        }

        replies.Enqueue((false, true, HttpStatusCode.OK, State(key.ToLowerInvariant(), actualMode)));
        Check((await companion.ChangeLiveStreamModeAsync(control, session, key, requested, default)).Mode == requested,
            "the confirmed mode and stable hex output key must match");
        foreach (string body in new[]
        {
            State(stale, actualMode),
            State(key, """{"width":1920,"height":1080,"fps":30}"""),
            State(key, """{"width":1920,"height":1080,"fps":0}"""),
            State(key, """{"width":1919,"height":1080,"fps":60}"""),
            State(key, """{"width":1280,"width":1920,"height":1080,"fps":60}"""),
            $$"""{"outputs":[{"key":"{{key}}","active":true,"capture":true},{"key":"{{stale}}","active":true,"capture":true}],"encodedVideo":{{actualMode}}}"""
        })
        {
            replies.Enqueue((false, true, HttpStatusCode.OK, body));
            try { await companion.ChangeLiveStreamModeAsync(control, session, key, requested, default); }
            catch (IOException) { continue; }
            throw new Exception("A stale, ambiguous, or malformed mode acknowledgment succeeded.");
        }
        replies.Enqueue((false, true, HttpStatusCode.Conflict, """{"error":"display_mode_unavailable"}"""));
        try { await companion.ChangeLiveStreamModeAsync(control, session, key, requested, default); }
        catch (HttpRequestException error) when (error.StatusCode == HttpStatusCode.Conflict)
        {
            Check(replies.Count == 0, "a failed mode change must not be retried");
            return;
        }
        throw new Exception("A mode conflict did not preserve the Host response status.");
    }

    public static async Task VerifyLivePhysicalDisplay()
    {
        var endpoint = HostEndpoint.Parse("paired.example");
        string session = Guid.NewGuid().ToString("D"), key = new('A', 64), otherKey = new('B', 64);
        var before = new HostDisplayMode(1280, 720, 60);
        var desired = new HostDisplayMode(1920, 1080, 60);
        var replies = new Queue<(bool Resize, HttpStatusCode Status, string Body)>();
        using var companion = new HostCompanionClient();
        using var control = new GameStreamSessionControl(endpoint, "pinned-host", 47984, new HttpClient(new Handler(async request =>
        {
            var reply = replies.Dequeue();
            Check(request.Method == HttpMethod.Post && request.RequestUri?.AbsoluteUri == "https://paired.example:48011/v1/displays/session",
                "physical mode uses the authenticated display companion route");
            using var input = JsonDocument.Parse(await request.Content!.ReadAsStringAsync());
            var command = input.RootElement;
            Check(command.GetProperty("sessionId").GetString() == session, "physical mode uses current prepared session");
            if (reply.Resize)
                Check(command.EnumerateObject().Count() == 5 && command.GetProperty("action").GetString() == "resize-display-stream" &&
                    command.GetProperty("key").GetString() == key && command.GetProperty("width").GetInt32() == desired.Width &&
                    command.GetProperty("height").GetInt32() == desired.Height,
                    "physical resize uses exact Windows action and leaves refresh settings off the wire");
            else
                Check(command.EnumerateObject().Count() == 2 && command.GetProperty("action").GetString() == "list",
                    "physical discovery is only a read");
            return new HttpResponseMessage(reply.Status) { Content = new StringContent(reply.Body) };
        })));

        object Mode(HostDisplayMode mode) => new { width = mode.Width, height = mode.Height, fps = mode.Fps };
        string State(HostDisplayMode display, HostDisplayMode? encoded, string? desktopKey = null, bool virtualDisplay = false,
            bool advertise = true) => JsonSerializer.Serialize(new
            {
                outputs = new[] { new { key, active = true, capture = true, @virtual = virtualDisplay } },
                encodedVideo = encoded is null ? null : Mode(encoded),
                captureDesktop = !advertise ? null : new
                {
                    key = desktopKey ?? key,
                    current = Mode(display),
                    modes = new[] { Mode(before with { Fps = display.Fps }), Mode(desired with { Fps = display.Fps }),
                        Mode(desired with { Fps = display.Fps }), Mode(desired with { Fps = 120 }),
                        Mode(desired with { Width = 1921 }) }
                }
            });

        var paired = before with { Fps = 30 };
        var automatic = JsonNode.Parse(State(before, paired))!;
        automatic["outputs"]![0]!["capture"] = false;
        automatic["outputs"]![0]!["captureAllowed"] = true;
        automatic["outputs"]![0]!["removeAllowed"] = true;
        replies.Enqueue((false, HttpStatusCode.OK, automatic.ToJsonString()));
        var unidentified = await companion.ReadLiveSessionModesAsync(control, session, default);
        Check(unidentified is { CaptureUnidentified: true, CaptureKey: null, Stream: null, Physical: null,
                Virtual: null, CanCreateVirtualDisplay: false } && unidentified.Outputs.Count == 0,
            "an active Windows topology without a marked capture can inform the UI without enabling mutations");
        automatic["outputs"]![0]!["key"] = "invalid";
        replies.Enqueue((false, HttpStatusCode.OK, automatic.ToJsonString()));
        Check(await companion.ReadLiveSessionModesAsync(control, session, default) is null,
            "a malformed topology does not produce an unidentified-capture state");
        foreach (var body in new[] { State(before, paired, desktopKey: otherKey), State(before, paired, virtualDisplay: true),
            State(before, paired, advertise: false) })
        {
            replies.Enqueue((false, HttpStatusCode.OK, body));
            var state = await companion.ReadLiveSessionModesAsync(control, session, default);
            Check(state?.Physical is null && state?.Stream?.Mode == paired, "physical controls need matching advertised physical capture");
        }
        replies.Enqueue((false, HttpStatusCode.OK, State(before, paired)));
        var current = await companion.ReadLiveSessionModesAsync(control, session, default)
            ?? throw new Exception("Missing modes.");
        Check(current.Physical?.Modes.SequenceEqual(new[] { before, desired }) == true,
            "only unique, bounded choices at the captured display's current refresh rate are available");
        try { await companion.ChangeLivePhysicalDisplayAsync(control, session, current, desired with { Fps = 120 }, default); }
        catch (ArgumentException) { }
        Check(replies.Count == 0, "unadvertised mode is rejected without network traffic");

        var confirmed = desired with { Fps = 30 };
        replies.Enqueue((true, HttpStatusCode.OK, State(desired, confirmed)));
        var result = await companion.ChangeLivePhysicalDisplayAsync(control, session, current, desired, default);
        Check(result.Physical?.Current == desired && result.Stream?.Mode == confirmed,
            "readback confirms physical and encoded resolution with unchanged rates at each layer");
        foreach (string body in new[] { State(desired, paired), State(before, confirmed), State(desired, confirmed with { Fps = 60 }),
            State(desired, confirmed, desktopKey: otherKey), State(desired, null) })
        {
            replies.Enqueue((true, HttpStatusCode.OK, body));
            try { await companion.ChangeLivePhysicalDisplayAsync(control, session, current, desired, default); }
            catch (IOException) { continue; }
            throw new Exception("Unexpected physical resize acknowledgement.");
        }

        replies.Enqueue((false, HttpStatusCode.OK, State(before, paired with { Fps = 0 })));
        var legacy = await companion.ReadLiveSessionModesAsync(control, session, default)
            ?? throw new Exception("Missing legacy modes.");
        Check(legacy.Stream is null && legacy.Physical?.Current == before, "only physical mode is available when encoded fps is unknown");
        replies.Enqueue((true, HttpStatusCode.OK, State(desired, confirmed with { Fps = 0 })));
        result = await companion.ChangeLivePhysicalDisplayAsync(control, session, legacy, desired, default);
        Check(result.Physical?.Current == desired, "size-only Windows encoded acknowledgement remains compatible");

        var systemBefore = before with { Fps = 0 };
        var systemDesired = desired with { Fps = 0 };
        replies.Enqueue((false, HttpStatusCode.OK, State(systemBefore, paired)));
        var systemRefresh = await companion.ReadLiveSessionModesAsync(control, session, default)
            ?? throw new Exception("Missing system-managed desktop modes.");
        Check(systemRefresh.Physical?.Modes.SequenceEqual(new[] { systemBefore, systemDesired }) == true &&
            systemRefresh.Stream?.Mode.Fps == 30, "system-managed desktop modes do not alter encoder limits");
        replies.Enqueue((true, HttpStatusCode.OK, State(systemDesired, confirmed)));
        result = await companion.ChangeLivePhysicalDisplayAsync(control, session, systemRefresh, systemDesired, default);
        Check(result.Physical?.Current == systemDesired && result.Stream?.Mode == confirmed,
            "system-managed refresh remains unchanged and encoded fps stays positive");

        var highRefresh = new HostDisplayMode(8193, 2161, 360);
        var highRefreshDesired = desired with { Fps = highRefresh.Fps };
        replies.Enqueue((false, HttpStatusCode.OK, State(highRefresh, paired)));
        var oversizedDesktop = await companion.ReadLiveSessionModesAsync(control, session, default)
            ?? throw new Exception("Missing high-refresh desktop modes.");
        Check(oversizedDesktop.Physical?.Current == highRefresh &&
            oversizedDesktop.Physical.Modes.Contains(highRefreshDesired) && oversizedDesktop.Stream?.Mode == paired,
            "native physical timings and current geometry are independent of encoder limits");
        replies.Enqueue((true, HttpStatusCode.OK, State(highRefreshDesired, confirmed)));
        result = await companion.ChangeLivePhysicalDisplayAsync(control, session, oversizedDesktop, highRefreshDesired, default);
        Check(result.Physical?.Current == highRefreshDesired && result.Stream?.Mode == confirmed,
            "high physical refresh never changes encoded frame rate");

        foreach (int invalidRefresh in new[] { -1, 481 })
        {
            replies.Enqueue((false, HttpStatusCode.OK, State(before with { Fps = invalidRefresh }, paired)));
            var invalid = await companion.ReadLiveSessionModesAsync(control, session, default);
            Check(invalid?.Physical is null && invalid?.Stream?.Mode == paired,
                "unusable native timings leave encoded mode controls available");
        }
    }

    public static async Task VerifyLiveVirtualDisplayMode()
    {
        string session = Guid.NewGuid().ToString("D"), key = new('A', 64), other = new('B', 64);
        var initial = new HostDisplayMode(1280, 720, 60);
        var requested = new HostDisplayMode(1920, 1080, 60);
        var encoded = initial with { Fps = 30 };
        var resized = requested with { Fps = 30 };
        var replies = new Queue<(bool Resize, string Body)>();
        using var companion = new HostCompanionClient();
        using var control = new GameStreamSessionControl(HostEndpoint.Parse("paired.example"), "pinned-host", 47984,
            new HttpClient(new Handler(async request =>
            {
                var reply = replies.Dequeue();
                Check(request.Method == HttpMethod.Post && request.RequestUri?.AbsoluteUri == "https://paired.example:48011/v1/displays/session",
                    "virtual resize uses the paired display companion");
                using var input = JsonDocument.Parse(await request.Content!.ReadAsStringAsync());
                var command = input.RootElement;
                Check(command.GetProperty("sessionId").GetString() == session, "virtual resize uses the active lease");
                if (reply.Resize)
                    Check(command.EnumerateObject().Count() == 5 && command.GetProperty("action").GetString() == "resize-stream" &&
                        command.GetProperty("key").GetString() == key && command.GetProperty("width").GetInt32() == requested.Width &&
                        command.GetProperty("height").GetInt32() == requested.Height,
                        "virtual resize sends desktop and encoder dimensions with refresh unchanged");
                else
                    Check(command.EnumerateObject().Count() == 2 && command.GetProperty("action").GetString() == "list",
                        "virtual resize discovery is only a read");
                return new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(reply.Body) };
            })));

        object Mode(HostDisplayMode mode) => new { width = mode.Width, height = mode.Height, fps = mode.Fps };
        string State(HostDisplayMode desktop, HostDisplayMode video, bool? allowed = true, bool alias = false,
            string? virtualKey = null, bool virtualCapture = true)
        {
            var modes = new[] { Mode(initial), Mode(requested), Mode(requested with { Fps = 120 }) };
            var setting = new Dictionary<string, object> { ["key"] = virtualKey ?? key, ["current"] = Mode(desktop), ["modes"] = modes };
            if (allowed.HasValue) setting["resizeStreamAllowed"] = allowed.Value;
            return JsonSerializer.Serialize(new
            {
                outputs = new[] { new { key, active = true, capture = true, @virtual = virtualCapture } },
                virtualDesktop = setting,
                captureDesktop = alias ? new { key, current = Mode(desktop), modes } : null,
                encodedVideo = Mode(video)
            });
        }

        async Task<HostCompanionClient.LiveSessionModes> Read(string body)
        {
            replies.Enqueue((false, body));
            return await companion.ReadLiveSessionModesAsync(control, session, default) ?? throw new Exception("Missing mode state.");
        }

        foreach (string body in new[] { State(initial, encoded, allowed: null), State(initial, encoded, allowed: false, alias: true),
            State(initial, encoded, virtualKey: other), State(initial, encoded, virtualCapture: false) })
        {
            var unsupported = await Read(body);
            Check(unsupported.Virtual is null && unsupported.Stream?.Mode == encoded, "noncombined or wrong-output evidence blocks virtual resizing");
        }

        var windows = await Read(State(initial, encoded, allowed: null, alias: true));
        Check(windows.Virtual?.Current == initial && windows.Physical is null, "Windows live resize alias enables its captured virtual desktop");
        var mac = await Read(State(initial, encoded));
        Check(mac.Virtual?.Modes.SequenceEqual(new[] { initial, requested }) == true && mac.Physical is null,
            "explicit capability works on Mac and offers only the same refresh");
        try
        {
            await companion.ChangeLiveVirtualDisplayModeAsync(control, session, mac, requested with { Fps = 120 }, default);
            throw new Exception("An unadvertised refresh was accepted.");
        }
        catch (ArgumentException) { }

        foreach (string body in new[] { State(initial, resized), State(requested, encoded), State(requested, resized with { Fps = 60 }),
            State(requested, resized, virtualKey: other), State(requested, resized, allowed: null) })
        {
            replies.Enqueue((true, body));
            try { await companion.ChangeLiveVirtualDisplayModeAsync(control, session, mac, requested, default); }
            catch (IOException) { continue; }
            throw new Exception("Unexpected virtual resize acknowledgement.");
        }

        replies.Enqueue((true, State(requested, resized)));
        var result = await companion.ChangeLiveVirtualDisplayModeAsync(control, session, mac, requested, default);
        Check(result.Virtual?.Current == requested && result.Stream?.Mode == resized,
            "virtual resize succeeds after exact desktop and encoded geometry return");
    }

    public static async Task VerifyLiveVirtualDisplays()
    {
        string session = Guid.NewGuid().ToString("D"), physical = new('A', 64), created = new('B', 64), existing = new('C', 64);
        var endpoint = HostEndpoint.Parse("paired.example");
        var replies = new Queue<(string Action, string? Key, int? Count, HttpStatusCode Status, string Body)>();
        using var companion = new HostCompanionClient();
        using var control = new GameStreamSessionControl(endpoint, "pinned-host", 47984, new HttpClient(new Handler(async request =>
        {
            var reply = replies.Dequeue();
            Check(request.Method == HttpMethod.Post && request.RequestUri?.AbsoluteUri == "https://paired.example:48011/v1/displays/session",
                "virtual screens use the paired display companion route");
            using var input = JsonDocument.Parse(await request.Content!.ReadAsStringAsync());
            var wire = input.RootElement;
            Check(wire.GetProperty("sessionId").GetString() == session && wire.GetProperty("action").GetString() == reply.Action,
                "virtual display command uses the exact active session");
            if (reply.Count is { } expected)
                Check(wire.EnumerateObject().Count() == 3 && wire.GetProperty("expectedCount").GetInt32() == expected,
                    "create uses only the authoritative count");
            else if (reply.Key is { } key)
                Check(wire.EnumerateObject().Count() == 3 && wire.GetProperty("key").GetString() == key,
                    "capture and remove use only the advertised key");
            else
                Check(wire.EnumerateObject().Count() == 2, "list is read-only");
            return new HttpResponseMessage(reply.Status) { Content = new StringContent(reply.Body) };
        })));

        string State(string selected, bool added, string status, int? count, bool mac = true, int encodedWidth = 1280)
        {
            var keys = added ? new[] { physical, existing, created } : [physical, existing];
            var rows = keys.Select(key =>
            {
                var row = new Dictionary<string, object> {
                    ["key"] = key, ["name"] = key == physical ? "Main" : "Virtual",
                    ["active"] = true, ["virtual"] = key != physical, ["capture"] = key == selected
                };
                if (mac)
                {
                    row["captureAllowed"] = true;
                    row["removeAllowed"] = key == created; // Malformed claim on a captured output is still ignored by mutation validation.
                }
                return row;
            });
            return JsonSerializer.Serialize(new { outputs = rows, createStatus = status, virtualCount = count,
                encodedVideo = new { width = encodedWidth, height = 720, fps = 60 } });
        }

        async Task<HostCompanionClient.LiveSessionModes> Read(string body)
        {
            replies.Enqueue(("list", null, null, HttpStatusCode.OK, body));
            return await companion.ReadLiveSessionModesAsync(control, session, default) ?? throw new Exception("Missing screen state.");
        }

        static async Task Reject(Func<Task> action)
        {
            try { await action(); }
            catch (ArgumentException) { return; }
            throw new Exception("The command was accepted without capability.");
        }

        var windows = await Read(State(physical, false, "available", 6, mac: false));
        Check(windows.CanCreateVirtualDisplay && windows.Outputs.All(row => !row.CaptureAllowed && !row.RemoveAllowed),
            "Windows creation uses its reported count and hashed legacy rows offer no Mac commands");
        await Reject(() => companion.CaptureLiveSessionOutputAsync(control, session, windows, existing, default));
        var unavailable = await Read(State(physical, false, "limit_reached", null));
        await Reject(() => companion.CreateLiveVirtualDisplayAsync(control, session, unavailable, default));
        var start = await Read(State(physical, false, "available", 1));
        await Reject(() => companion.RemoveLiveVirtualDisplayAsync(control, session, start, existing, default));

        replies.Enqueue(("create", null, 1, HttpStatusCode.OK, State(physical, false, "available", 2)));
        try
        {
            await companion.CreateLiveVirtualDisplayAsync(control, session, start, default);
            throw new Exception("Creation advanced without a new display.");
        }
        catch (IOException) { }

        replies.Enqueue(("create", null, 1, HttpStatusCode.OK, State(physical, true, "limit_reached", null)));
        var added = await companion.CreateLiveVirtualDisplayAsync(control, session, start, default);
        Check(!added.CanCreateVirtualDisplay && added.Outputs.Any(row => row.Key == created && row.RemoveAllowed),
            "new output is confirmed and a capacity limit can omit the count");

        replies.Enqueue(("capture", created, null, HttpStatusCode.OK,
            State(created, true, "physical_capture_required", null, encodedWidth: 1920)));
        try
        {
            await companion.CaptureLiveSessionOutputAsync(control, session, added, created, default);
            throw new Exception("Capture switching unexpectedly changed encoder geometry.");
        }
        catch (IOException) { }

        replies.Enqueue(("capture", created, null, HttpStatusCode.OK, State(created, true, "physical_capture_required", null)));
        var capturing = await companion.CaptureLiveSessionOutputAsync(control, session, added, created, default);
        await Reject(() => companion.RemoveLiveVirtualDisplayAsync(control, session, capturing, created, default));

        replies.Enqueue(("capture", physical, null, HttpStatusCode.OK, State(physical, true, "limit_reached", null)));
        var switchedBack = await companion.CaptureLiveSessionOutputAsync(control, session, capturing, physical, default);
        replies.Enqueue(("disable", created, null, HttpStatusCode.Conflict, """{"error":"outputs_changed"}"""));
        try
        {
            await companion.RemoveLiveVirtualDisplayAsync(control, session, switchedBack, created, default);
            throw new Exception("Stale screen state was accepted.");
        }
        catch (HttpRequestException error) when (error.StatusCode == HttpStatusCode.Conflict) { }
        replies.Enqueue(("disable", created, null, HttpStatusCode.OK, State(physical, false, "available", 1)));
        var removed = await companion.RemoveLiveVirtualDisplayAsync(control, session, switchedBack, created, default);
        Check(removed.Outputs.All(row => row.Key != created) && removed.CaptureKey == physical && removed.CanCreateVirtualDisplay,
            "removal is confirmed and preserves the active capture");
    }

    public static async Task RetryMacRouteRefresh()
    {
        var uri = new Uri("http://127.0.0.1:47989/serverinfo");
        int calls = 0;
        using var http = new HttpClient(new Handler(request =>
        {
            Check(request.Method == HttpMethod.Get && request.RequestUri == uri, "retry is the same discovery request");
            if (++calls == 1) throw new HttpRequestException("No route to host", new SocketException((int)SocketError.HostUnreachable));
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK));
        }));
        try
        {
            using var result = await QtCompanionIdentity.FetchAdvertisementAsync(http, uri, default);
            Check(OperatingSystem.IsMacOS() && calls == 2 && result.IsSuccessStatusCode,
                "macOS retries exactly once after the route refresh");
        }
        catch (HttpRequestException) when (!OperatingSystem.IsMacOS() && calls == 1) { }

        calls = 0;
        using var forbidden = new HttpClient(new Handler(_ =>
        {
            ++calls;
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.Forbidden));
        }));
        using var rejected = await QtCompanionIdentity.FetchAdvertisementAsync(forbidden, uri, default);
        Check(calls == 1 && rejected.StatusCode == HttpStatusCode.Forbidden, "HTTP rejection is never retried");
    }

    public static async Task VerifyGameStreamAppList()
    {
        var endpoint = HostEndpoint.Parse("127.0.0.1:49189");
        var reply = """
            <root status_code="200">
                <App><ID>2</ID><AppTitle>Steam</AppTitle></App>
                <App><ID>1</ID><AppTitle>Desktop</AppTitle></App>
                <App><ID>1</ID><AppTitle>desktop</AppTitle></App>
                <App><ID>0</ID><AppTitle>Invalid</AppTitle></App>
            </root>
            """;
        int calls = 0;
        using var paired = new GameStreamSessionControl(endpoint, "paired-host", null, new HttpClient(new Handler(request =>
        {
            var uri = request.RequestUri!;
            Check(uri.Scheme == "https" && uri.Host == endpoint.Host && uri.Port == 49184 && uri.AbsolutePath == "/applist",
                "list must use the host's authenticated HTTPS route");
            ++calls;
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(reply) });
        })));
        var apps = await paired.ListAppsAsync(default);
        Check(calls == 1 && apps.SequenceEqual(new[] { "Desktop", "Steam" }), "paired list preserves valid distinct app names");
        reply = """<root status_code="401"/>""";
        try
        {
            await paired.ListAppsAsync(default);
            throw new Exception("GameStream app list ignored rejected authorization.");
        }
        catch (IOException) { }
    }

    public static async Task VerifyCompanionAdvertisement()
    {
        using var listener = new System.Net.Sockets.TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var endpoint = new HostEndpoint("127.0.0.1", ((IPEndPoint)listener.LocalEndpoint).Port);
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        foreach (var (field, expected) in new[]
        {
            ("<PiuLinkCompanionPort>49111</PiuLinkCompanionPort>", 49111),
            ("", 48011),
            ("<PiuLinkCompanionPort>65536</PiuLinkCompanionPort>", 48011),
            ("<PiuLinkCompanionPort>-1</PiuLinkCompanionPort>", 48011)
        })
        {
            var read = QtCompanionIdentity.ReadIdentityAdvertisementAsync(endpoint, deadline.Token);
            using var peer = await listener.AcceptTcpClientAsync(deadline.Token);
            using var stream = peer.GetStream();
            await stream.ReadAsync(new byte[4096], deadline.Token);
            var response = $"<root><uniqueid>host-id</uniqueid><HttpsPort>49184</HttpsPort>{field}</root>";
            var header = $"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {response.Length}\r\n\r\n";
            await stream.WriteAsync(System.Text.Encoding.ASCII.GetBytes(header + response), deadline.Token);
            var result = await read;
            Check(result.Id == "host-id" && result.HttpsPort == 49184 && result.CompanionPort == expected,
                "use a valid advertised companion port independently of HTTPS, defaulting for legacy and invalid fields");
        }
    }

    public static async Task IncompleteServerInfo()
    {
        using var listener = new System.Net.Sockets.TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var endpoint = new HostEndpoint("127.0.0.1", ((IPEndPoint)listener.LocalEndpoint).Port);
        foreach (var cancel in new[] { false, true })
        {
            using var guard = new CancellationTokenSource(TimeSpan.FromSeconds(12));
            using var caller = new CancellationTokenSource();
            var read = QtCompanionIdentity.ReadIdentityAdvertisementAsync(endpoint, caller.Token);
            using var peer = await listener.AcceptTcpClientAsync(guard.Token);
            await peer.GetStream().WriteAsync("HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\n<root>"u8.ToArray(), guard.Token);
            if (cancel) caller.Cancel();
            try { await read.WaitAsync(guard.Token); }
            catch (OperationCanceledException) when (caller.IsCancellationRequested) { continue; }
            catch (TimeoutException) when (!cancel) { continue; }
            throw new Exception("Incomplete serverinfo unexpectedly returned.");
        }
    }

    public static async Task Run()
    {
        var root = new DirectoryInfo(AppContext.BaseDirectory);
        while (root is not null && !File.Exists(Path.Combine(root.FullName, "PiuLink.sln"))) root = root.Parent;
        var fixture = JsonNode.Parse(await File.ReadAllTextAsync(Path.Combine(root!.FullName, "contracts", "companion-v1.json")))!;
        var inventory = HostCompanionClient.ParseInventory(fixture["inventory"]!.ToJsonString());
        var privacyProfile = StreamProfile.Default with { Resolution = "1920x1080", FramesPerSecond = 60 };
        var physical = inventory.Displays[0] with { IsVirtual = false };
        var privacy = physical with { IsVirtual = true, DeviceId = "privacy-vdd", Modes = [new(1920, 1080, 60)] };
        var mixed = inventory with { Displays = [physical, privacy] };
        Check(HostCompanionClient.ResolvePrivacyDisplay(mixed, privacyProfile) == privacy, "privacy requires the virtual display with the requested mode");
        foreach (var unusable in new[] { new[] { physical }, new[] { physical, privacy with { Modes = [] } } })
        {
            bool rejected = false;
            try { HostCompanionClient.ResolvePrivacyDisplay(inventory with { Displays = unusable }, privacyProfile); }
            catch (InvalidOperationException) { rejected = true; }
            Check(rejected, "privacy must reject an unavailable virtual mode");
        }
        Check(inventory.Displays[2].SupportsExclusiveCapture, "older Windows inventories retain virtual exclusive capture");
        await VerifyMacVirtualCapture(privacyProfile);
        var unnamed = fixture["inventory"]!.DeepClone();
        unnamed["displays"]![0]!["name"] = "";
        Check(HostCompanionClient.ParseInventory(unnamed.ToJsonString()).Displays[0].Name == "Display 1",
            "an unnamed physical monitor must remain available");
        Check(inventory.Displays.Length == 3 && inventory.Displays[0].Name == inventory.Displays[1].Name &&
            inventory.Displays[0].DeviceId != inventory.Displays[1].DeviceId, "same-name monitors must remain distinct");
        Check(inventory.Displays[2].Width is null && inventory.VirtualRefreshRates.Contains(120), "nullable virtual modes");
        Check(inventory.SupportsWindowGathering, "Host advertises physical window gathering");
        Check(inventory.SupportsDisplayScaling && inventory.Displays[2].ScaleOptions!.Length == 0,
            "Unknown DPI capability must not advertise guessed options");
        var duplicateDevice = fixture["inventory"]!.DeepClone();
        duplicateDevice["displays"]![1]!["deviceId"] = duplicateDevice["displays"]![0]!["deviceId"]!.GetValue<string>();
        RejectInventory(duplicateDevice, "duplicate device IDs must not become ambiguous display choices");
        var invalidRate = fixture["inventory"]!.DeepClone();
        invalidRate["virtualRefreshRates"]![0] = 0;
        RejectInventory(invalidRate, "invalid virtual refresh rates must not become selectable settings");
        var missingModes = fixture["inventory"]!.DeepClone();
        missingModes["virtualResolutions"] = new JsonArray();
        Check(HostCompanionClient.ParseInventory(missingModes.ToJsonString()).Displays[2].Modes!.Length > 0,
            "Per-target modes remain usable without global compatibility arrays");
        var missingDisplays = fixture["inventory"]!.DeepClone();
        missingDisplays["displays"] = new JsonArray();
        RejectInventory(missingDisplays, "an empty display inventory must not produce an ambiguous automatic target");
        var gatherProfile = StreamProfile.Default with { GatherWindows = true };
        Check(HostCompanionClient.Selection(inventory.Displays[0], gatherProfile)["gatherWindows"] is true,
            "physical gathering must reach Host");
        Check(!HostCompanionClient.Selection(inventory.Displays[2], gatherProfile).ContainsKey("gatherWindows"),
            "virtual mode must not gather onto a physical screen");
        var scaleProfile = StreamProfile.Default with { DisplayScalePercent = 150 };
        Check(HostCompanionClient.Selection(inventory.Displays[0], scaleProfile)["scalePercent"] is 150,
            "Windows display scale must reach Host");
        Check(!HostCompanionClient.Selection(null, scaleProfile).ContainsKey("scalePercent"),
            "automatic selection without a resolved display must not send an ambiguous scale target");
        // The contract uses an explicit virtual mode; it must not silently
        // depend on whatever the interactive client currently defaults to.
        var contractProfile = StreamProfile.Default with { Resolution = "1920x1080" };
        HostDisplay?[] choices = [inventory.Displays[2], inventory.Displays[0], null];
        for (int i = 0; i < choices.Length; i++)
            Check(JsonNode.DeepEquals(fixture["selectionRequests"]![i], JsonSerializer.SerializeToNode(
                HostCompanionClient.Selection(choices[i], contractProfile))), "request contract " + i);
        var endpoint = HostEndpoint.Parse("[fd7a:115c:a1e0::1]");
        Check(HostCompanionClient.Endpoint(endpoint, "/v1/displays").AbsoluteUri ==
            "http://[fd7a:115c:a1e0::1]:48011/v1/displays", "IPv6 companion URL");
        int calls = 0;
        using var http = new HttpClient(new Handler(async request => {
            var body = JsonNode.Parse(await request.Content!.ReadAsStringAsync())!.AsObject();
            Check(Guid.TryParse(body["requestId"]?.GetValue<string>(), out _), "opaque preparation request ID");
            body.Remove("requestId");
            Check(JsonNode.DeepEquals(body, fixture["selectionRequests"]![0]), "wire body");
            return ++calls == 1 ? new(HttpStatusCode.Conflict) : new(HttpStatusCode.OK) { Content = new StringContent("{\"status\":\"ready\"}") };
        }));
        using var client = new HostCompanionClient(http);
        await client.PrepareAsync(endpoint, choices[0], contractProfile, default);
        Check(calls == 2, "busy host retry");
        using var retainedHttp = new HttpClient(new Handler(_ => Task.FromResult(new HttpResponseMessage(HttpStatusCode.Conflict) {
            Content = new StringContent("{\"error\":\"retained_application\"}") })));
        using var retainedClient = new HostCompanionClient(retainedHttp);
        try { await retainedClient.PrepareAsync(endpoint, null, StreamProfile.Default, default); throw new Exception("Retained session was not reported"); }
        catch (RetainedDisplayRouteException) { }
        foreach (var body in new[] { "{}", "{\"status\":\"error\"}", new string('x', 4097) }) {
            using var badHttp = new HttpClient(new Handler(_ => Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(body) })));
            using var badClient = new HostCompanionClient(badHttp);
            try { await badClient.PrepareAsync(endpoint, null, StreamProfile.Default, default); throw new Exception("Invalid response accepted"); }
            catch (IOException) { }
        }
        using var cancelled = new CancellationTokenSource(); cancelled.Cancel();
        try { await client.PrepareAsync(endpoint, null, StreamProfile.Default, cancelled.Token); throw new Exception("Cancellation ignored"); }
        catch (OperationCanceledException) { }

        var file = Path.Combine(Path.GetTempPath(), "piulink-parity-" + Guid.NewGuid() + ".json");
        try {
            var repo = new JsonHostRepository(file);
            var old = new HostProfile(Guid.NewGuid(), "desktop", "host.local", DateTimeOffset.UtcNow);
            await File.WriteAllTextAsync(file, JsonSerializer.Serialize(new[] { new { old.Id, old.Name, old.Address, old.CreatedAt } }, new JsonSerializerOptions(JsonSerializerDefaults.Web)));
            Check((await repo.LoadAsync())[0].StreamSettings is null, "legacy settings migration");
            var updated = old with { StreamSettings = StreamProfile.Default with { FramesPerSecond = 120 }, DisplayId = choices[0]!.DeviceId, RecentApplications = ["Desktop"] };
            await repo.SaveAsync([updated]);
            var loaded = (await repo.LoadAsync())[0];
            Check(loaded.StreamSettings == updated.StreamSettings && loaded.DisplayId == updated.DisplayId && loaded.RecentApplications!.SequenceEqual(updated.RecentApplications), "per-host preferences roundtrip");
        } finally { File.Delete(file); }
    }

    private static async Task VerifyMacVirtualCapture(StreamProfile profile)
    {
        var inventory = HostCompanionClient.ParseInventory("""
            {
              "exclusiveDisplay": false,
              "displays": [{
                "captureIndex": 0, "deviceId": "macos:314159265", "name": "Fixture virtual",
                "isVirtual": true, "supportsExclusiveCapture": false, "width": 1280, "height": 720
              }],
              "virtualResolutions": [], "virtualRefreshRates": []
            }
            """);
        var display = HostCompanionClient.ResolveStreamDisplay(inventory, "macos:314159265", profile)
            ?? throw new Exception("Mac virtual output was unavailable");
        Check(display.IsVirtual && !display.SupportsExclusiveCapture && display.Modes?.Length == 0,
            "Mac virtual capture is selectable without a Windows desktop mode");
        bool privacyDenied = false;
        try
        {
            HostCompanionClient.ResolvePrivacyDisplay(
                inventory with { Displays = [display with { Modes = [new(1920, 1080, 60)] }] }, profile);
        }
        catch (InvalidOperationException) { privacyDenied = true; }
        Check(privacyDenied, "a nonexclusive virtual output must never qualify as a privacy display");

        var endpoint = HostEndpoint.Parse("192.0.2.83");
        const string permit = "fixture-permit";
        using var http = new HttpClient(new Handler(async request =>
        {
            Check(request.RequestUri?.AbsoluteUri == "https://192.0.2.83:48011/v1/displays/select",
                "Mac virtual capture uses the existing companion lease");
            var body = JsonNode.Parse(await request.Content!.ReadAsStringAsync())!.AsObject();
            Check(Guid.TryParse(body["requestId"]?.GetValue<string>(), out _), "Mac uses a fresh lease UUID");
            body.Remove("requestId");
            Check(JsonNode.DeepEquals(body, JsonNode.Parse("""
                {"deviceId":"macos:314159265","exclusive":false,"accessPermit":"fixture-permit"}
                """)), "Mac virtual lease must carry the output and permit without desktop overrides");
            return new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent("{\"status\":\"ready\"}") };
        }));
        using var client = new HostCompanionClient(http);
        await client.PrepareAsync(endpoint, display, profile with { DisplayScalePercent = 150 }, default, permit);
    }
    public static async Task DiscoverMixedResponses()
    {
        using var http = new HttpClient(new Handler(request => Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) {
            Content = new StringContent(request.RequestUri is { Host: "127.0.0.3", Port: 47989 } ?
                "<root><appversion>7.1</appversion><hostname>Test Host</hostname></root>" : "unrelated device") })));
        var hosts = await LanHostDiscoveryService.ProbeAddressesAsync(http, ["127.0.0.2", "127.0.0.3"], default);
        Check(hosts.Count == 1 && hosts[0] == new DiscoveredHost("Test Host", "127.0.0.3:47989"), "Mixed discovery results");
        var identity = Guid.NewGuid();
        const int advertisedPort = 41715;
        var advertised = new HostEndpoint("fe80::2%7", advertisedPort);
        var refused = new HostEndpoint("127.0.0.1", advertisedPort + 1);
        int requests = 0;
        using var bonjourHttp = new HttpClient(new Handler(request =>
        {
            ++requests;
            if (request.RequestUri is { Port: advertisedPort, AbsolutePath: "/serverinfo" } uri)
            {
                Check(uri.DnsSafeHost == advertised.Host, "discovery preserves the advertised IPv6 scope");
                return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(
                    $"<root status_code=\"200\"><appversion>7.1</appversion><hostname>Bonjour Host</hostname><uniqueid>{identity:D}</uniqueid></root>") });
            }
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(
                "<root status_code=\"403\"><appversion>7.1</appversion><hostname>Refused</hostname></root>") });
        }));
        var bonjour = await LanHostDiscoveryService.ProbeEndpointsAsync(bonjourHttp, [advertised, refused, advertised], default);
        Check(requests == 2 && bonjour.Count == 1 && bonjour[0].HostId == identity &&
            bonjour[0].Address == "[fe80::2%7]:41715" && bonjour[0].Name == "Bonjour Host",
            "advertised endpoint, port, protocol status and host identity must agree");

        using var legacyPreferredHttp = new HttpClient(new Handler(request => Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK)
        {
            Content = new StringContent(
                $"<root status_code=\"200\"><appversion>7.1</appversion><hostname>Dual Port</hostname><uniqueid>{identity:D}</uniqueid></root>")
        })));
        var deduped = await LanHostDiscoveryService.ProbeEndpointsAsync(
            legacyPreferredHttp,
            [new HostEndpoint("127.0.0.4", 47989), new HostEndpoint("127.0.0.4", 48989)],
            default,
            47989);
        Check(deduped.Count == 1 && deduped[0].Address == "127.0.0.4:47989",
            "explicit customPort 47989 must win dedup over 48989");
        var invite = new PiuLink.Rendezvous.HostInvite(new string('0', 64), identity);
        var attempts = new List<int>();
        using var inviteHttp = new HttpClient(new Handler(request =>
        {
            var port = request.RequestUri!.Port;
            attempts.Add(port);
            var id = port is 47989 or advertisedPort ? identity : Guid.Empty;
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(
                $"<root status_code=\"200\"><uniqueid>{id:D}</uniqueid></root>") });
        }));
        var legacy = await invite.ProbeAsync(inviteHttp, IPAddress.Parse("192.168.1.8"), null, default);
        Check(legacy?.ToString() == "192.168.1.8:47989" && attempts.SequenceEqual(new[] { 48989, 47989 }),
            "an invitation should continue when the new port has the wrong host and retain the verified legacy port");
        attempts.Clear();
        var cached = await invite.ProbeAsync(inviteHttp, IPAddress.Parse("fd00::20"), advertisedPort, default);
        Check(cached?.ToString() == "[fd00::20]:41715" && attempts.SequenceEqual(new[] { advertisedPort }),
            "an invitation should reuse its explicit, verified IPv6 endpoint");
        var oldInfo = "<root><appversion>7.1</appversion></root>";
        Check(GameStreamHttpClient.ParseServerInfo(oldInfo, 47989).HttpsPort == 47984 &&
            GameStreamHttpClient.ParseServerInfo(oldInfo, 48989).HttpsPort == 48984 &&
            GameStreamHttpClient.ParseServerInfo(oldInfo, 41715).HttpsPort == 41710,
            "without the HTTPS advertisement, derive it from the exact HTTP endpoint");
        using var stopped = new CancellationTokenSource();
        stopped.Cancel();
        try { await LanHostDiscoveryService.ProbeAddressesAsync(http, ["127.0.0.3"], stopped.Token); throw new Exception("Discovery ignored cancellation"); }
        catch (OperationCanceledException) { }
    }

    public static async Task VerifyExactInviteEndpoints()
    {
        var identity = Guid.NewGuid();
        var invite = new PiuLink.Rendezvous.HostInvite(new string('0', 64), identity,
            HostKey: new string('A', 64), AccessSecret: new string('B', 64), LocalHints: "192.168.1.8:49189");
        var attempts = new List<Uri>();
        using var direct = new HttpClient(new Handler(request =>
        {
            attempts.Add(request.RequestUri!);
            var uri = request.RequestUri!;
            var id = uri.Port is 47989 or 48989 or 51200 ? identity : Guid.Empty;
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(
                $"<root status_code=\"200\"><uniqueid>{id:D}</uniqueid></root>") });
        }));
        using var directory = new HttpClient(new Handler(_ => throw new Exception("LAN invitation contacted the directory.")));
        Task<string> Punch(CancellationToken _) => throw new Exception("LAN invitation attempted P2P.");
        try
        {
            await invite.ResolveWithClientsAsync("192.168.1.9:48989", default, direct, directory, Punch);
            throw new Exception("The resolver accepted a different host identity on the advertised port.");
        }
        catch (IOException)
        {
            Check(attempts.Count == 1 && attempts[0].AbsoluteUri == "http://192.168.1.8:49189/serverinfo",
                "an explicit invitation must contact only its advertised endpoint even after an identity failure");
        }
        attempts.Clear();
        var mixed = invite with { LocalHints = "192.168.1.8:49189~[fd00::2]:51200" };
        var exact = await mixed.ResolveWithClientsAsync("192.168.1.9:48989", default, direct, directory, Punch);
        Check(exact == "[fd00::2]:51200" && attempts.Count == 2 && attempts.All(uri => uri.Port is 49189 or 51200),
            "the resolver must retain the matching explicitly declared IPv6 route");

        attempts.Clear();
        mixed = invite with { LocalHints = "192.168.1.8:49189~192.168.2.7" };
        var standard = await mixed.ResolveWithClientsAsync(null, default, direct, directory, Punch);
        Check(standard == "192.168.2.7:48989" && attempts.Count == 2,
            "a legacy bare hint in a mixed invitation must retain standard port probing");

        try
        {
            await DirectInviteClient.ConnectAsync(invite, default);
            throw new Exception("A LAN-only invitation reached the P2P route.");
        }
        catch (IOException error) when (error.Message.Contains("直连", StringComparison.Ordinal)) { }

        var stages = new List<InviteConnectionStage>();
        try
        {
            await HostEndpoint.ResolveAsync(invite.Link, "127.0.0.1:48989", new CancellationToken(true),
                useP2p: true, progress: new RecordProgress<InviteConnectionStage>(stages));
            throw new Exception("Invitation resolution ignored cancellation.");
        }
        catch (OperationCanceledException)
        {
            Check(stages.SequenceEqual(new[] { InviteConnectionStage.PublishedAddresses }),
                "the regular entry point must skip tunnel reuse and P2P, even when explicitly requested");
        }

        var customInvite = new PiuLink.Rendezvous.HostInvite(new string('0', 64), identity)
            .WithDeviceAccess(new string('1', 64), new string('A', 64), [IPAddress.Parse("192.168.1.25")], 49100);
        Check(customInvite.IsDirectOnly && customInvite.LocalHints == "192.168.1.25:49100",
            "WithDeviceAccess must encode non-default custom port hints");
        var defaultPortInvite = new PiuLink.Rendezvous.HostInvite(new string('0', 64), identity)
            .WithDeviceAccess(new string('1', 64), new string('A', 64), [IPAddress.Parse("192.168.1.25")], 48989);
        Check(!defaultPortInvite.IsDirectOnly && defaultPortInvite.LocalHints == "192.168.1.25",
            "WithDeviceAccess on default port must preserve bare local hints");

        attempts.Clear();
        var customDirInvite = defaultPortInvite with { LocalHints = "192.168.2.8" };
        using var customPortHttp = new HttpClient(new Handler(request =>
        {
            attempts.Add(request.RequestUri!);
            var uri = request.RequestUri!;
            var id = uri.Port == 49100 ? identity : Guid.Empty;
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(
                $"<root status_code=\"200\"><uniqueid>{id:D}</uniqueid></root>") });
        }));
        var resolvedCustom = await customDirInvite.ResolveWithClientsAsync(null, default, customPortHttp, directory, Punch, preferredPort: 49100);
        Check(resolvedCustom == "192.168.2.8:49100" && attempts.Count == 1,
            "bare invitation hints must probe preferredPort first");
    }

    public static async Task VerifyBugfixContracts()
    {
        GameStreamHttpClient.EnsureXmlStatusOk("<root status_code=\"200\"/>");
        GameStreamHttpClient.EnsureXmlStatusOk("<root/>");
        foreach (var status in new[] { "400", "409" })
        {
            try
            {
                GameStreamHttpClient.EnsureXmlStatusOk($"<root status_code=\"{status}\" status_message=\"rejected\"/>");
                throw new Exception($"Expected status_code {status} to throw");
            }
            catch (IOException) { }
        }
        Check(!GameStreamHttpClient.IsQuitAccepted("<root/>"), "missing <cancel> must not count as quit success");
        Check(!GameStreamHttpClient.IsQuitAccepted("<root><cancel>0</cancel></root>"), "cancel=0 must fail");
        Check(GameStreamHttpClient.IsQuitAccepted("<root><cancel>1</cancel></root>"), "cancel=1 must succeed");

        var modeCalls = 0;
        using var modeHttp = new HttpClient(new Handler(_ =>
        {
            modeCalls++;
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.Conflict)
            {
                Content = new StringContent("{\"error\":\"display_mode_unavailable\"}")
            });
        }));
        using var modeClient = new HostCompanionClient(modeHttp);
        try
        {
            await modeClient.PrepareAsync(HostEndpoint.Parse("127.0.0.1"), null, StreamProfile.Default, default);
            throw new Exception("display_mode_unavailable must fail fast");
        }
        catch (IOException) { }
        Check(modeCalls == 1, "display_mode_unavailable must not retry 40 times");

        var oversized = new string('A', 40 * 1024);
        using var discoveryHttp = new HttpClient(new Handler(request => Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK)
        {
            Content = new StringContent(request.RequestUri is not { Host: "127.0.0.3", Port: 48989 }
                ? $"<root><appversion>7.1</appversion><hostname>{oversized}</hostname></root>"
                : "<root><appversion>7.1</appversion><hostname>Bounded Host</hostname></root>")
        })));
        var discovered = await LanHostDiscoveryService.ProbeAddressesAsync(discoveryHttp, ["127.0.0.2", "127.0.0.3"], default);
        Check(discovered.Count == 1 && discovered[0] == new DiscoveredHost("Bounded Host", "127.0.0.3:48989"),
            "oversized discovery response must be skipped");

        var idDir = Path.Combine(Path.GetTempPath(), "piulink-id-" + Guid.NewGuid().ToString("N"));
        try
        {
            var identities = await Task.WhenAll(Enumerable.Range(0, 6).Select(_ => Task.Run(() =>
            {
                using var identity = GameStreamIdentity.LoadOrCreate(idDir);
                return (identity.UniqueId, Certificate: Convert.ToHexString(identity.PemCertificate));
            })));
            Check(identities.Distinct().Count() == 1, "concurrent initialization must return the same persisted identity");
            using var reloaded = GameStreamIdentity.LoadOrCreate(idDir);
            Check(!string.IsNullOrWhiteSpace(reloaded.UniqueId) &&
                (reloaded.UniqueId, Convert.ToHexString(reloaded.PemCertificate)) == identities[0],
                "reloading must preserve the identity created by concurrent callers");
        }
        finally { if (Directory.Exists(idDir)) Directory.Delete(idDir, true); }
    }

    public static async Task VerifyGameStreamShutdown()
    {
        await VerifyCompanionSessionControl();
        const string hostId = "a47234ea-2ec0-4ad3-bccf-5ebfe664cf79";
        const int httpsPort = 49184;
        const string pending = "<cancel>0</cancel><cancelpending>1</cancelpending>";
        var endpoint = HostEndpoint.Parse("127.24.19.7:49189");
        static HttpResponseMessage Reply(string xml, HttpStatusCode status = HttpStatusCode.OK, int? xmlStatus = null) =>
            new(status) { Content = new StringContent($"<root status_code=\"{xmlStatus ?? (int)status}\">{xml}</root>") };
        static string Status(string id, int app, string state, int pair = 1) =>
            $"<uniqueid>{id}</uniqueid><PairStatus>{pair}</PairStatus><currentgame>{app}</currentgame><state>{state}</state>";

        foreach (var cancelReply in new[]
        {
            Reply("<cancel>1</cancel>"),
            Reply(pending, xmlStatus: 503),
            Reply(pending, HttpStatusCode.ServiceUnavailable)
        })
        {
            var requests = new List<string>();
            using var control = new GameStreamSessionControl(endpoint, hostId, httpsPort, new HttpClient(new Handler(request =>
            {
                var uri = request.RequestUri!;
                Check(request.Method == HttpMethod.Get && uri.Scheme == "https" && uri.Host == endpoint.Host &&
                      uri.Port == httpsPort && uri.Query.Contains("uniqueid=", StringComparison.Ordinal),
                    "cancel and readback must use the captured HTTPS forwarding address and advertised port");
                requests.Add(uri.AbsolutePath);
                return Task.FromResult(requests.Count switch
                {
                    1 => cancelReply,
                    2 => Reply(Status(hostId, 42, "SUNSHINE_SERVER_BUSY")),
                    _ => Reply(Status(hostId.ToUpperInvariant(), 0, "SUNSHINE_SERVER_FREE"))
                });
            })));
            await control.QuitAsync(default);
            Check(requests.SequenceEqual(["/cancel", "/serverinfo", "/serverinfo"]),
                "each accepted or pending cancel should be dispatched once while authenticated readback waits for idle");
        }

        foreach (var (response, expectedCalls) in new[]
        {
            (Reply("<cancel>0</cancel>", HttpStatusCode.ServiceUnavailable), 1),
            (Reply("<cancel>0</cancel>", xmlStatus: 503), 1),
            (Reply(pending), 1),
            (Reply(pending, xmlStatus: 403), 1),
            (Reply("<cancel>0</cancel><cancelpending>0</cancelpending>", HttpStatusCode.ServiceUnavailable), 1),
            (Reply(pending, HttpStatusCode.Unauthorized, xmlStatus: 503), 1),
            (Reply(pending, HttpStatusCode.Forbidden, xmlStatus: 503), 1),
            (Reply(Status(Guid.NewGuid().ToString(), 0, "SUNSHINE_SERVER_FREE")), 2),
            (Reply(Status(hostId, 0, "SUNSHINE_SERVER_FREE", pair: 0)), 2),
            (Reply($"<uniqueid>{hostId}</uniqueid><PairStatus>1</PairStatus><state>SUNSHINE_SERVER_FREE</state>"), 2)
        })
        {
            int count = 0;
            using var control = new GameStreamSessionControl(endpoint, hostId, httpsPort, new HttpClient(new Handler(request =>
            {
                count++;
                return Task.FromResult(expectedCalls == 2 && request.RequestUri!.AbsolutePath == "/cancel"
                    ? Reply("<cancel>1</cancel>") : response);
            })));
            try
            {
                await control.QuitAsync(default);
                throw new InvalidOperationException("Shutdown unexpectedly accepted an unconfirmed state.");
            }
            catch (Exception error) when (error is IOException or HttpRequestException) { }
            Check(count == expectedCalls, "shutdown must stop on a rejected cancel or invalid authenticated state");
        }
    }

    private static async Task VerifyCompanionSessionControl()
    {
        var endpoint = HostEndpoint.Parse("paired.example:49189");
        using var unrelated = new HttpClient(new Handler(_ => throw new InvalidOperationException("Unexpected credential fallback")));
        using var companion = new HostCompanionClient(unrelated);
        foreach (var scenario in new[] { "success", "forbidden", "tls-failure", "scoped" })
        {
            var paths = new List<string>();
            string? prepared = null;
            using var control = new GameStreamSessionControl(endpoint, "paired-host-id", 49184, new HttpClient(new Handler(async request =>
            {
                var uri = request.RequestUri!;
                Check(uri.Scheme == "https" && uri.Host == endpoint.Host && uri.Port == 49211 &&
                    request.Method == HttpMethod.Post, "display requests must use the captured control address");
                paths.Add(uri.AbsolutePath);
                using var body = JsonDocument.Parse(await request.Content!.ReadAsStringAsync());
                var id = body.RootElement.GetProperty("requestId").GetString();
                if (uri.AbsolutePath == "/v1/displays/select")
                {
                    Check(Guid.TryParse(id, out _) && body.RootElement.GetProperty("accessPermit").GetString() == "test-permit",
                        "selection retains its grant and request identity");
                    prepared = id;
                    return new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent("{\"status\":\"ready\"}") };
                }
                Check(uri.AbsolutePath == "/v1/displays/lease" && id == prepared &&
                    body.RootElement.GetProperty("action").GetString() == "abort",
                    "release must address the selected display lease");
                if (scenario == "tls-failure") throw new HttpRequestException("TLS authentication failed");
                return new HttpResponseMessage(scenario == "forbidden" ? HttpStatusCode.Forbidden : HttpStatusCode.OK);
            })), companionPort: 49211);
            await companion.AbortAsync(control);
            bool scoped = scenario == "scoped";
            var newer = Guid.NewGuid().ToString();
            if (scoped) GameStreamHttpClient.PreparedRequests[endpoint.Host] = newer;
            var id = await companion.PrepareAsync(control, null, StreamProfile.Default, default, "test-permit", registerForEngine: !scoped);
            Check(id == prepared, "prepared request must match the selection the paired Host received");
            if (scoped)
                Check(GameStreamHttpClient.PreparedRequests[endpoint.Host] == newer,
                    "a launch-scoped preparation must not replace the host-wide entry");
            // Another launch may publish a newer ID while this control is closing.
            GameStreamHttpClient.PreparedRequests[endpoint.Host] = newer;
            try
            {
                await companion.AbortAsync(control);
                Check(scenario is "success" or "scoped", "an unavailable or denying paired channel must fail");
            }
            catch (HttpRequestException error) when (
                (scenario == "forbidden" && error.StatusCode == HttpStatusCode.Forbidden) ||
                (scenario == "tls-failure" && error.StatusCode == null)) { }
            await companion.AbortAsync(control);
            Check(paths.SequenceEqual(["/v1/displays/select", "/v1/displays/lease"]),
                "reuse the paired control, including after denial, and only release once");
            Check(GameStreamHttpClient.PreparedRequests.TryRemove(endpoint.Host, out var remaining) && remaining == newer,
                "an older session must leave the newer preparation available to its viewer");
        }
    }

    private static void Check(bool value, string message) { if (!value) throw new Exception(message); }
    private static void RejectInventory(JsonNode inventory, string message)
    {
        try
        {
            HostCompanionClient.ParseInventory(inventory.ToJsonString());
            throw new Exception(message);
        }
        catch (IOException) { }
    }
    internal static async Task VerifyLiveStreamModes()
    {
        var sessionId = Guid.NewGuid().ToString("D");
        var key = new string('a', 64);
        var endpoint = HostEndpoint.Parse("127.0.0.1");
        var writes = new List<HostDisplayMode>();
        var echoActual = true;
        using var http = new HttpClient(new Handler(async request =>
        {
            Check(request.Method == HttpMethod.Post &&
                request.RequestUri?.AbsoluteUri == "https://127.0.0.1:48011/v1/displays/session", "paired display route");
            var body = JsonNode.Parse(await request.Content!.ReadAsStringAsync())!;
            Check(body["sessionId"]!.GetValue<string>() == sessionId, "use the current session lease");
            if (body["action"]!.GetValue<string>() == "list")
                return new HttpResponseMessage(HttpStatusCode.OK) {
                    Content = JsonContent.Create(new {
                        outputs = new[] { new { key, active = true, capture = true }, new { key = new string('b', 64), active = true, capture = false } },
                        encodedVideo = new { width = 1600, height = 1000, fps = 60 }
                    })
                };
            Check(body["action"]!.GetValue<string>() == "stream-mode" &&
                body["key"]!.GetValue<string>() == key, "apply to the current capture output");
            var requested = new HostDisplayMode(body["width"]!.GetValue<int>(), body["height"]!.GetValue<int>(),
                body["fps"]!.GetValue<int>());
            writes.Add(requested);
            return new HttpResponseMessage(HttpStatusCode.OK) {
                Content = JsonContent.Create(new { encodedVideo = new {
                    width = requested.Width, height = requested.Height, fps = echoActual ? requested.Fps : 59
                } })
            };
        }));
        using var client = new HostCompanionClient(http);
        var resized = await client.RequestLiveStreamModeAsync(endpoint, sessionId, -1920, default);
        Check(resized == new HostDisplayMode(1920, 1200, 60), "retain aspect ratio and current frame rate");
        var changedFps = await client.RequestLiveStreamModeAsync(endpoint, sessionId, 120, default);
        Check(changedFps == new HostDisplayMode(1600, 1000, 120), "retain current encoded dimensions");
        await client.RequestLiveStreamModeAsync(endpoint, sessionId, 60, default);
        Check(writes.SequenceEqual([resized, changedFps]), "skip an unchanged mode");
        echoActual = false;
        try
        {
            await client.RequestLiveStreamModeAsync(endpoint, sessionId, 30, default);
            throw new Exception("the client accepted an unconfirmed frame rate");
        }
        catch (IOException) { }
    }

    internal static async Task VerifyLiveDisplays()
    {
        var endpoint = HostEndpoint.Parse("127.0.0.1");
        var sessionId = Guid.NewGuid().ToString("D");
        var idA = Guid.NewGuid().ToString("D");
        var idB = Guid.NewGuid().ToString("D");
        var keyA = new string('a', 64);
        var keyB = new string('b', 64);
        var before = new HostDisplayMode(1920, 1080, 60);
        var after = new HostDisplayMode(1600, 900, 60);
        var active = keyA;
        var desktopMode = before;
        var encodedMode = before;
        var hasKeys = true;
        var sameLabels = true;
        var virtualB = false;
        var legacyDesktop = false;
        var wrongCapture = false;
        var wrongResize = false;
        var mutations = new List<(string Action, string Key)>();

        HttpResponseMessage JsonReply(object payload) =>
            new(HttpStatusCode.OK) { Content = JsonContent.Create(payload) };

        using var http = new HttpClient(new Handler(async request =>
        {
            Check(request.RequestUri?.Scheme == "https" && request.RequestUri.Port == 48011, "paired TLS companion");
            var nameA = "Studio Panel";
            var nameB = sameLabels ? nameA : "Editing Panel";
            if (request.Method == HttpMethod.Get)
            {
                Check(request.RequestUri!.AbsolutePath == "/v1/displays", "live display inventory route");
                return JsonReply(new {
                    supportsSessionDisplays = true, supportsSessionOutputKeys = hasKeys,
                    virtualResolutions = Array.Empty<HostResolution>(), virtualRefreshRates = Array.Empty<int>(),
                    displays = new[] {
                        new { captureIndex = 0, deviceId = idA, name = nameA, isVirtual = false, sessionOutputKey = hasKeys ? keyA : null, width = 1920, height = 1080 },
                        new { captureIndex = 1, deviceId = idB, name = nameB, isVirtual = virtualB, sessionOutputKey = hasKeys ? keyB : null, width = 1920, height = 1080 }
                    }
                });
            }
            Check(request.Method == HttpMethod.Post && request.RequestUri!.AbsolutePath == "/v1/displays/session",
                "mutations use the authenticated session route");
            var body = JsonNode.Parse(await request.Content!.ReadAsStringAsync())!;
            Check(body["sessionId"]!.GetValue<string>() == sessionId, "every action must carry the active lease");
            var action = body["action"]!.GetValue<string>();
            if (action != "list")
            {
                var key = body["key"]!.GetValue<string>();
                mutations.Add((action, key));
                if (action == "capture")
                {
                    Check(key == idB, "switch must use native DeviceId and not the topology key");
                    if (!wrongCapture) active = keyB;
                }
                else
                {
                    Check(action == (legacyDesktop ? "resize-stream" : "resize-display-stream") && key == keyB,
                        "resize must use the live topology key and the supported endpoint action");
                    Check(body["width"]!.GetValue<int>() == after.Width && body["height"]!.GetValue<int>() == after.Height &&
                        body["fps"] is null, "resize must preserve the desktop refresh rate");
                    desktopMode = after;
                    if (!wrongResize) encodedMode = after;
                }
            }
            var desktop = new { key = active, current = desktopMode, modes = new[] {
                before, after, new HostDisplayMode(1900, 1080, 120), new HostDisplayMode(321, 240, 60)
            } };
            return JsonReply(new {
                outputs = new[] {
                    new { key = keyA, capture = active == keyA, active = true, name = nameA, @virtual = false },
                    new { key = keyB, capture = active == keyB, active = true, name = nameB, @virtual = virtualB }
                },
                encodedVideo = encodedMode,
                captureDesktop = legacyDesktop ? null : desktop,
                virtualDesktop = legacyDesktop ? desktop : null
            });
        }));

        using var client = new HostCompanionClient(http);
        var initial = await client.GetLiveDisplayMenuAsync(endpoint, sessionId, default);
        Check(initial.Captures.Count == 2 && initial.Captures.Single(c => c.IsCurrent).DeviceId == idA,
            "same-name physical displays must be distinguished by stable identity");
        Check(initial.Desktop is { } offered && offered.Key == keyA && offered.Modes.SequenceEqual(new[] { after, before }),
            "host-advertised modes preserve the current display clock and valid video dimensions");

        var second = initial.Captures.Single(c => c.DeviceId == idB);
        wrongCapture = true;
        await RejectAsync(() => client.SwitchLiveCaptureAsync(endpoint, sessionId, second, default), "unconfirmed capture");
        wrongCapture = false;
        var switched = await client.SwitchLiveCaptureAsync(endpoint, sessionId, second, default);
        Check(switched.Capture.IsCurrent && switched.Capture.Key == keyB, "switch reports the Host-confirmed capture");
        var writes = mutations.Count;
        await RejectAsync(() => client.ResizeLiveDesktopAsync(endpoint, sessionId, keyA, after, default), "stale desktop");
        Check(mutations.Count == writes, "stale capture key must fail before a resize write");

        wrongResize = true;
        await RejectAsync(() => client.ResizeLiveDesktopAsync(endpoint, sessionId, keyB, after, default), "unconfirmed video size");
        wrongResize = false;
        var resized = await client.ResizeLiveDesktopAsync(endpoint, sessionId, keyB, after, default);
        Check(resized.Current == after && resized.EncodedVideo == after, "accept only aligned desktop and encoder dimensions");
        writes = mutations.Count;
        await client.ResizeLiveDesktopAsync(endpoint, sessionId, keyB, after, default);
        Check(mutations.Count == writes, "already applied desktop mode must not write again");

        hasKeys = false;
        var ambiguous = await client.GetLiveDisplayMenuAsync(endpoint, sessionId, default);
        Check(ambiguous.Captures.Count == 0, "old Host with ambiguous display names must not allow switching by guesswork");
        sameLabels = false;
        virtualB = true;
        legacyDesktop = true;
        desktopMode = encodedMode = before;
        var legacy = await client.GetLiveDisplayMenuAsync(endpoint, sessionId, default);
        Check(legacy.Captures.Count == 2 && legacy.Desktop is { IsVirtual: true }, "unique older displays and virtual desktop remain usable");
        await client.ResizeLiveDesktopAsync(endpoint, sessionId, keyB, after, default);
        Check(mutations.Last() == ("resize-stream", keyB), "older Host uses its coupled virtual resize action");

        active = keyA;
        hasKeys = true;
        sameLabels = true;
        legacyDesktop = false;
        desktopMode = encodedMode = before;
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(8));
        await using var channel = new PiuLinkEngineChannel();
        using var peer = new NamedPipeClientStream(".", channel.PipeName, PipeDirection.InOut, PipeOptions.Asynchronous);
        var waiting = channel.WaitForConnectionAsync(TimeSpan.FromSeconds(4), deadline.Token);
        await peer.ConnectAsync(deadline.Token);
        await waiting;
        using var reader = new StreamReader(peer, leaveOpen: true);
        var coordinator = new LiveDisplayCoordinator(client, endpoint, sessionId);
        var sample = new PiuLinkEngineTelemetry(1, 1, "streaming", "HEVC", 0, 0, 0, 0, false, false, "off",
            60, 0, 0, 0, 0, 0, 0, DisplayMenuSupported: true);
        var initialRead = ReadPipeCommand();
        await coordinator.HandleTelemetryAsync(channel, sample, deadline.Token);
        var snapshot = await initialRead;
        Check(snapshot["command"]!.GetValue<string>() == "displayMenuSnapshot", "first telemetry publishes menu");
        var firstSnapshot = snapshot["data"]!.GetValue<string>();
        var token = int.Parse(firstSnapshot.Split(';').Select(row => row.Split(','))
            .Single(row => row[1] == "1" && row[2] == "0")[0]);
        var appliedRead = ReadPipeCommandPair();
        var status = await coordinator.HandleTelemetryAsync(channel, sample with { DisplayModeRequest = token }, deadline.Token);
        var (updatedSnapshot, result) = await appliedRead;
        Check(status?.Contains("已切换") == true && result["value"]?.GetValue<int>() == 60 &&
            updatedSnapshot["data"]!.GetValue<string>() != firstSnapshot && active == keyB, "pipe confirms actual capture and updates menu");
        writes = mutations.Count;
        var rejectedRead = ReadPipeCommandPair();
        await coordinator.HandleTelemetryAsync(channel, sample with { DisplayModeRequest = token }, deadline.Token);
        var (_, denied) = await rejectedRead;
        Check(denied["value"]?.GetValue<int>() == 0 && mutations.Count == writes, "a stale menu token cannot mutate the host");

        async Task<JsonNode> ReadPipeCommand() =>
            JsonNode.Parse(await reader.ReadLineAsync(deadline.Token) ?? throw new IOException("Engine pipe closed."))!;

        async Task<(JsonNode, JsonNode)> ReadPipeCommandPair() => (await ReadPipeCommand(), await ReadPipeCommand());

        static async Task RejectAsync(Func<Task> action, string operation)
        {
            try { await action(); }
            catch (IOException) { return; }
            throw new Exception("Client accepted " + operation);
        }
    }

    private sealed class RecordProgress<T>(List<T> values) : IProgress<T>
    {
        public void Report(T value) => values.Add(value);
    }

    public static async Task CompanionJsonHasContentLength()
    {
        var received = new HashSet<string>();
        bool legacy = true;
        string lease = Guid.NewGuid().ToString("D");
        using var client = new HttpClient(new Handler(async request =>
        {
            string path = request.RequestUri!.AbsolutePath;
            long? declared = request.Content!.Headers.ContentLength;
            var bytes = await request.Content.ReadAsByteArrayAsync();
            Check(declared == bytes.Length, "Companion requests declare their UTF-8 byte count before transmission");
            using var body = JsonDocument.Parse(bytes);
            Check(body.RootElement.GetProperty("sessionId").GetString() == lease, "payload carries the active lease");
            received.Add(path);
            return path.EndsWith("/input-status", StringComparison.Ordinal)
                ? new(HttpStatusCode.OK) { Content = new StringContent(legacy ? """{"supported":true}""" : """{"supported":true,"backends":["usbip"]}""") }
                : new(HttpStatusCode.NotFound);
        }));
        using var control = new GameStreamSessionControl(new HostEndpoint("127.0.0.1", 47989), "fixture", null, client);
        using var companion = new HostCompanionClient();
        Check(await companion.SupportsMicrophoneAsync(control, lease, default), "Host microphone available");
        Check(!await companion.SupportsMicrophoneAsync(control, lease, default, "usbip"), "legacy Host cannot confirm USB/IP");
        legacy = false;
        Check(await companion.SupportsMicrophoneAsync(control, lease, default, "usbip"), "authenticated USB/IP capability");
        Check(!await companion.SupportsMicrophoneAsync(control, lease, default, "wasapi"), "absent backend is not requested");
        await companion.ReadLiveSessionModesAsync(control, lease, default);
        Check(received.SetEquals(["/v1/displays/input-status", "/v1/displays/session"]), "both requests were checked");
    }

    private sealed class Handler(Func<HttpRequestMessage, Task<HttpResponseMessage>> send) : HttpMessageHandler {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken token) { token.ThrowIfCancellationRequested(); return send(request); }
    }
}
