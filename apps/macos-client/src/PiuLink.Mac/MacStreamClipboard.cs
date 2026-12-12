using System.Diagnostics;
using System.Net;
using System.Text.Json;
using PiuLink.Client.Core.Models;
using PiuLink.Client.Core.Networking;
using PiuLink.Client.Core.Streaming;
using Snapshot = PiuLink.Client.Core.Networking.HostCompanionClient.ClipboardSnapshot;

namespace PiuLink.Mac;

internal static class MacStreamClipboard
{
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web);
    private static string Helper => Path.Combine(DesktopPlatform.MacHelpers, "PiuLinkHost.app", "Contents", "MacOS", "PiuLinkClipboard");
    internal static bool IsAvailable => File.Exists(Helper);

    internal static bool IsUnavailable(Exception error) => error is IOException or HttpRequestException or
        JsonException or System.Xml.XmlException or OperationCanceledException or TimeoutException or
        System.Security.Authentication.AuthenticationException or System.Security.Cryptography.CryptographicException or
        UnauthorizedAccessException or System.ComponentModel.Win32Exception;

    internal static async Task<GameStreamSessionControl?> TryConnectAsync(HostEndpoint endpoint, CancellationToken token)
    {
        try { return await GameStreamSessionControl.ConnectAsync(endpoint, token); }
        catch (Exception error) when (!token.IsCancellationRequested && IsUnavailable(error)) { return null; }
    }

    internal static async Task<bool> CheckHostSupportAsync(HostCompanionClient companion, GameStreamSessionControl control,
        CancellationToken token)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(3));
        try { return await companion.SupportsSessionClipboardAsync(control, deadline.Token); }
        catch (Exception error) when (!token.IsCancellationRequested && IsUnavailable(error)) { return false; }
    }

    internal static async Task<string?> TryPrepareStreamSessionAsync(HostCompanionClient companion, GameStreamSessionControl control,
        StreamProfile profile, CancellationToken token)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(4));
        try { return await companion.PrepareAsync(control, null, profile, deadline.Token, registerForEngine: false); }
        catch (Exception error) when (!token.IsCancellationRequested && IsUnavailable(error))
        {
            try { await companion.AbortAsync(control); }
            catch (Exception cleanup) when (IsUnavailable(cleanup))
            {
                await LocalLog.WriteAsync($"Could not release optional stream preparation: {cleanup.GetType().Name}");
            }
            return null;
        }
    }

    internal static async Task RunAsync(HostCompanionClient.ClipboardChannel channel, CancellationToken token)
    {
        using var timer = new PeriodicTimer(TimeSpan.FromMilliseconds(550));
        var started = Stopwatch.StartNew();
        Snapshot? remote = null;
        // The receiver's process may be alive before the Host has activated the stream.
        do
        {
            try { remote = await channel.ExchangeAsync(null, null, token); }
            catch (HttpRequestException error) when (error.StatusCode == HttpStatusCode.Forbidden && started.Elapsed < TimeSpan.FromSeconds(8)) { }
            if (remote is not null) break;
            if (started.Elapsed >= TimeSpan.FromSeconds(8)) throw new IOException("主机未确认串流剪贴板会话。");
        }
        while (await timer.WaitForNextTickAsync(token));
        token.ThrowIfCancellationRequested();
        var local = await ExchangeAsync(null, null, token) ?? throw new IOException("无法读取 Mac 剪贴板状态。");
        var sync = new StreamClipboardSync(local.Sequence, remote!.Sequence);
        while (await timer.WaitForNextTickAsync(token))
            await sync.PollAsync((sequence, text, ct) => ExchangeAsync(sequence, text, ct), channel.ExchangeAsync, token);
    }

    private static async Task<Snapshot?> ExchangeAsync(uint? sequence, string? text, CancellationToken token)
    {
        token.ThrowIfCancellationRequested();
        using var process = Process.Start(new ProcessStartInfo(Helper)
        {
            UseShellExecute = false,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true
        }) ?? throw new IOException("无法启动 Mac 剪贴板组件。");
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(2));
        var output = process.StandardOutput.ReadToEndAsync(deadline.Token);
        var errors = process.StandardError.ReadToEndAsync(deadline.Token);
        try
        {
            var payload = JsonSerializer.Serialize(new { sequence, text }, Json);
            await process.StandardInput.WriteAsync(payload.AsMemory(), deadline.Token);
            await process.StandardInput.FlushAsync(deadline.Token);
            process.StandardInput.Close();
            await Task.WhenAll(output, errors, process.WaitForExitAsync(deadline.Token));
            token.ThrowIfCancellationRequested();
            if (process.ExitCode != 0) throw new IOException("Mac 剪贴板组件无法完成读取或写入。");
            using var result = JsonDocument.Parse(await output);
            if (result.RootElement.ValueKind == JsonValueKind.Null) return null;
            if (result.RootElement.ValueKind != JsonValueKind.Object ||
                !result.RootElement.TryGetProperty("sequence", out var revision) || !revision.TryGetUInt32(out _) ||
                result.RootElement.Deserialize<Snapshot>(Json) is not { } snapshot ||
                (snapshot.Text is { } value && (value.Length > 32 * 1024 || value.Contains('\0'))) ||
                (snapshot.Applied && (text is null || snapshot.Text is not null)))
                throw new IOException("Mac 剪贴板组件返回了无效状态。");
            return snapshot;
        }
        finally
        {
            if (!process.HasExited)
            {
                try { process.Kill(); }
                catch (InvalidOperationException) when (process.HasExited) { }
                await process.WaitForExitAsync();
            }
        }
    }
}
