using System.Collections.Concurrent;
using System.Diagnostics;
using System.Text;
using System.Text.Json;

namespace PiuLink.Host.Linux;

internal sealed class LinuxMicrophone(HostState host)
{
    private readonly string? _sink = Environment.GetEnvironmentVariable("PIULINK_MICROPHONE_SINK");
    private readonly string? _source = Environment.GetEnvironmentVariable("PIULINK_MICROPHONE_SOURCE");
    private readonly ConcurrentDictionary<string, Guid> _leases = new();
    private readonly SemaphoreSlim _oneSender = new(1, 1);

    internal void Selected(string owner, Guid lease)
    {
        if (_sink != null) _leases[owner] = lease;
    }

    internal void Released(string owner, Guid lease) =>
        ((ICollection<KeyValuePair<string, Guid>>)_leases).Remove(new(owner, lease));

    private bool OwnsLease(string owner, Guid lease) =>
        _leases.TryGetValue(owner, out var current) && current == lease;

    private async Task<bool> IsStreamingAsync(string owner, Guid lease, CancellationToken token)
    {
        if (_sink == null || _source == null || !OwnsLease(owner, lease)) return false;
        var uuid = host.PairedUuid(owner);
        if (!Guid.TryParse(uuid, out var deviceId) || deviceId == Guid.Empty) return false;
        try
        {
            using var control = new SunshineControl(host);
            var list = await control.RequestAsync("api/clients/list", token: token);
            if (!list.TryGetProperty("named_certs", out var clients) || clients.ValueKind != JsonValueKind.Array)
                return false;
            return clients.EnumerateArray().Any(c =>
                c.TryGetProperty("uuid", out var id) && id.ValueKind == JsonValueKind.String &&
                Guid.TryParse(id.GetString(), out var candidate) && candidate == deviceId &&
                c.TryGetProperty("streaming", out var streaming) && streaming.ValueKind == JsonValueKind.True)
                && OwnsLease(owner, lease);
        }
        catch (Exception ex) when (ex is IOException or HttpRequestException or JsonException or InvalidOperationException or
            UnauthorizedAccessException or System.Security.Cryptography.CryptographicException) { return false; }
    }

    internal async Task<(bool Supported, bool InUse)> StatusAsync(string owner, Guid lease, CancellationToken token)
    {
        if (!await IsStreamingAsync(owner, lease, token)) return (false, false);
        using var pactl = Open("pactl", ["list", "short", "sources"], read: true);
        if (pactl == null) return (false, false);
        try
        {
            var text = await pactl.StandardOutput.ReadToEndAsync(token);
            await pactl.WaitForExitAsync(token);
            if (pactl.ExitCode == 0)
            {
                foreach (var line in text.Split('\n'))
                {
                    var fields = line.TrimEnd().Split('\t');
                    if (fields.Length >= 5 && fields[1] == _source)
                        return (true, fields[^1] == "RUNNING");
                }
            }
            return (false, false);
        }
        finally { Stop(pactl); }
    }

    internal async Task ServeAsync(string owner, Guid lease, Stream stream, CancellationToken opening, CancellationToken shutdown)
    {
        if (!await _oneSender.WaitAsync(0, opening))
        {
            await Companion.ReplyAsync(stream, 409, new { error = "microphone_busy" }, opening);
            return;
        }
        try
        {
            if (!(await StatusAsync(owner, lease, opening)).Supported)
            {
                await Companion.ReplyAsync(stream, 503, new { error = "virtual_microphone_unavailable" }, opening);
                return;
            }
            using var player = Open("pacat", ["--playback", "--raw", "--device=" + _sink,
                "--rate=16000", "--channels=1", "--format=s16le", "--latency-msec=40"], read: false);
            if (player == null || player.HasExited)
            {
                await Companion.ReplyAsync(stream, 503, new { error = "microphone_output_failed" }, opening);
                return;
            }
            using var lifetime = CancellationTokenSource.CreateLinkedTokenSource(shutdown);
            var monitor = MonitorAsync(owner, lease, lifetime);
            try
            {
                var name = Convert.ToBase64String("PiuLink_Remote_Microphone"u8);
                await stream.WriteAsync(Encoding.ASCII.GetBytes("HTTP/1.1 101 Switching Protocols\r\n" +
                    "Connection: Upgrade\r\nUpgrade: piulink-microphone-v1\r\nX-PiuLink-Input: " + name + "\r\n\r\n"), opening);
                await ForwardFramesAsync(stream, player.StandardInput.BaseStream, () => OwnsLease(owner, lease), lifetime.Token);
            }
            finally
            {
                lifetime.Cancel();
                Stop(player);
                await monitor;
            }
        }
        finally { _oneSender.Release(); }
    }

    internal static async Task ForwardFramesAsync(Stream input, Stream output, Func<bool> ownsLease, CancellationToken token)
    {
        var frame = new byte[640]; // 20 ms, 16 kHz mono signed 16-bit PCM.
        var ack = new byte[] { 1 };
        var untilAck = 1;
        using var idle = CancellationTokenSource.CreateLinkedTokenSource(token);
        while (ownsLease())
        {
            idle.CancelAfter(TimeSpan.FromSeconds(5));
            if (await input.ReadAsync(frame.AsMemory(0, 1), idle.Token) == 0) return;
            await input.ReadExactlyAsync(frame.AsMemory(1), idle.Token);
            if (!ownsLease()) return;
            await output.WriteAsync(frame, idle.Token);
            await output.FlushAsync(idle.Token);
            if (--untilAck == 0)
            {
                await input.WriteAsync(ack, idle.Token);
                untilAck = 5;
            }
        }
    }

    private async Task MonitorAsync(string owner, Guid lease, CancellationTokenSource lifetime)
    {
        try
        {
            while (true)
            {
                await Task.Delay(1000, lifetime.Token);
                using var deadline = CancellationTokenSource.CreateLinkedTokenSource(lifetime.Token);
                deadline.CancelAfter(TimeSpan.FromSeconds(2));
                if (!await IsStreamingAsync(owner, lease, deadline.Token)) break;
            }
        }
        catch (OperationCanceledException) { }
        finally { lifetime.Cancel(); }
    }

    private static Process? Open(string file, string[] args, bool read)
    {
        var info = new ProcessStartInfo(file) { UseShellExecute = false, RedirectStandardOutput = read, RedirectStandardInput = !read };
        info.Environment["LC_ALL"] = "C";
        foreach (var arg in args) info.ArgumentList.Add(arg);
        try { return Process.Start(info); }
        catch (System.ComponentModel.Win32Exception) { return null; }
    }

    private static void Stop(Process process)
    {
        try { if (!process.HasExited) process.Kill(); process.WaitForExit(); }
        catch (InvalidOperationException) { }
    }
}
