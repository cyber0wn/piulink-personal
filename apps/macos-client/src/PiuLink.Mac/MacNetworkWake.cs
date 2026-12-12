using System.Diagnostics;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;

namespace PiuLink.Mac;

internal static class MacNetworkWake
{
    internal sealed record Adapter(string Name, IPAddress Ip, string Mac);

    internal static string? NormalizeAddress(string? text)
    {
        if (string.IsNullOrWhiteSpace(text) || !PhysicalAddress.TryParse(text.Trim(), out var value)) return null;
        var bytes = value.GetAddressBytes();
        return bytes.Length == 6 && (bytes[0] & 1) == 0 && bytes.Any(octet => octet != 0)
            ? string.Join(':', bytes.Select(octet => octet.ToString("X2", System.Globalization.CultureInfo.InvariantCulture))) : null;
    }

    internal static Adapter[] ActiveAdapters() => NetworkInterface.GetAllNetworkInterfaces()
        .Where(adapter => adapter.OperationalStatus == OperationalStatus.Up)
        .SelectMany(adapter => adapter.GetIPProperties().UnicastAddresses
            .Select(address => new { adapter.Name, address.Address, Mac = NormalizeAddress(adapter.GetPhysicalAddress().ToString()) }))
        .Where(row => row.Address.AddressFamily == AddressFamily.InterNetwork &&
            !IPAddress.IsLoopback(row.Address) && row.Mac != null)
        .Select(row => new Adapter(row.Name, row.Address, row.Mac!))
        .Distinct()
        .ToArray();

    internal static bool? ParseActiveSetting(string output)
    {
        foreach (var line in output.Split('\n'))
        {
            var fields = line.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
            if (fields.Length < 2 || fields[0] != "womp") continue;
            return fields[1] switch { "1" => true, "0" => false, _ => null };
        }
        return null;
    }

    internal static async Task<bool?> ReadActiveSettingAsync(CancellationToken token)
    {
        var start = new ProcessStartInfo("/usr/bin/pmset")
        {
            UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true,
            ArgumentList = { "-g", "live" }
        };
        using var process = Process.Start(start) ?? throw new IOException("无法读取 macOS 网络唤醒设置。");
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(3));
        try
        {
            var output = process.StandardOutput.ReadToEndAsync(deadline.Token);
            var errors = process.StandardError.ReadToEndAsync(deadline.Token);
            await Task.WhenAll(output, errors, process.WaitForExitAsync(deadline.Token)).ConfigureAwait(false);
            return process.ExitCode == 0 ? ParseActiveSetting(await output.ConfigureAwait(false)) : null;
        }
        finally
        {
            if (!process.HasExited)
            {
                try { process.Kill(); }
                catch (InvalidOperationException) when (process.HasExited) { }
                await process.WaitForExitAsync().ConfigureAwait(false);
            }
        }
    }
}
