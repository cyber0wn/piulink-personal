using System.Text.Json;
using PiuLink.Host.Core.Models;

namespace PiuLink.Host.Core.Diagnostics;

public sealed class FirewallProbe(IProcessRunner processRunner)
{
    public Task<ComponentHealth> CheckAsync(CancellationToken cancellationToken = default) =>
        InspectAsync(false, cancellationToken);

    public Task<ComponentHealth> ApplyConfiguredPortsAsync(CancellationToken cancellationToken = default) =>
        InspectAsync(true, cancellationToken);

    private async Task<ComponentHealth> InspectAsync(bool apply, CancellationToken cancellationToken)
    {
        var rust = ExecutableLocator.FindBundledRustHost();
        var engine = ResolveActiveEngineBinary() ?? rust ?? ExecutableLocator.FindBundledSunshine();
        if (engine is null || (apply && rust is null))
            return new ComponentHealth("Windows Firewall", ComponentState.Unknown, "未找到已安装的串流引擎", "");
        var script = BuildCommand(Path.GetFullPath(engine), RustHostPortConfig.HttpPort, apply);
        var encoded = Convert.ToBase64String(System.Text.Encoding.Unicode.GetBytes(script));
        ProcessResult result;
        try
        {
            result = await processRunner.RunAsync(
                "powershell.exe",
                ["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", encoded],
                TimeSpan.FromSeconds(10),
                cancellationToken);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
        {
            return new ComponentHealth("Windows Firewall", ComponentState.Unknown, "Unable to inspect rules", exception.Message);
        }

        if (!result.Succeeded)
        {
            return new ComponentHealth(
                "Windows Firewall",
                ComponentState.Unknown,
                result.TimedOut ? "Rule inspection timed out" : "Rule inspection failed",
                FirstUsefulLine(result.StandardError));
        }

        var missing = ReadRuleNames(result.StandardOutput);
        return missing.Count == 0
            ? new ComponentHealth("Windows Firewall", ComponentState.Ready, "六个串流端口已匹配入站规则", engine)
            : new ComponentHealth("Windows Firewall", ComponentState.NeedsAttention, "以下端口需要入站规则", string.Join(", ", missing));
    }

    internal static string BuildCommand(string engine, int basePort, bool apply)
    {
        if (!RustHostPortConfig.IsValidBasePort(basePort)) throw new ArgumentOutOfRangeException(nameof(basePort));
        var literal = engine.Replace("'", "''");
        return $$"""
            $ErrorActionPreference = 'Stop'
            $engine = '{{literal}}'
            $basePort = {{basePort}}
            $apply = ${{(apply ? "true" : "false")}}
            $requirements = @(
                @('PiuLink stream pairing TLS','TCP',-5), @('PiuLink stream discovery','TCP',0),
                @('PiuLink stream session','TCP',21), @('PiuLink video','UDP',9),
                @('PiuLink stream control','UDP',10), @('PiuLink audio','UDP',11))
            function Includes-Port($ports, $target) {
                foreach ($entry in $ports) {
                    if ($entry -eq 'Any' -or $entry -eq [string]$target) { return $true }
                    if ($entry -match '^(\d+)-(\d+)$' -and $target -ge [int]$Matches[1] -and $target -le [int]$Matches[2]) { return $true }
                }
                return $false
            }
            try {
                $store = if ($apply) { 'PersistentStore' } else { 'ActiveStore' }
                $entries = @(foreach ($filter in Get-NetFirewallApplicationFilter -PolicyStore $store) {
                    if ([string]::IsNullOrWhiteSpace($filter.Program) -or [Environment]::ExpandEnvironmentVariables($filter.Program) -ne $engine) { continue }
                    foreach ($rule in Get-NetFirewallRule -AssociatedNetFirewallApplicationFilter $filter) {
                        if ($rule.Enabled -ne 'True' -or $rule.Direction -ne 'Inbound' -or $rule.Action -ne 'Allow') { continue }
                        [pscustomobject]@{Rule=$rule; Filter=($rule | Get-NetFirewallPortFilter)}
                    }
                })
                $changed = @()
                $missing = @(foreach ($spec in $requirements) {
                    $target = $basePort + $spec[2]
                    $matched = $false
                    foreach ($entry in $entries) {
                        $pf = $entry.Filter
                        $protocol = switch ([string]$pf.Protocol) { '6' { 'TCP' } '17' { 'UDP' } '256' { 'Any' } default { [string]$pf.Protocol } }
                        if ($protocol -notin @($spec[1],'Any')) { continue }
                        if ($apply -and $entry.Rule.DisplayName -eq $spec[0] -and $protocol -eq $spec[1] -and
                            @($pf.LocalPort).Count -eq 1 -and $pf.LocalPort -match '^\d+$' -and [int]$pf.LocalPort -ne $target) {
                            $oldPort = $pf.LocalPort
                            $pf | Set-NetFirewallPortFilter -LocalPort $target -ErrorAction Stop | Out-Null
                            $changed += [pscustomobject]@{Rule=$entry.Rule; OldPort=$oldPort}
                            $matched = $true
                        } elseif (Includes-Port $pf.LocalPort $target) { $matched = $true }
                    }
                    if (!$matched) { "$($spec[1])/$target" }
                })
                ConvertTo-Json -InputObject $missing -Compress
            } catch {
                [Console]::Error.WriteLine($_.Exception.Message)
                foreach ($change in $changed) {
                    try { $change.Rule | Get-NetFirewallPortFilter | Set-NetFirewallPortFilter -LocalPort $change.OldPort | Out-Null }
                    catch { [Console]::Error.WriteLine($_.Exception.Message) }
                }
                exit 1
            }
            """;
    }

    public static IReadOnlyList<string> ReadRuleNames(string json)
    {
        if (string.IsNullOrWhiteSpace(json))
        {
            return [];
        }

        try
        {
            using var document = JsonDocument.Parse(json);
            return document.RootElement.ValueKind switch
            {
                JsonValueKind.String => [document.RootElement.GetString()!],
                JsonValueKind.Array => document.RootElement.EnumerateArray()
                    .Where(item => item.ValueKind == JsonValueKind.String)
                    .Select(item => item.GetString()!)
                    .Where(value => !string.IsNullOrWhiteSpace(value))
                    .ToArray(),
                _ => []
            };
        }
        catch (JsonException)
        {
            return [];
        }
    }

    private static string FirstUsefulLine(string text) =>
        text.Split(['\r', '\n'], StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries).FirstOrDefault()
        ?? "No detail was returned.";

    private static string? ResolveActiveEngineBinary()
    {
        var engineRoots = new[]
        {
            Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "engine")),
            Path.GetFullPath(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "ATIPiu Labs", "PiuLink Host", "engine"))
        };

        foreach (var processName in new[] { "piulink-stream-host", "PiuLink.Engine", "sunshine" })
        {
            System.Diagnostics.Process[] processes;
            try
            {
                processes = System.Diagnostics.Process.GetProcessesByName(processName);
            }
            catch (Exception)
            {
                continue;
            }

            try
            {
                foreach (var process in processes)
                {
                    var path = TryGetProcessImagePath(process);
                    if (string.IsNullOrWhiteSpace(path))
                    {
                        continue;
                    }

                    var fullPath = Path.GetFullPath(path);
                    if (engineRoots.Any(root => fullPath.StartsWith(root + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase)) &&
                        File.Exists(fullPath))
                    {
                        return fullPath;
                    }
                }
            }
            finally
            {
                foreach (var process in processes)
                {
                    process.Dispose();
                }
            }
        }

        return null;
    }

    private static string? TryGetProcessImagePath(System.Diagnostics.Process process)
    {
        const uint ProcessQueryLimitedInformation = 0x1000;
        var handle = OpenProcess(ProcessQueryLimitedInformation, false, process.Id);
        if (handle != IntPtr.Zero)
        {
            try
            {
                var buffer = new char[1024];
                var size = buffer.Length;
                if (QueryFullProcessImageName(handle, 0, buffer, ref size) && size > 0)
                {
                    return new string(buffer, 0, size);
                }
            }
            finally
            {
                CloseHandle(handle);
            }
        }

        try
        {
            return process.MainModule?.FileName;
        }
        catch (Exception ex) when (ex is System.ComponentModel.Win32Exception or InvalidOperationException)
        {
            return null;
        }
    }

    [System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr OpenProcess(uint desiredAccess, bool inheritHandle, int processId);

    [System.Runtime.InteropServices.DllImport("kernel32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode, SetLastError = true)]
    private static extern bool QueryFullProcessImageName(IntPtr process, uint flags, [System.Runtime.InteropServices.Out] char[] exeName, ref int size);

    [System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr handle);
}
