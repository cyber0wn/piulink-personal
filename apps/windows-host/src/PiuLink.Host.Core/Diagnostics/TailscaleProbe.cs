using System.Text.Json;
using PiuLink.Host.Core.Models;

namespace PiuLink.Host.Core.Diagnostics;

public sealed record TailscaleProbeResult(ComponentHealth Health, string? IpAddress, string? DeviceName);

public sealed class TailscaleProbe
{
    private readonly IProcessRunner _processRunner;
    private readonly Func<string?> _executableLocator;

    public TailscaleProbe(IProcessRunner processRunner, Func<string?>? executableLocator = null)
    {
        _processRunner = processRunner;
        _executableLocator = executableLocator ?? ExecutableLocator.FindTailscale;
    }

    public async Task<TailscaleProbeResult> CheckAsync(CancellationToken cancellationToken = default)
    {
        var executable = _executableLocator();
        if (executable is null)
        {
            return new TailscaleProbeResult(
                new ComponentHealth("Tailscale", ComponentState.Missing, "Not installed"),
                null,
                null);
        }

        ProcessResult result;
        TailscaleProbeResult? parsed = null;
        string? parseError = null;
        try
        {
            (result, parsed, parseError) = await ReadStatusAsync(executable, attempts: 3, cancellationToken);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            return new TailscaleProbeResult(
                new ComponentHealth("Tailscale", ComponentState.NeedsAttention, "Installed but unavailable", exception.Message),
                null,
                null);
        }

        if (parsed is not null)
        {
            return parsed;
        }

        if (!result.Succeeded)
        {
            var detail = result.TimedOut
                ? "Status check timed out."
                : FirstUsefulLine(result.StandardError, result.StandardOutput);
            return new TailscaleProbeResult(
                new ComponentHealth("Tailscale", ComponentState.NeedsAttention, "Installed; sign-in or service required", detail),
                null,
                null);
        }

        return new TailscaleProbeResult(
            new ComponentHealth(
                "Tailscale",
                ComponentState.NeedsAttention,
                "Status output was not valid JSON",
                parseError ?? FirstUsefulLine(result.StandardOutput, result.StandardError)),
            null,
            null);
    }

    private async Task<(ProcessResult Result, TailscaleProbeResult? Parsed, string? ParseError)> ReadStatusAsync(
        string executable,
        int attempts,
        CancellationToken cancellationToken)
    {
        ProcessResult result = new(-1, string.Empty, string.Empty, false);
        string? parseError = null;
        for (var attempt = 0; attempt < attempts; attempt++)
        {
            result = await _processRunner.RunAsync(
                executable,
                ["status", "--json", "--peers=false"],
                TimeSpan.FromSeconds(8),
                cancellationToken);
            if (TryParseStatus(result.StandardOutput, result.Succeeded, out var parsed, out parseError))
            {
                return (result, parsed, null);
            }

            if (attempt + 1 < attempts)
            {
                await Task.Delay(TimeSpan.FromMilliseconds(250 * (attempt + 1)), cancellationToken);
            }
        }

        return (result, null, parseError);
    }

    private static bool TryParseStatus(
        string output,
        bool processSucceeded,
        out TailscaleProbeResult? parsed,
        out string? errorDetail)
    {
        parsed = null;
        errorDetail = null;
        if (string.IsNullOrWhiteSpace(output))
        {
            errorDetail = "Tailscale status returned empty output.";
            return false;
        }

        try
        {
            using var document = JsonDocument.Parse(output);
            var root = document.RootElement;
            if (root.ValueKind != JsonValueKind.Object)
            {
                errorDetail = "Tailscale status output was not a JSON object.";
                return false;
            }

            var rawState = ReadString(root, "BackendState");
            if (!processSucceeded && rawState is null)
            {
                errorDetail = "Tailscale status failed without a BackendState.";
                return false;
            }

            var state = rawState ?? "Unknown";
            var ip = ReadFirstArrayString(root, "TailscaleIPs");
            var deviceName = root.TryGetProperty("Self", out var self) && self.ValueKind == JsonValueKind.Object
                ? ReadString(self, "HostName") ?? ReadString(self, "DNSName")?.TrimEnd('.')
                : null;
            var ready = state.Equals("Running", StringComparison.OrdinalIgnoreCase) && ip is not null;

            parsed = new TailscaleProbeResult(
                new ComponentHealth(
                    "Tailscale",
                    ready ? ComponentState.Ready : ComponentState.NeedsAttention,
                    ready ? $"Connected · {ip}" : $"Backend state: {state}",
                    ready ? null : "Use PiuLink's private-network guide to complete sign-in."),
                ip,
                deviceName);
            return true;
        }
        catch (JsonException exception)
        {
            var firstLine = FirstUsefulLine(output);
            errorDetail = !firstLine.StartsWith('{') && !firstLine.StartsWith('[')
                ? firstLine
                : exception.Message;
            return false;
        }
    }

    private static string? ReadString(JsonElement element, string property) =>
        element.TryGetProperty(property, out var value) && value.ValueKind == JsonValueKind.String
            ? value.GetString()
            : null;

    private static string? ReadFirstArrayString(JsonElement element, string property)
    {
        if (!element.TryGetProperty(property, out var value) || value.ValueKind != JsonValueKind.Array)
        {
            return null;
        }

        foreach (var item in value.EnumerateArray())
        {
            if (item.ValueKind == JsonValueKind.String)
            {
                return item.GetString();
            }
        }

        return null;
    }

    private static string FirstUsefulLine(params string[] values) =>
        values
            .SelectMany(value => value.Split(['\r', '\n'], StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
            .FirstOrDefault()
        ?? "No diagnostic detail was returned.";
}
