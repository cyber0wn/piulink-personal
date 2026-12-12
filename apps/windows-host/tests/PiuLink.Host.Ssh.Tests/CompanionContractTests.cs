using System.Net.Security;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Net;
using System.Net.Http;
using System.Net.Sockets;
using System.Reflection;
using System.Text;
using System.Text.Json.Nodes;
using PiuLink.Host.Core.Sunshine;
using PiuLink.Host.Services;

internal static class CompanionContractTests
{
    private static readonly X509Certificate2 ServerCertificate = Certificate("Host");
    private static readonly X509Certificate2 ClientCertificate = Certificate("Paired Pad");
    internal static X509Certificate2 Certificate(string name) {
        using var key = RSA.Create(2048);
        using var pem = new CertificateRequest("CN=" + name, key, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1)
            .CreateSelfSigned(DateTimeOffset.UtcNow.AddMinutes(-1), DateTimeOffset.UtcNow.AddDays(1));
        return new X509Certificate2(pem.Export(X509ContentType.Pkcs12), (string?)null, X509KeyStorageFlags.Exportable | X509KeyStorageFlags.UserKeySet);
    }
    public static async Task Run(string fixturePath, bool export)
    {
        const string virtualId = "33333333-3333-3333-3333-333333333333";
        var displays = new[] {
            new SunshineDisplay("11111111-1111-1111-1111-111111111111", "TESTDISPLAY1", "显示器", true, false, 1920, 1080, 60) { Bounds = new(-1920, 120, 1920, 1080) },
            new SunshineDisplay("22222222-2222-2222-2222-222222222222", "TESTDISPLAY2", "显示器", false, false, 2560, 1440, 60) { Bounds = new(0, 0, 2560, 1440) },
            new SunshineDisplay(virtualId, "TESTDISPLAY3", "PiuLink Virtual", false, true, null, null, null)
        };
        int selected = 0;
        bool Obsolete(SunshineDisplay[] inventory, string[] initial, params string[] modified) =>
            DisplayRecoveryJournal.IsObsoleteSuperScreenState(System.Text.Json.JsonSerializer.SerializeToElement(new {
                initial = new { topology = new[] { initial } }, modified = new { topology = new[] { modified } }
            }), virtualId, inventory);
        string missing = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
        if (!Obsolete(displays, [missing], virtualId) || Obsolete(displays, [missing, displays[0].DeviceId], virtualId) ||
            Obsolete(displays, [missing], displays[0].DeviceId, virtualId) || Obsolete(displays, [], virtualId) ||
            Obsolete(displays, ["invalid"], virtualId) || Obsolete([displays[2]], [missing], virtualId))
            throw new Exception("Only an obsolete recovery job for the selected Super Screen may be archived.");
        await RunTransferPairAsync();
        int? selectedScale = null;
        using var server = new DisplayCompanionServer(_ => Task.FromResult<SunshineDisplayState?>(new(displays, virtualId, true, true)),
            (id, exclusive, width, height, gather, scale, _) => {
                selected++; selectedScale = scale; return Task.FromResult(true);
            });
        var denied = await Request(server, "POST", "/v1/displays/select", "{\"exclusive\":false}", secure: false);
        if (denied.Code != 403 || selected != 0) throw new Exception("Unauthenticated request changed the desktop");
        server.ReadModes = _ => [new(1920, 1080, 60), new(1920, 1080, 120), new(2560, 1440, 60), new(2560, 1440, 120)];
        var inventory = await Request(server, "GET", "/v1/displays", null);
        inventory.Body.Remove("observedAt"); inventory.Body.Remove("topologyEpoch");
        if (inventory.Code != 200) throw new Exception("Inventory contract failed");
        string[] requests = [
            "{\"deviceId\":\"" + virtualId + "\",\"exclusive\":true,\"width\":1920,\"height\":1080,\"fps\":60}",
            "{\"deviceId\":\"11111111-1111-1111-1111-111111111111\",\"exclusive\":false}",
            "{\"deviceId\":null,\"exclusive\":false}"
        ];
        JsonObject? ready = null;
        foreach (var request in requests) {
            var response = await Request(server, "POST", "/v1/displays/select", request);
            if (response.Code != 200 || response.Body["status"]?.GetValue<string>() != "ready") throw new Exception("Valid Android selection rejected");
            ready = response.Body; ready.Remove("requestId"); ready.Remove("expiresAt");
        }
        if (selected != 3) throw new Exception("Selection callback was not invoked");
        var scaleResponse = await Request(server, "POST", "/v1/displays/select",
            "{\"deviceId\":\"" + virtualId + "\",\"exclusive\":true,\"width\":1920,\"height\":1080,\"scalePercent\":150}");
        if (scaleResponse.Code != 200 || selectedScale != 150) throw new Exception("Windows scale was not forwarded");
        string[] invalid = ["[]", "{}", "{\"exclusive\":\"false\"}", "{\"exclusive\":false,\"deviceId\":123}",
            "{\"exclusive\":false,\"width\":0,\"height\":0}", "{\"exclusive\":false,\"width\":\"1920\",\"height\":\"1080\"}",
            "{\"exclusive\":true,\"deviceId\":null}", "{\"exclusive\":false,\"width\":1920}",
            "{\"exclusive\":false,\"width\":1920,\"height\":1080,\"fps\":60}",
            "{\"deviceId\":\"11111111-1111-1111-1111-111111111111\",\"exclusive\":false,\"scalePercent\":110}",
            "{\"exclusive\":false,\"scalePercent\":150}"];
        foreach (var request in invalid) {
            if ((await Request(server, "POST", "/v1/displays/select", request)).Code != 400)
                throw new Exception("Malformed selection was accepted: " + request);
        }
        if (selected != 4) throw new Exception("Invalid input changed display state");
        if (inventory.Body.ContainsKey("managedVirtualDisplay"))
            throw new Exception("A legacy engine advertised managed virtual display control.");
        var logicalId = DisplayCompanionServer.ManagedVirtualDisplayId;
        server.ManagedVirtualDisplay = (_, _) => Task.FromResult<DisplayCompanionServer.ManagedVirtualInventory?>(
            new(false, null, false));
        var off = await Request(server, "GET", "/v1/displays", null);
        if (off.Code != 200 || off.Body["managedVirtualDisplay"]?["deviceId"]?.GetValue<string>() != logicalId ||
            off.Body["managedVirtualDisplay"]?["enabled"]?.GetValue<bool>() != false ||
            off.Body["displays"]?[0]?["deviceId"]?.GetValue<string>() != logicalId ||
            off.Body["displays"]?[0]?["isVirtual"]?.GetValue<bool>() != true ||
            off.Body["displays"]?[0]?["width"] != null)
            throw new Exception("The idle logical Super Screen must be selectable without an active CCD path.");
        var logicalOnly = System.Text.Json.JsonSerializer.Serialize(new { deviceId = logicalId.ToUpperInvariant(), exclusive = true });
        var logicalExtended = System.Text.Json.JsonSerializer.Serialize(new { deviceId = logicalId, exclusive = false });
        if ((await Request(server, "POST", "/v1/displays/select", logicalOnly)).Code != 200 ||
            (await Request(server, "POST", "/v1/displays/select", logicalExtended)).Code != 400)
            throw new Exception("The logical ID must select only Super Screen; extensions are owned live actions.");
        server.ManagedVirtualDisplay = (_, _) => Task.FromResult<DisplayCompanionServer.ManagedVirtualInventory?>(
            new(true, displays[2], true));
        var on = await Request(server, "GET", "/v1/displays", null);
        if (on.Body["displays"]?.AsArray().Count != displays.Length ||
            on.Body["displays"]?[0]?["deviceId"]?.GetValue<string>() != logicalId ||
            on.Body["displays"]?[0]?["isSelected"]?.GetValue<bool>() != true)
            throw new Exception("The active managed output must be represented by its logical ID exactly once.");
        server.ManagedVirtualDisplay = null;
        Console.WriteLine("PASS logical Super Screen inventory, stable selection and legacy compatibility");
        var gatherRequest = "{\"deviceId\":\"11111111-1111-1111-1111-111111111111\",\"exclusive\":false,\"gatherWindows\":true}";
        bool gathered = false;
        using var physicalOnly = new DisplayCompanionServer(_ => Task.FromResult<SunshineDisplayState?>(new(displays[..2], null, false, false)),
            (_, _, _, _, gather, _) => { gathered = gather; return Task.FromResult(true); });
        if ((await Request(physicalOnly, "POST", "/v1/displays/select", gatherRequest)).Code != 200 || !gathered)
            throw new Exception("Physical-only window gathering failed");
        foreach (var request in new[] { "{\"exclusive\":false,\"gatherWindows\":true}",
            "{\"exclusive\":false,\"gatherWindows\":\"true\"}" })
            if ((await Request(physicalOnly, "POST", "/v1/displays/select", request)).Code != 400)
                throw new Exception("Invalid gathering request accepted");
        using var busy = new DisplayCompanionServer(_ => Task.FromResult<SunshineDisplayState?>(null), (_, _, _, _, _) => Task.FromResult(false));
        if ((await Request(busy, "POST", "/v1/displays/select", requests[0])).Code != 409) throw new Exception("Busy contract changed");
        using var broken = new DisplayCompanionServer(_ => Task.FromResult<SunshineDisplayState?>(null), (_, _, _, _, _) => throw new IOException("test"));
        if ((await Request(broken, "POST", "/v1/displays/select", requests[0])).Code != 503) throw new Exception("Failure contract changed");
        var session = Guid.NewGuid().ToString();
        var key = new string('A', 64);
        string captureKey = new string('B', 64);
        int count = 1, mutations = 0;
        bool enabled = false;
        string Body(string action, string? output = null, int? expected = null, string? id = null) =>
            System.Text.Json.JsonSerializer.Serialize(new { sessionId = id ?? session, action, key = output, expectedCount = expected });
        physicalOnly.SessionDisplays = (owner, cmd, cancellationToken) => {
            if (owner != Convert.ToHexString(SHA256.HashData(ClientCertificate.RawData)) || cmd.SessionId != session)
                throw new UnauthorizedAccessException();
            if (cmd.Action == "capture") {
                if (!Guid.TryParse(cmd.Key, out _)) throw new InvalidOperationException("outputs_changed");
            } else if (cmd.Action == "create") {
                if (cmd.ExpectedCount != count) throw new InvalidOperationException("outputs_changed");
                count++; mutations++;
            } else if (cmd.Action != "list") {
                if (cmd.Key != key) throw new InvalidOperationException("output_protected");
                enabled = cmd.Action == "enable"; mutations++;
            }
            return Task.FromResult(new DisplayCompanionServer.SessionDisplayState([
                new(captureKey, "Capture", true, false, true), new(key, "Secondary", enabled, true, false)], count, "available"));
        };
        var capableInventory = await Request(physicalOnly, "GET", "/v1/displays", null);
        if (capableInventory.Body["supportsSessionDisplays"]?.GetValue<bool>() != true)
            throw new Exception("Session controls were not advertised to mobile clients.");
        const string sessionPath = "/v1/displays/session";
        var targetDevice = Guid.NewGuid().ToString();
        if ((await Request(physicalOnly, "POST", sessionPath, Body("capture", targetDevice), false)).Code != 403 ||
            (await Request(physicalOnly, "POST", sessionPath, Body("capture", targetDevice, id: Guid.NewGuid().ToString()))).Code != 403 ||
            (await Request(physicalOnly, "POST", sessionPath, Body("capture", "bad-target"))).Code != 400 ||
            (await Request(physicalOnly, "POST", sessionPath, Body("capture", targetDevice))).Code != 200)
            throw new Exception("Live capture must validate the paired session and target identifier.");
        if ((await Request(physicalOnly, "POST", sessionPath, Body("enable", key), false)).Code != 403 ||
            (await Request(physicalOnly, "POST", sessionPath, Body("list", id: Guid.NewGuid().ToString()))).Code != 403 ||
            (await Request(physicalOnly, "POST", sessionPath, Body("create", expected: -1))).Code != 400 ||
            (await Request(physicalOnly, "POST", sessionPath, Body("disable", captureKey))).Code != 409 ||
            (await Request(physicalOnly, "POST", sessionPath, Body("enable", "x"))).Code != 400 || mutations != 0)
            throw new Exception("Display controls accepted an invalid request.");
        var enabledResult = await Request(physicalOnly, "POST", sessionPath, Body("enable", key));
        if (enabledResult.Code != 200 || enabledResult.Body["outputs"]?[1]?["active"]?.GetValue<bool>() != true ||
            (await Request(physicalOnly, "POST", sessionPath, Body("disable", key))).Code != 200 || enabled ||
            (await Request(physicalOnly, "POST", sessionPath, Body("create", expected: 1))).Code != 200 ||
            (await Request(physicalOnly, "POST", sessionPath, Body("create", expected: 1))).Code != 409 ||
            (await Request(busy, "POST", sessionPath, Body("list"))).Code != 404 || mutations != 3)
            throw new Exception("Display state or create replay contract changed.");
        Console.WriteLine("PASS live outputs: paired session, enable, disable, protected capture and compare-and-set creation");
        physicalOnly.SessionDisplays = (owner, cmd, token) => {
            if (owner != Convert.ToHexString(SHA256.HashData(ClientCertificate.RawData)) || cmd.SessionId != session)
                throw new UnauthorizedAccessException();
            var active = cmd.Action == "extend-virtual";
            return Task.FromResult(new DisplayCompanionServer.SessionDisplayState([], null, "managed",
                VirtualExtension: new(true, active, false, active ? virtualId : null)));
        };
        var extension = await Request(physicalOnly, "POST", sessionPath, Body("extend-virtual"));
        var closedExtension = await Request(physicalOnly, "POST", sessionPath, Body("close-virtual-extension"));
        if (extension.Code != 200 || extension.Body["virtualExtension"]?["active"]?.GetValue<bool>() != true ||
            extension.Body["virtualExtension"]?["deviceId"]?.GetValue<string>() != virtualId ||
            closedExtension.Code != 200 || closedExtension.Body["virtualExtension"]?["active"]?.GetValue<bool>() != false ||
            (await Request(physicalOnly, "POST", sessionPath, Body("extend-virtual", key))).Code != 400 ||
            (await Request(physicalOnly, "POST", sessionPath, Body("extend-virtual", expected: 1))).Code != 400 ||
            (await Request(physicalOnly, "POST", sessionPath, Body("extend-virtual", id: Guid.NewGuid().ToString()))).Code != 403)
            throw new Exception("The managed extension command must be keyless, session-owned, and report the real capture target.");
        Console.WriteLine("PASS managed virtual extension commands and capture identity");
        var activeMode = new DisplayTopologyService.DisplayMode(1920, 1080, 60);
        var largerMode = new DisplayTopologyService.DisplayMode(2560, 1440, 60);
        var available = new[] { activeMode, largerMode };
        physicalOnly.SessionDisplays = (owner, cmd, _) => {
            if (owner != Convert.ToHexString(SHA256.HashData(ClientCertificate.RawData)) || cmd.SessionId != session)
                throw new UnauthorizedAccessException();
            if (cmd.Action is "resize" or "resize-stream") {
                if (cmd.Key != captureKey) throw new InvalidOperationException("outputs_changed");
                activeMode = available.SingleOrDefault(m => m.Width == cmd.Width && m.Height == cmd.Height)
                    ?? throw new InvalidOperationException("display_mode_unavailable");
            }
            return Task.FromResult(new DisplayCompanionServer.SessionDisplayState(
                [new(captureKey, "Virtual desktop", true, true, true)], null, "physical_capture_required",
                new(captureKey, activeMode, available), new(activeMode.Width, activeMode.Height)));
        };
        string Resize(int? w, int? h, string? output = null, string? id = null) =>
            System.Text.Json.JsonSerializer.Serialize(new { sessionId = id ?? session, action = "resize", key = output ?? captureKey, width = w, height = h });
        if ((await Request(physicalOnly, "POST", sessionPath, Resize(2560, 1440), false)).Code != 403 ||
            (await Request(physicalOnly, "POST", sessionPath, Resize(2560, 1440, id: Guid.NewGuid().ToString()))).Code != 403 ||
            (await Request(physicalOnly, "POST", sessionPath, Resize(2560, null))).Code != 400 ||
            (await Request(physicalOnly, "POST", sessionPath, Resize(-1, 1440))).Code != 400 ||
            (await Request(physicalOnly, "POST", sessionPath, Resize(2560, 1440, key))).Code != 409 ||
            (await Request(physicalOnly, "POST", sessionPath, Resize(1234, 789))).Body["error"]?.GetValue<string>() != "display_mode_unavailable")
            throw new Exception("Invalid live resize request was accepted.");
        foreach (var mode in new[] { largerMode, largerMode, available[0] }) {
            var result = await Request(physicalOnly, "POST", sessionPath, Resize(mode.Width, mode.Height));
            var current = result.Body["virtualDesktop"]?["current"];
            if (result.Code != 200 || current?["width"]?.GetValue<int>() != mode.Width || current["height"]?.GetValue<int>() != mode.Height)
                throw new Exception("Live resize did not return the applied dimensions.");
        }
        Console.WriteLine("PASS virtual desktop resize: paired session, stable target, supported mode, resize, replay and restore");
        var synchronizedResize = Resize(2560, 1440).Replace("\"resize\"", "\"resize-stream\"");
        var synchronizedResult = await Request(physicalOnly, "POST", sessionPath, synchronizedResize);
        if ((await Request(physicalOnly, "POST", sessionPath, synchronizedResize, false)).Code != 403 ||
            synchronizedResult.Code != 200 || synchronizedResult.Body["encodedVideo"]?["width"]?.GetValue<int>() != 2560 ||
            synchronizedResult.Body["virtualDesktop"]?["current"]?["height"]?.GetValue<int>() != 1440)
            throw new Exception("Synchronized resize must authenticate and report the encoder and desktop readbacks.");
        var physicalResize = synchronizedResize.Replace("resize-stream", "resize-display-stream");
        physicalOnly.SessionDisplays = (owner, cmd, _) => {
            if (owner != Convert.ToHexString(SHA256.HashData(ClientCertificate.RawData)) || cmd.SessionId != session)
                throw new UnauthorizedAccessException();
            if (cmd.Key != captureKey) throw new InvalidOperationException("outputs_changed");
            var mode = available.Single(m => m.Width == cmd.Width && m.Height == cmd.Height);
            return Task.FromResult(new DisplayCompanionServer.SessionDisplayState(
                [new(captureKey, "Monitor", true, false, true)], null, "", null,
                new(mode.Width, mode.Height), new(captureKey, mode, available)));
        };
        var physicalResult = await Request(physicalOnly, "POST", sessionPath, physicalResize);
        if (physicalResult.Code != 200 || physicalResult.Body["captureDesktop"]?["current"]?["width"]?.GetValue<int>() != 2560 ||
            physicalResult.Body["encodedVideo"]?["height"]?.GetValue<int>() != 1440 || physicalResult.Body["virtualDesktop"] != null ||
            (await Request(physicalOnly, "POST", sessionPath, physicalResize, false)).Code != 403 ||
            (await Request(physicalOnly, "POST", sessionPath, physicalResize.Replace(captureKey, new string('f', 64)))).Code != 409)
            throw new Exception("Physical resize requires the paired session and matching captured output.");
        Console.WriteLine("PASS synchronized physical desktop and video resize contract");
        string StreamMode(int w, int fps, string? id = null, string? key = null) =>
            System.Text.Json.JsonSerializer.Serialize(new { sessionId = id ?? session, action = "stream-mode",
                key = key ?? captureKey, width = w, height = 1080, fps });
        physicalOnly.SessionDisplays = (owner, cmd, _) => {
            if (owner != Convert.ToHexString(SHA256.HashData(ClientCertificate.RawData)) || cmd.SessionId != session)
                throw new UnauthorizedAccessException();
            if (cmd.Key != captureKey) throw new InvalidOperationException("outputs_changed");
            return Task.FromResult(new DisplayCompanionServer.SessionDisplayState(
                [new(captureKey, "Monitor", true, false, true)], null, "", null,
                new(cmd.Width!.Value, cmd.Height!.Value, cmd.Fps!.Value)));
        };
        var live = await Request(physicalOnly, "POST", sessionPath, StreamMode(1920, 30));
        if (live.Code != 200 || live.Body["encodedVideo"]?["fps"]?.GetValue<int>() != 30 ||
            (await Request(physicalOnly, "POST", sessionPath, StreamMode(1920, 30), false)).Code != 403 ||
            (await Request(physicalOnly, "POST", sessionPath, StreamMode(1920, 30, Guid.NewGuid().ToString()))).Code != 403 ||
            (await Request(physicalOnly, "POST", sessionPath, StreamMode(1920, 30, key: new string('f',64)))).Code != 409 ||
            (await Request(physicalOnly, "POST", sessionPath, StreamMode(1921, 30))).Code != 400 ||
            (await Request(physicalOnly, "POST", sessionPath, StreamMode(1920, 0))).Code != 400 ||
            (await Request(physicalOnly, "POST", sessionPath, StreamMode(1920, 241))).Code != 400)
            throw new Exception("Live stream-mode ownership, bounds or acknowledgement changed.");
        Console.WriteLine("PASS live stream mode checks paired owner, session, capture key, dimensions and frame rate");
        const string inputPath = "/v1/displays/input-status";
        int probes = 0;
        physicalOnly.OwnsActiveSession = (peer, id, _) => Task.FromResult(
            peer == Convert.ToHexString(SHA256.HashData(ClientCertificate.RawData)) && id == session);
        physicalOnly.TextInputAtPointer = () => { probes++; return true; };
        physicalOnly.MicrophoneSupported = () => true;
        physicalOnly.MicrophoneInUse = (_, _) => { probes++; return false; };
        foreach (var action in new[] { "viewportCaret", "viewportPointer" }) {
            if ((await Request(physicalOnly, "POST", inputPath, Body(action), false)).Code != 403 ||
                (await Request(physicalOnly, "POST", inputPath, Body(action, id: Guid.NewGuid().ToString()))).Code != 403)
                throw new Exception($"Viewport geometry requires an authenticated active session for {action}.");
            var geometry = await Request(physicalOnly, "POST", inputPath, Body(action));
            if (geometry.Code != 200 || !geometry.Body.ContainsKey("pointer") || !geometry.Body.ContainsKey("caret"))
                throw new Exception($"Viewport geometry response changed for {action}.");
        }
        if ((await Request(physicalOnly, "POST", inputPath, Body("textFocus"), false)).Code != 403 ||
            (await Request(physicalOnly, "POST", inputPath, Body("virtualMicrophoneUse", id: Guid.NewGuid().ToString()))).Code != 403 ||
            (await Request(physicalOnly, "POST", inputPath, Body("unknown"))).Code != 400 || probes != 0 ||
            (await Request(physicalOnly, "POST", inputPath, Body("textFocus"))).Body["active"]?.GetValue<bool>() != true ||
            (await Request(physicalOnly, "POST", inputPath, Body("virtualMicrophoneUse"))).Body["active"]?.GetValue<bool>() != false || probes != 2)
            throw new Exception("Input status must be read only by the current paired stream.");
        physicalOnly.MicrophoneSupported = () => false;
        var noEndpoint = await Request(physicalOnly, "POST", inputPath, Body("virtualMicrophoneUse"));
        if (noEndpoint.Code != 200 || noEndpoint.Body["supported"]?.GetValue<bool>() != false ||
            noEndpoint.Body["active"]?.GetValue<bool>() != false || probes != 2)
            throw new Exception("Missing microphone endpoint must suppress the demand probe.");
        Console.WriteLine("PASS paired stream input hints");
        const string clipboardPath = "/v1/displays/clipboard";
        uint revision = 42;
        string? storedText = "initial private text";
        int clipboardCalls = 0;
        physicalOnly.SessionClipboard = (_, _, known, proposed, _) =>
        {
            clipboardCalls++;
            if (known == revision && proposed is not null)
            {
                storedText = proposed;
                return Task.FromResult<PiuLink.Desktop.DesktopClipboard.Snapshot?>(new(++revision, null, true));
            }
            return Task.FromResult<PiuLink.Desktop.DesktopClipboard.Snapshot?>(new(revision,
                known is not null && known != revision ? storedText : null, false));
        };
        string ClipboardBody(uint? sequence = null, string? text = null, string? id = null) =>
            System.Text.Json.JsonSerializer.Serialize(new { sessionId = id ?? session, sequence, text });
        if ((await Request(physicalOnly, "POST", clipboardPath, ClipboardBody(), false)).Code != 403 ||
            (await Request(physicalOnly, "POST", clipboardPath, ClipboardBody(id: Guid.NewGuid().ToString()))).Code != 403 ||
            (await Request(physicalOnly, "POST", clipboardPath, ClipboardBody(text: "unconditional"))).Code != 400 ||
            (await Request(physicalOnly, "POST", clipboardPath, ClipboardBody(42, "embedded\0nul"))).Code != 400 || clipboardCalls != 0)
            throw new Exception("Clipboard must require paired TLS, a live session and a conditional write.");
        var baseline = await Request(physicalOnly, "POST", clipboardPath, ClipboardBody());
        if (baseline.Code != 200 || baseline.Body["sequence"]?.GetValue<uint>() != 42 || baseline.Body["text"] != null)
            throw new Exception("Clipboard baseline must omit existing text.");
        const string copy = "本机到远端 👋\r\n第二行";
        var applied = await Request(physicalOnly, "POST", clipboardPath, ClipboardBody(42, copy));
        var conflict = await Request(physicalOnly, "POST", clipboardPath, ClipboardBody(42, "stale"));
        if (applied.Code != 200 || applied.Body["applied"]?.GetValue<bool>() != true || storedText != copy ||
            conflict.Code != 200 || conflict.Body["applied"]?.GetValue<bool>() != false || conflict.Body["text"]?.GetValue<string>() != copy)
            throw new Exception("Clipboard should exchange Unicode text without overwriting a newer copy.");
        physicalOnly.OwnsActiveSession = (_, _, _) => Task.FromResult(false);
        if ((await Request(physicalOnly, "POST", clipboardPath, ClipboardBody(43))).Code != 403)
            throw new Exception("Closed streams must lose clipboard access.");
        Console.WriteLine("PASS paired session clipboard baseline, Unicode exchange, stale write and teardown");
        var contract = new JsonObject {
            ["inventory"] = inventory.Body,
            ["selectionRequests"] = new JsonArray(requests.Select(x => JsonNode.Parse(x)).ToArray()),
            ["ready"] = ready
        };
        if (export) {
            Directory.CreateDirectory(Path.GetDirectoryName(fixturePath)!);
            await File.WriteAllTextAsync(fixturePath, contract.ToJsonString(new() { WriteIndented = true }));
        } else if (!JsonNode.DeepEquals(contract, JsonNode.Parse(await File.ReadAllTextAsync(fixturePath))))
            throw new Exception("Host changed the Android companion contract; review/update both ends");
        foreach (bool tls in new[] { false, true }) {
            var removed = await Request(server, "POST", "/v1/moonlight/pair", null, tls);
            if (removed.Code != 404) throw new Exception("Obsolete remote PIN approval route must remain unavailable.");
        }
        server.UpdateLease = (_, _, _, _) => throw new System.Net.Http.HttpRequestException("engine restarting");
        if ((await Request(server, "POST", "/v1/displays/lease", "{")).Code != 400 ||
            (await Request(server, "POST", "/v1/displays/lease", "{\"requestId\":\"abc\"}")).Code != 400 ||
            (await Request(server, "POST", "/v1/displays/lease", $"{{\"requestId\":\"{Guid.NewGuid()}\",\"action\":\"abort\"}}")).Code != 503)
            throw new Exception("Display lease endpoint must return structured HTTP error codes instead of dropping connections.");
        Console.WriteLine("PASS companion wire contract: actual HTTP inventory/selection, malformed input, 409, 503 and lease errors");
    }
    internal static async Task RunTransferPairAsync()
    {
        FileTransferPairRequest? pairing = null;
        bool hostSupportsDirectories = false;
        using var transfer = new DisplayCompanionServer(_ => Task.FromResult<SunshineDisplayState?>(null),
            (_, _, _, _, _) => Task.FromResult(true), pairFileTransfer: (request, _) => {
                pairing = request;
                return Task.FromResult<FileTransferPairResponse?>(new("paired", "test-token", 48012, DirectoryV1: hostSupportsDirectories));
            });
        const string endpoint = "/v1/transfer/pair";
        const string legacy = """{"deviceId":"android-test-device","deviceName":"我的手机 📱"}""";
        if ((await Request(transfer, "POST", endpoint, legacy)).Code != 409 || pairing is not null)
            throw new Exception("Unversioned transfer pairing should request an update.");
        const string android = """{"deviceId":"android-test-device","deviceName":"我的手机 📱","transport":"tls-v2"}""";
        var pairResult = await Request(transfer, "POST", endpoint, android);
        if (pairResult.Code != 200 || pairing is not { DeviceName: "我的手机 📱", DirectoryV1: false } ||
            pairing.CertificateFingerprint != Convert.ToHexString(SHA256.HashData(ClientCertificate.RawData)) ||
            pairResult.Body["transport"]?.GetValue<string>() != "tls-v2" || pairResult.Body.ContainsKey("directoryV1"))
            throw new Exception("Authenticated certificate did not reach legacy file transfer pairing.");

        hostSupportsDirectories = true;
        const string receive = """{"deviceId":"windows-test-device","deviceName":"Desktop","transport":"tls-v2","directoryV1":true""";
        var sendOnly = await Request(transfer, "POST", endpoint, receive + "}");
        if (sendOnly.Code != 200 || pairing is not { ReceiverPort: null, DirectoryV1: false } ||
            sendOnly.Body["directoryV1"]?.GetValue<bool>() != true)
            throw new Exception("A sender should see the Host capability without claiming it accepts directories.");
        var directoryResult = await Request(transfer, "POST", endpoint, receive + ",\"receiverPort\":48013}");
        if (directoryResult.Code != 200 || pairing is not { ReceiverPort: 48013, DirectoryV1: true } ||
            directoryResult.Body["directoryV1"]?.GetValue<bool>() != true)
            throw new Exception("The authenticated desktop receiver did not negotiate directory transfer.");
        Console.WriteLine("PASS directory transport is an optional paired receiver capability; legacy companion contract is unchanged");
    }

    private static async Task<(int Code, JsonObject Body)> Request(DisplayCompanionServer server, string method, string path, string? body, bool secure = true)
    {
        var listener = new TcpListener(IPAddress.Loopback, 0); listener.Start();
        try {
            using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(8));
            using var client = new HttpClient(new SocketsHttpHandler {
                UseProxy = false,
                SslOptions = new SslClientAuthenticationOptions {
                    ClientCertificates = new X509CertificateCollection { ClientCertificate },
                    CertificateRevocationCheckMode = X509RevocationMode.NoCheck,
                    RemoteCertificateValidationCallback = (_, peer, _, _) => peer != null &&
                        peer.GetRawCertData().AsSpan().SequenceEqual(ServerCertificate.RawData)
                }
            });
            var scheme = secure ? "https" : "http";
            using var request = new HttpRequestMessage(new HttpMethod(method), $"{scheme}://{listener.LocalEndpoint}{path}");
            if (body != null) request.Content = new StringContent(body, Encoding.UTF8, "application/json");
            var responseTask = client.SendAsync(request, timeout.Token);
            var accepted = await listener.AcceptTcpClientAsync(timeout.Token);
            server.LoadTlsCertificate = () => new X509Certificate2(ServerCertificate.Export(X509ContentType.Pkcs12));
            server.AuthenticatePeer = peer => peer != null && peer.GetRawCertData().AsSpan().SequenceEqual(ClientCertificate.RawData);
            var handling = (Task)typeof(DisplayCompanionServer).GetMethod("HandleAsync", BindingFlags.Instance | BindingFlags.NonPublic)!
                .Invoke(server, [accepted, timeout.Token])!;
            await Task.WhenAll(handling, responseTask);
            using var response = await responseTask;
            return ((int)response.StatusCode, JsonNode.Parse(await response.Content.ReadAsStringAsync(timeout.Token))!.AsObject());
        } finally { listener.Stop(); }
    }
}
