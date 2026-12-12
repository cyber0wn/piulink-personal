using System.Runtime.InteropServices;
using System.Runtime.Versioning;
using System.Text.Json;
using PiuLink.Host.Core.Diagnostics;
using PiuLink.Host.Linux;
using PiuLink.Host.Services;

[assembly: SupportedOSPlatform("linux")]

if (!OperatingSystem.IsLinux())
{
    Console.Error.WriteLine("PiuLink Host Linux requires Linux.");
    return 1;
}

if (args.Length > 0 && args[0] == "update")
{
    try {
        if (args is not (["update","check"] or ["update","download"] or ["update","download",_])) {
            Console.Error.WriteLine("piulink-host update check | update download [previous-installer]"); return 2;
        }
        var channel = PiuLink.Updates.ReleaseDownload.Channel(true);
        var info = await PiuLink.Updates.ReleaseDownload.CheckAsync(channel);
        if (info == null) { Console.WriteLine("当前已是最新版本。"); return 0; }
        Console.WriteLine($"可更新至 {info.Version}，完整包 {info.Bytes} 字节。");
        if (args[1] == "download") {
            var prepared = await PiuLink.Updates.ReleaseDownload.PrepareAsync(channel, info, args.Length == 3 ? args[2] : null);
            Console.WriteLine($"下载 {prepared.Downloaded} 字节，复用 {prepared.Reused} 字节。已校验的安装包：{prepared.Path}");
        }
        return 0;
    } catch (Exception e) { Console.Error.WriteLine(e.Message); return 1; }
}

var version = typeof(HostState).Assembly.GetName().Version!.ToString(3);
if (args is ["--version"])
{
    Console.WriteLine(version);
    return 0;
}
if (args.Length == 0 || args[0] is "-h" or "--help")
{
    Console.WriteLine($"""
        PiuLink Host Linux {version}
        update check | update download [previous-installer]
        doctor | apps | clients | config | disconnect | port [default|<1024-65514>] | peers | send <device-name-or-fingerprint> <file> [file ...]
        ssh-pending | ssh-approve <request-id> <ssh-key-fingerprint>
        public-direct [on|off] | invite-service [official|https://service.example/]
        invite | invite-off | capture-output | capture-index | serve
        """);
    return 0;
}

var home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
var data = Environment.GetEnvironmentVariable("PIULINK_DATA")
    ?? Path.Combine(Environment.GetEnvironmentVariable("XDG_DATA_HOME") ?? Path.Combine(home, ".local", "share"), "piulink-linux");
var sunshine = Environment.GetEnvironmentVariable("PIULINK_ENGINE_CONFIG")
    ?? Path.Combine(data, "config", "sunshine");
var state = new HostState(data, sunshine);
var invitations = new InviteRegistration(data, state);
using var cancellation = new CancellationTokenSource();
using var signal = PosixSignalRegistration.Create(PosixSignal.SIGTERM, context => { context.Cancel = true; cancellation.Cancel(); });
Console.CancelKeyPress += (_, eventArgs) => { eventArgs.Cancel = true; cancellation.Cancel(); };
var token = cancellation.Token;

try
{
    switch (args)
    {
        case ["invite"]:
            if (!invitations.ConfirmSharing()) return 0;
            Console.WriteLine(await invitations.EnableAsync(token));
            break;
        case ["invite-service"]:
            Console.WriteLine(invitations.GetService());
            break;
        case ["invite-service", var service]:
            Console.WriteLine(invitations.SetService(service));
            break;
        case ["invite-off"]:
            invitations.Disable();
            Console.WriteLine("Registration stopped. The old invitation expires within 90 seconds.");
            break;
        case ["capture-index" or "capture-output"]:
            var capture = await (args[0] == "capture-index" ? X11Display.ReadAsync(token) : LinuxDisplay.ReadAsync(token))
                ?? throw new IOException(args[0] == "capture-output" && LinuxDisplay.IsNiri
                    ? "No active niri output. Check NIRI_SOCKET and PIULINK_OUTPUT_NAME from the niri session."
                    : "No active X11 output. Check xrandr --query and PIULINK_OUTPUT_INDEX.");
            Console.WriteLine(capture.CaptureOutput);
            break;
        case ["serve"]:
            using (var identity = state.LoadCertificate()) { }
            using (var log = new LocalLog(Path.Combine(data, "logs")))
            using (var transfers = new FileTransferServer(state.ValidateTransfer, log, state.IsPaired,
                state.LoadCertificate, state.Inbox))
            {
                if (!transfers.Start()) throw new IOException($"Cannot listen on TCP {FileTransferServer.Port}.");
                using var registration = CancellationTokenSource.CreateLinkedTokenSource(token);
                var heartbeat = invitations.MaintainAsync(registration.Token);
                try { await new Companion(state).RunAsync(token); }
                finally
                {
                    registration.Cancel();
                    try { await heartbeat; } catch (OperationCanceledException) when (registration.IsCancellationRequested) { }
                }
            }
            break;
        case ["doctor"]:
        {
            bool webReady;
            try
            {
                using var control = new SunshineControl(state);
                await control.RequestAsync("api/config", token: token);
                webReady = true;
            }
            catch (Exception error) when (error is HttpRequestException or IOException or System.Security.Cryptography.CryptographicException)
            { webReady = false; }
            var display = await LinuxDisplay.ReadAsync(token);
            var uinput = WritableUinput();
            var headless = Environment.GetEnvironmentVariable("PIULINK_SESSION_MODE") == "headless";
            var inputBackend = headless
                ? (X11InputReady(data) ? "xtest" : "unavailable")
                : (uinput ? "uinput" : "unavailable");
            Print(new
            {
                host = Environment.MachineName, platform = "linux", engineReady = webReady, display,
                httpPort = state.ActiveHttpPort, configuredPort = state.HttpPort, customPort = state.CustomPort,
                restartRequired = state.ActiveHttpPort != state.HttpPort,
                encoder = Environment.GetEnvironmentVariable("PIULINK_ENCODER") ?? "auto",
                captureBackend = LinuxDisplay.IsNiri ? "wlr" : "x11",
                inputBackend, inputDeviceWritable = uinput,
                ssh = new { username = Environment.UserName, port = state.SshPort },
                network = state.NetworkStatus(), inbox = state.Inbox,
                tailscale = File.Exists("/sys/class/net/tailscale0/operstate"),
                allowPublicDirect = state.AllowPublicDirect, inviteEnabled = invitations.IsEnabled,
                dataDirectory = state.DirectoryPath
            });
            return webReady && display is not null && inputBackend != "unavailable" ? 0 : 1;
        }
        case ["port"]:
            Print(new { httpPort = state.ActiveHttpPort, adminPort = state.ActiveAdminPort, configuredPort = state.HttpPort, customPort = state.CustomPort, defaultPort = HostState.DefaultHttpPort, restartRequired = state.ActiveHttpPort != state.HttpPort });
            break;
        case ["port", "default"]:
            state.SaveCustomPort(null);
            Print(new { httpPort = state.ActiveHttpPort, adminPort = state.ActiveAdminPort, configuredPort = state.HttpPort, customPort = state.CustomPort, defaultPort = HostState.DefaultHttpPort, restartRequired = state.ActiveHttpPort != state.HttpPort });
            break;
        case ["port", var rawPort]:
            if (!int.TryParse(rawPort, System.Globalization.NumberStyles.None, System.Globalization.CultureInfo.InvariantCulture, out var customPort) ||
                !HostState.IsValidCustomPort(customPort))
                throw new ArgumentException($"Port must be between {HostState.MinCustomPort} and {HostState.MaxCustomPort} without overlapping PiuLink service ports (48011/48012), or 'default'.");
            state.SaveCustomPort(customPort);
            Print(new { httpPort = state.ActiveHttpPort, adminPort = state.ActiveAdminPort, configuredPort = state.HttpPort, customPort = state.CustomPort, defaultPort = HostState.DefaultHttpPort, restartRequired = state.ActiveHttpPort != state.HttpPort });
            break;
        case ["apps" or "clients" or "config"]:
            using (var control = new SunshineControl(state))
            {
                var path = args[0] == "clients" ? "api/clients/list" : "api/" + args[0];
                Print(await control.RequestAsync(path, token: token));
            }
            break;
        case ["disconnect"]:
            using (var control = new SunshineControl(state))
            {
                await control.RequestAsync("api/apps/close", new { }, token: token);
                Print(new { status = "disconnected" });
            }
            break;
        case ["public-direct"]:
            Print(new { allowPublicDirect = state.AllowPublicDirect });
            break;
        case ["public-direct", var flag] when flag is "on" or "off" or "true" or "false":
        {
            var enabled = flag is "on" or "true";
            invitations.SetPublicDirect(enabled);
            Print(new { allowPublicDirect = state.AllowPublicDirect });
            break;
        }
        case ["peers"]:
            Print(state.Recipients());
            break;
        case ["send", var selector, .. var files] when files.Length > 0:
        {
            var recipient = state.ResolveRecipient(selector);
            const string needsGrant = "请在收件设备打开 PiuLink，点一下这台 Linux 主机以建立文件授权，然后重试。";
            if (!recipient.TransferReady) throw new IOException(needsGrant);
            using var identity = state.LoadCertificate();
            for (int i = 0; i < files.Length; i++)
            {
                token.ThrowIfCancellationRequested();
                // Another connection may have refreshed the address or revoked trust between files.
                var peer = state.ReadPeers().SingleOrDefault(p => p.Fingerprint == recipient.Fingerprint);
                if (peer == null || !state.IsPaired(recipient.Fingerprint)) throw new IOException(needsGrant);
                var name = Path.GetFileName(files[i]);
                Console.Error.WriteLine($"[{i + 1}/{files.Length}] {name} → {peer.Name}");
                await using var file = new FileStream(files[i], FileMode.Open, FileAccess.Read, FileShare.Read, 65536, true);
                await FileTransferSender.SendToPeerAsync(file, file.Length, name,
                    peer.DeviceId, peer.Token, peer.Fingerprint, peer.Addresses, identity, state.IsPaired, token, new SendProgress());
                Console.WriteLine($"[{i + 1}/{files.Length}] {name} · 对方已确认保存");
            }
            break;
        }
        case ["ssh-pending"]:
        {
            var request = new SshApproval(state).Pending();
            Print(request is null ? null : new { request.Id, request.Device, request.Address, request.Fingerprint, request.ExpiresAt });
            break;
        }
        case ["ssh-approve", var id, var sshFingerprint]:
            await new SshApproval(state).ApproveAsync(id, sshFingerprint, token);
            Console.WriteLine("SSH public key authorized for " + Environment.UserName + ".");
            break;
        default:
            Console.Error.WriteLine("Invalid command. Run with --help.");
            return 2;
    }
    return 0;
}
catch (OperationCanceledException) when (token.IsCancellationRequested) { return 130; }
catch (Exception error)
{
    Console.Error.WriteLine(error.Message);
    return 1;
}

static void Print(object? value) => Console.WriteLine(JsonSerializer.Serialize(value,
    new JsonSerializerOptions(HostState.Json) { WriteIndented = true }));

static bool WritableUinput()
{
    try
    {
        using var device = File.OpenHandle("/dev/uinput", FileMode.Open, FileAccess.Write, FileShare.ReadWrite);
        return !device.IsInvalid;
    }
    catch (Exception error) when (error is IOException or UnauthorizedAccessException) { return false; }
}

static bool X11InputReady(string data)
{
    try
    {
        var status = File.ReadAllText(Path.Combine(data, "config", "headless-input.ready"));
        return int.TryParse(status, out var pid) && pid > 0 && Directory.Exists($"/proc/{pid}");
    }
    catch (Exception error) when (error is IOException or UnauthorizedAccessException) { return false; }
}

sealed class SendProgress : IProgress<(long Sent, long Total)>
{
    private readonly System.Diagnostics.Stopwatch clock = System.Diagnostics.Stopwatch.StartNew();
    public void Report((long Sent, long Total) bytes)
    {
        if (bytes.Sent == bytes.Total)
            Console.Error.WriteLine($"已发送 {bytes.Total:N0} 字节，等待对方保存…");
        else if (clock.ElapsedMilliseconds >= 1000)
        {
            Console.Error.WriteLine($"{bytes.Sent * 100 / bytes.Total}% · {bytes.Sent:N0} / {bytes.Total:N0} 字节");
            clock.Restart();
        }
    }
}
