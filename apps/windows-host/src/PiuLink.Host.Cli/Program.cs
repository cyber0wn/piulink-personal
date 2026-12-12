using System.ComponentModel;
using System.Diagnostics;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using PiuLink.Diagnostics;
using PiuLink.Host.Core.Diagnostics;
using PiuLink.Host.Core.Sunshine;
using PiuLink.Host.Services;

const string help = """
    PiuLink Host CLI for Windows

    piulink-host doctor [--json]               Check the engine, network, firewall and GPU
    piulink-host check [--json] [--upload] [--dry-run] [--yes]
                                               Run full connection self-check (ports, listeners, services, device)
    piulink-host upload-logs [--json] [--dry-run] [--yes] [--description TEXT]
                                               Preview and upload anonymized Host app diagnostics with consent
    piulink-host probe <host[:port]>           Test TCP reachability and /serverinfo against a target host
    piulink-host port                          Show active PiuLink base port and derived streaming ports
    piulink-host set-port <1024-65514|default> Configure a custom base port in sunshine.conf
    piulink-host status [--json]               Show pairing and streaming status
    piulink-host end-stream                    Close the current Host application
    piulink-host repair-desktop                Run the Host's display recovery

    Run with the Windows account that configured PiuLink Host.
    """;

Console.OutputEncoding = new UTF8Encoding(false);
using var cancellation = new CancellationTokenSource();
var token = cancellation.Token;
Console.CancelKeyPress += (_, e) =>
{
    e.Cancel = true;
    cancellation.Cancel();
};

try
{
    for (var i = 0; i < args.Length; i++)
    {
        if (string.Equals(args[i], "--json", StringComparison.OrdinalIgnoreCase)) args[i] = "--json";
        if (string.Equals(args[i], "--upload", StringComparison.OrdinalIgnoreCase)) args[i] = "--upload";
        if (string.Equals(args[i], "--dry-run", StringComparison.OrdinalIgnoreCase)) args[i] = "--dry-run";
        if (string.Equals(args[i], "--yes", StringComparison.OrdinalIgnoreCase) || string.Equals(args[i], "-y", StringComparison.OrdinalIgnoreCase)) args[i] = "--yes";
        if (string.Equals(args[i], "--description", StringComparison.OrdinalIgnoreCase) || string.Equals(args[i], "-d", StringComparison.OrdinalIgnoreCase)) args[i] = "--description";
    }
    switch (args)
    {
        case ["-h" or "--help" or "help"]:
            Console.WriteLine(help);
            return 0;
        case ["port"]:
            PrintPortTable();
            return 0;
        case ["set-port", var portArg]:
            return await SetCustomPortAsync(portArg);
        case ["check", .. var checkFlags] when checkFlags.All(f => f is "--json" or "--upload" or "--dry-run" or "--yes"):
            return await RunSelfCheckAsync(checkFlags.Contains("--json"), checkFlags.Contains("--upload"), checkFlags.Contains("--dry-run"), checkFlags.Contains("--yes"), token);
        case ["upload-logs", .. var uploadFlags]:
            return await RunUploadLogsAsync(uploadFlags, token);
        case ["probe", var target] when !string.IsNullOrWhiteSpace(target) && !target.StartsWith('-'):
            return await ProbeRemoteHostAsync(target.Trim(), token);
        case [] or ["doctor"] or ["doctor", "--json"] or ["--json"]:
        {
            var snapshot = await HostDiagnosticsService.CreateDefault().CheckAsync(token);
            if (args.Contains("--json")) PrintJson(snapshot);
            else Console.Write(HostDiagnosticsService.FormatReport(snapshot));
            return snapshot.IsReady ? 0 : 2;
        }
        case ["--stream-state"]:
        case ["status"] or ["status", "--json"]:
        {
            var credential = ReadCredential();
            using var api = SunshineApiClient.CreateForLoopback();
            var overview = await api.GetOverviewAsync(credential.Username, credential.Secret, token);
            if (args[0] == "--stream-state")
                Console.WriteLine(JsonSerializer.Serialize(new { overview.HasActiveStreams, overview.HasRetainedApplication }));
            else if (args.Contains("--json"))
                PrintJson(overview);
            else
            {
                Console.WriteLine($"Published applications: {overview.ApplicationCount}");
                Console.WriteLine($"Paired clients: {overview.PairedClientCount}");
                Console.WriteLine($"Active streams: {(overview.ActiveStreamCount < 0 ? "unknown" : overview.ActiveStreamCount)}");
                Console.WriteLine($"Current application ID: {overview.CurrentApplicationId}");
                Console.WriteLine($"Retained application: {overview.HasRetainedApplication}");
            }
            return 0;
        }
        case ["end-stream"] or ["--end-stream"]:
        {
            var credential = ReadCredential();
            using var api = SunshineApiClient.CreateForLoopback();
            await api.CloseCurrentApplicationAsync(credential.Username, credential.Secret, token);
            Console.WriteLine("Sunshine streaming application closed.");
            return 0;
        }
        case ["repair-desktop"] or ["--restore-physical-desktop"]:
            return await RepairDesktopAsync();
        case ["--enable-auto-pair"]:
            Console.Error.WriteLine("To pair a client, share an invitation link or QR code from PiuLink Host and approve the connection on this PC.");
            return 2;
        default:
            Console.Error.WriteLine("Invalid command or arguments. Run piulink-host --help.");
            return 64;
    }
}
catch (OperationCanceledException) when (token.IsCancellationRequested)
{
    return 130;
}
catch (OperationCanceledException)
{
    Console.Error.WriteLine("PiuLink Host operation timed out.");
    return 1;
}
catch (Exception error) when (error is IOException or InvalidDataException or HttpRequestException or Win32Exception
    or InvalidOperationException or JsonException or KeyNotFoundException or FormatException or UnauthorizedAccessException)
{
    Console.Error.WriteLine(error.Message);
    return 1;
}

static SunshineDeviceCredential ReadCredential() =>
    new SunshineManagedIdentity().TryRead()
    ?? throw new InvalidOperationException("Set up secure Sunshine control in PiuLink Host using this Windows account first.");

static void PrintJson<T>(T value)
{
    var options = new JsonSerializerOptions { WriteIndented = true };
    options.Converters.Add(new JsonStringEnumConverter());
    Console.WriteLine(JsonSerializer.Serialize(value, options));
}

static async Task<int> RepairDesktopAsync()
{
    var executable = Path.Combine(AppContext.BaseDirectory, "PiuLink.Host.exe");
    if (!File.Exists(executable))
    {
        executable = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
            "ATIPiu Labs", "PiuLink Host", "PiuLink.Host.exe");
    }
    if (!File.Exists(executable) || !Version.TryParse(FileVersionInfo.GetVersionInfo(executable).FileVersion, out var installed)
        || installed < new Version(0, 2, 102))
        throw new InvalidOperationException("Desktop recovery requires PiuLink Host 0.2.102 or later.");

    // Let the Host finish its recovery transaction if the console is interrupted.
    using var helper = Process.Start(new ProcessStartInfo(executable, "--repair-desktop") { UseShellExecute = false })
        ?? throw new IOException("Could not start PiuLink Host desktop recovery.");
    await helper.WaitForExitAsync();
    if (helper.ExitCode == 0) Console.WriteLine("Desktop recovery complete.");
    else Console.Error.WriteLine("Desktop recovery did not complete. Check the display settings in PiuLink Host.");
    return helper.ExitCode;
}

static void PrintPortTable()
{
    var http = RustHostPortConfig.HttpPort;
    Console.WriteLine($"Base HTTP port: {http} (config: {RustHostPortConfig.ConfigPath})");
    Console.WriteLine($"  TCP {RustHostPortConfig.HttpsPort,-5}  HTTPS pairing & control");
    Console.WriteLine($"  TCP {http,-5}  HTTP discovery (/serverinfo)");
    Console.WriteLine($"  TCP {RustHostPortConfig.AdminPort,-5}  Local admin API (127.0.0.1)");
    Console.WriteLine($"  UDP {RustHostPortConfig.VideoPort,-5}  Video stream");
    Console.WriteLine($"  UDP {RustHostPortConfig.ControlPort,-5}  Input / ENet control");
    Console.WriteLine($"  UDP {RustHostPortConfig.AudioPort,-5}  Audio stream");
    Console.WriteLine($"  TCP/UDP {RustHostPortConfig.RtspPort,-5} RTSP handshake");
    Console.WriteLine($"  TCP {RustHostPortConfig.CompanionPort,-5}  DeviceAccess & Display companion");
    Console.WriteLine($"  TCP {RustHostPortConfig.FileTransferPort,-5}  File transfer");
}

static async Task<int> SetCustomPortAsync(string raw)
{
    int? port = null;
    if (!string.Equals(raw, "default", StringComparison.OrdinalIgnoreCase))
    {
        if (!int.TryParse(raw, out var value) || !RustHostPortConfig.IsValidBasePort(value))
        {
            Console.Error.WriteLine($"Port must be an integer between {RustHostPortConfig.MinPort} and {RustHostPortConfig.MaxPort}, or 'default'.");
            return 64;
        }
        port = value;
    }
    RustHostPortConfig.SetConfiguredHttpPort(port);
    Console.WriteLine($"Saved base port {port ?? RustHostPortConfig.DefaultHttpPort}. Restart the PiuLinkRustStream service to apply.");
    var health = await new FirewallProbe(new ProcessRunner()).ApplyConfiguredPortsAsync();
    Console.WriteLine($"{health.Summary} {health.Detail}");
    if (health.IsReady) return 0;
    Console.Error.WriteLine("Verify the installed Host firewall rules and retry with administrative permissions.");
    return 1;
}

static async Task<string> QueryServiceStateAsync(string name, CancellationToken token)
{
    try
    {
        var result = await new ProcessRunner().RunAsync(Path.Combine(Environment.SystemDirectory, "sc.exe"),
            ["query", name], TimeSpan.FromSeconds(3), token);
        if (result.TimedOut) return "TimedOut";
        if (result.ExitCode == 1060) return "NotInstalled";
        var output = result.StandardOutput;
        if (output.Contains("RUNNING", StringComparison.OrdinalIgnoreCase)) return "Running";
        if (output.Contains("STOPPED", StringComparison.OrdinalIgnoreCase)) return "Stopped";
        if (output.Contains("START_PENDING", StringComparison.OrdinalIgnoreCase)) return "StartPending";
        if (output.Contains("STOP_PENDING", StringComparison.OrdinalIgnoreCase)) return "StopPending";
        return result.ExitCode == 0 ? "Present" : $"Exit({result.ExitCode})";
    }
    catch (Exception ex) when (ex is IOException or Win32Exception or InvalidOperationException)
    { return $"Error({ex.GetType().Name})"; }
}

static async Task<(bool Confirmed, bool RequireInteractiveError)> ConfirmHostUploadAsync(string previewJson, bool assumeYes)
{
    await Console.Error.WriteLineAsync("Privacy notice: Upload contains ONLY app metadata and sanitized events (no usernames, hostnames, IP addresses, keys, or file paths).");
    await Console.Error.WriteLineAsync("--- Sanitized Diagnostic Payload Preview ---");
    await Console.Error.WriteLineAsync(previewJson);
    await Console.Error.WriteLineAsync("--------------------------------------------");
    if (assumeYes) return (true, false);
    if (Console.IsInputRedirected)
    {
        await Console.Error.WriteLineAsync("User confirmation required before uploading diagnostic logs. Show the sanitized preview above to the user first, then run interactively or pass --yes after explicit user approval.");
        return (false, true);
    }
    await Console.Error.WriteAsync("Allow uploading this app-only anonymized diagnostic log (no personal privacy data)? [y/N]: ");
    var reply = Console.ReadLine()?.Trim().ToLowerInvariant();
    return (reply is "y" or "yes", false);
}

static async Task<int> RunUploadLogsAsync(string[] flags, CancellationToken token)
{
    var asJson = false;
    var dryRun = false;
    var assumeYes = false;
    string? desc = null;
    for (var i = 0; i < flags.Length; i++)
    {
        switch (flags[i])
        {
            case "--json": asJson = true; break;
            case "--dry-run": dryRun = true; break;
            case "--yes": assumeYes = true; break;
            case "--description":
                if (i + 1 >= flags.Length)
                {
                    await Console.Error.WriteLineAsync("Option --description requires a value.");
                    return 64;
                }
                desc = flags[++i];
                break;
            default:
                await Console.Error.WriteLineAsync($"Invalid option {flags[i]}. Run piulink-host --help.");
                return 64;
        }
    }
    var logDir = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
        "ATIPiu Labs", "PiuLink Host", "logs");
    DiagnosticUpload.Initialize(logDir, "windows-host");
    var prepared = await DiagnosticUpload.PrepareAsync(desc);
    var preview = DiagnosticUpload.Preview(prepared);
    if (dryRun)
    {
        if (asJson)
        {
            using var doc = JsonDocument.Parse(preview);
            PrintJson(new
            {
                dryRun = true,
                scope = "app-only",
                privacyGuarantee = "Contains only app metadata and sanitized events (no usernames, hostnames, IP addresses, keys, or file paths).",
                payload = doc.RootElement.Clone(),
            });
        }
        else
        {
            Console.WriteLine("Privacy notice: Dry run only; nothing uploaded. Contains ONLY app metadata and sanitized events.");
            Console.WriteLine(preview);
        }
        return 0;
    }
    var (confirmed, needsTty) = await ConfirmHostUploadAsync(preview, assumeYes);
    if (needsTty) return 2;
    if (!confirmed)
    {
        await Console.Error.WriteLineAsync("Diagnostic upload cancelled by user.");
        if (asJson) PrintJson(new { uploaded = false, cancelled = true });
        return 0;
    }
    var receipt = await DiagnosticUpload.SendPreparedAsync(prepared);
    if (asJson) PrintJson(new { uploaded = true, receipt });
    else Console.WriteLine($"Uploaded app-only Host diagnostic report. Receipt ID: {receipt}");
    return 0;
}

static async Task<int> RunSelfCheckAsync(bool asJson, bool upload, bool dryRun, bool assumeYes, CancellationToken token)
{
    var snapshot = await HostDiagnosticsService.CreateDefault().CheckAsync(token);
    var localStream = await LocalStreamingProbe.CheckAsync();
    var httpPort = RustHostPortConfig.HttpPort;
    var listeners = IPGlobalProperties.GetIPGlobalProperties().GetActiveTcpListeners();
    string ListenerScope(int port)
    {
        var matches = listeners.Where(ep => ep.Port == port).ToArray();
        if (matches.Length == 0) return "NotListening";
        return matches.Any(ep => !IPAddress.IsLoopback(ep.Address)) ? "Listening(External)" : "Listening(LoopbackOnly)";
    }

    var ports = new Dictionary<string, string>
    {
        [$"TCP/{RustHostPortConfig.HttpsPort}(HTTPS)"] = ListenerScope(RustHostPortConfig.HttpsPort),
        [$"TCP/{httpPort}(HTTP)"] = ListenerScope(httpPort),
        [$"TCP/{RustHostPortConfig.AdminPort}(Admin)"] = ListenerScope(RustHostPortConfig.AdminPort),
        [$"TCP/{RustHostPortConfig.RtspPort}(RTSP)"] = ListenerScope(RustHostPortConfig.RtspPort),
        [$"TCP/{RustHostPortConfig.CompanionPort}(Companion)"] = ListenerScope(RustHostPortConfig.CompanionPort),
        [$"TCP/{RustHostPortConfig.FileTransferPort}(FileTransfer)"] = ListenerScope(RustHostPortConfig.FileTransferPort),
    };

    var rustService = await QueryServiceStateAsync("PiuLinkRustStream", token);
    var sunshineService = await QueryServiceStateAsync("SunshineService", token);
    var credentialPresent = new SunshineManagedIdentity().TryRead() is not null;
    var device = DiagnosticUpload.CollectDeviceSummary();

    var suggestions = new List<string>();
    if (rustService != "Running")
        suggestions.Add("PiuLinkRustStream 服务未运行：请以管理员运行 'Start-Service PiuLinkRustStream' 或修复安装。");
    if (ports[$"TCP/{httpPort}(HTTP)"] == "NotListening")
        suggestions.Add($"串流入口 TCP {httpPort} 未监听：若端口被其他程序占用，可运行 'piulink-host set-port <端口>' 更换端口。");
    if (!credentialPresent)
        suggestions.Add("本机管理凭据尚未就绪：确认 PiuLinkRustStream 服务已启动并打开一次 PiuLink 被控端。");
    if (localStream != LocalStreamingResponse.Ready)
        suggestions.Add($"本机 /serverinfo 检测异常 ({localStream})：检查杀毒软件或防火墙是否拦截 piulink-stream-host.exe。");

    var report = new
    {
        Device = device,
        Ready = snapshot.IsReady && localStream == LocalStreamingResponse.Ready && credentialPresent,
        BasePort = httpPort,
        Services = new { PiuLinkRustStream = rustService, SunshineService = sunshineService },
        CredentialReady = credentialPresent,
        LocalServerInfo = localStream.ToString(),
        Listeners = ports,
        Diagnostics = snapshot,
        Suggestions = suggestions
    };

    if (upload || dryRun)
    {
        var logDir = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "ATIPiu Labs", "PiuLink Host", "logs");
        DiagnosticUpload.Initialize(logDir, "windows-host");
        var summary = $"CLI self-check: svc={rustService} sun={sunshineService} cred={credentialPresent} http={localStream} port={httpPort} listen={ports[$"TCP/{httpPort}(HTTP)"]}";
        var prepared = await DiagnosticUpload.PrepareAsync(summary);
        var preview = DiagnosticUpload.Preview(prepared);
        if (dryRun)
        {
            if (asJson)
            {
                using var doc = JsonDocument.Parse(preview);
                PrintJson(new
                {
                    report.Device,
                    report.Ready,
                    report.BasePort,
                    report.Services,
                    report.CredentialReady,
                    report.LocalServerInfo,
                    report.Listeners,
                    report.Diagnostics,
                    report.Suggestions,
                    uploadDryRun = new
                    {
                        dryRun = true,
                        scope = "app-only",
                        privacyGuarantee = "Contains only app metadata and sanitized events (no usernames, hostnames, IP addresses, keys, or file paths).",
                        payload = doc.RootElement.Clone(),
                    }
                });
            }
            else
            {
                PrintSelfCheckText(device, rustService, sunshineService, credentialPresent, localStream, ports, snapshot, suggestions);
                Console.WriteLine("Privacy notice: Dry run only; nothing uploaded.");
                Console.WriteLine(preview);
            }
            return report.Ready ? 0 : 2;
        }
        if (asJson) PrintJson(report);
        else PrintSelfCheckText(device, rustService, sunshineService, credentialPresent, localStream, ports, snapshot, suggestions);
        var (confirmed, needsTty) = await ConfirmHostUploadAsync(preview, assumeYes);
        if (needsTty) return 2;
        if (!confirmed)
        {
            await Console.Error.WriteLineAsync("Diagnostic upload cancelled by user.");
        }
        else
        {
            var receipt = await DiagnosticUpload.SendPreparedAsync(prepared);
            (asJson ? Console.Error : Console.Out).WriteLine($"Uploaded self-check report. Receipt ID: {receipt}");
        }
        return report.Ready ? 0 : 2;
    }

    if (asJson) PrintJson(report);
    else PrintSelfCheckText(device, rustService, sunshineService, credentialPresent, localStream, ports, snapshot, suggestions);
    return report.Ready ? 0 : 2;
}

static void PrintSelfCheckText(
    string device,
    string rustService,
    string sunshineService,
    bool credentialPresent,
    LocalStreamingResponse localStream,
    Dictionary<string, string> ports,
    PiuLink.Host.Core.Models.HostSnapshot snapshot,
    List<string> suggestions)
{
    Console.WriteLine("=== PiuLink Connection Self-Check ===");
    Console.WriteLine($"Device: {device}");
    Console.WriteLine($"Services: PiuLinkRustStream={rustService}, SunshineService={sunshineService}");
    Console.WriteLine($"CredentialReady: {credentialPresent} | Local /serverinfo: {localStream}");
    Console.WriteLine("TCP Listeners:");
    foreach (var kv in ports)
        Console.WriteLine($"  {kv.Key,-24} {kv.Value}");
    Console.Write(HostDiagnosticsService.FormatReport(snapshot));
    if (suggestions.Count > 0)
    {
        Console.WriteLine("Suggestions:");
        foreach (var tip in suggestions) Console.WriteLine($"  - {tip}");
    }
}

static async Task<int> ProbeRemoteHostAsync(string target, CancellationToken token)
{
    var host = target;
    int? explicitPort = null;
    if (target.StartsWith('['))
    {
        var close = target.IndexOf(']');
        if (close > 1)
        {
            host = target[1..close];
            if (close + 2 < target.Length && target[close + 1] == ':' && int.TryParse(target[(close + 2)..], out var p))
                explicitPort = p;
        }
    }
    else if (target.Count(c => c == ':') == 1)
    {
        var idx = target.IndexOf(':');
        host = target[..idx];
        if (int.TryParse(target[(idx + 1)..], out var p)) explicitPort = p;
    }

    var candidateBasePorts = explicitPort.HasValue
        ? new[] { explicitPort.Value }
        : new[] { RustHostPortConfig.DefaultHttpPort, RustHostPortConfig.LegacyHttpPort };

    Console.WriteLine($"=== PiuLink Remote Probe: {host} ===");
    var anyServerInfo = false;
    foreach (var basePort in candidateBasePorts)
    {
        var checkPorts = new (string Name, int Port)[]
        {
            ("HTTP /serverinfo", basePort),
            ("HTTPS Pairing", basePort - 5),
            ("RTSP Handshake", basePort + 21),
            ("DeviceAccess Companion", RustHostPortConfig.CompanionPort)
        };
        Console.WriteLine($"Checking port block (base {basePort}):");
        foreach (var (name, port) in checkPorts)
        {
            var sw = Stopwatch.StartNew();
            try
            {
                using var tcp = new TcpClient();
                using var timeout = CancellationTokenSource.CreateLinkedTokenSource(token);
                timeout.CancelAfter(TimeSpan.FromSeconds(3));
                await tcp.ConnectAsync(host, port, timeout.Token);
                sw.Stop();
                Console.WriteLine($"  [OK]   TCP {port,-5} {name} ({sw.ElapsedMilliseconds} ms)");
            }
            catch (Exception ex)
            {
                sw.Stop();
                Console.WriteLine($"  [FAIL] TCP {port,-5} {name} ({ex.GetType().Name}: {ex.Message})");
            }
        }
        try
        {
            using var http = new HttpClient { Timeout = TimeSpan.FromSeconds(3) };
            var uri = new UriBuilder("http", host, basePort, "serverinfo").Uri;
            var xml = await http.GetStringAsync(uri, token);
            if (xml.Contains("<uniqueid>", StringComparison.OrdinalIgnoreCase))
            {
                Console.WriteLine($"  [OK]   HTTP {uri} returned valid serverinfo XML.");
                anyServerInfo = true;
                break;
            }
        }
        catch (Exception ex)
        {
            Console.WriteLine($"  [FAIL] HTTP /serverinfo on {basePort}: {ex.Message}");
        }
    }
    if (!anyServerInfo)
        Console.WriteLine("Hint: Check host firewall, verify PiuLinkRustStream is running, or run 'piulink-host check --upload' on the host PC.");
    return anyServerInfo ? 0 : 2;
}
