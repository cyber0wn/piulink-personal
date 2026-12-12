using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using PiuLink.Host.Core.Diagnostics;

namespace PiuLink.Host.Services;

internal sealed record SunshineDeviceCredential(string Username, string Secret);

internal sealed record SunshineProvisionResult(
    bool Succeeded,
    bool Cancelled,
    string Message,
    SunshineDeviceCredential? Credential = null);

internal sealed class SunshineManagedIdentity
{
    private const string CredentialTarget = "ATIPiu Labs/PiuLink Host/Sunshine control";
    private const string DeviceUsername = "piulink";

    private readonly WindowsCredentialStore _credentialStore = new();

    public SunshineDeviceCredential? TryRead()
    {
        var stored = _credentialStore.Read(CredentialTarget);
        return stored is null ||
               string.IsNullOrWhiteSpace(stored.Username) ||
               string.IsNullOrEmpty(stored.Secret)
            ? null
            : new SunshineDeviceCredential(stored.Username, stored.Secret);
    }

    public async Task<SunshineProvisionResult> ProvisionAsync(
        CancellationToken cancellationToken = default)
    {
        if (ExecutableLocator.FindBundledRustHost() is not null)
        {
            var existing = TryRead();
            // The service starts the interactive worker asynchronously. Give its
            // first-run credential publication time to complete.
            for (var attempt = 0; existing is null && attempt < 16; attempt++)
            {
                await Task.Delay(TimeSpan.FromMilliseconds(500), cancellationToken);
                existing = TryRead();
            }
            return existing is null
                ? new SunshineProvisionResult(false, false, "The Windows account's PiuLink management credential is missing.")
                : new SunshineProvisionResult(true, false, "PiuLink will use this Windows account's current management credential.", existing);
        }

        var sunshinePath = ExecutableLocator.FindBundledSunshine();
        if (sunshinePath is null)
        {
            return new SunshineProvisionResult(
                false,
                false,
                "Repair this PiuLink Host installation before setting up managed control.");
        }

        // The Windows credential is the durable identity. An application/engine reinstall
        // may remove executables, but must never rotate this secret. Only persist a newly
        // generated credential after the elevated setup succeeds so a cancelled UAC prompt
        // or failed service script never leaves an orphan credential behind.
        var existingCredential = TryRead();
        var credential = existingCredential ?? CreateCredential();
        var errorLogPath = Path.Combine(Path.GetTempPath(), $"piulink-sunshine-provision-{Guid.NewGuid():N}.log");

        var script = BuildProvisioningScript(sunshinePath, credential, errorLogPath);
        var encodedScript = Convert.ToBase64String(Encoding.Unicode.GetBytes(script));
        var powershellPath = Path.Combine(
            Environment.SystemDirectory,
            "WindowsPowerShell",
            "v1.0",
            "powershell.exe");
        var startInfo = new ProcessStartInfo
        {
            FileName = powershellPath,
            UseShellExecute = true,
            Verb = "runas",
            WindowStyle = ProcessWindowStyle.Hidden
        };
        startInfo.ArgumentList.Add("-NoProfile");
        startInfo.ArgumentList.Add("-NonInteractive");
        startInfo.ArgumentList.Add("-EncodedCommand");
        startInfo.ArgumentList.Add(encodedScript);

        try
        {
            using var process = Process.Start(startInfo);
            if (process is null)
            {
                return new SunshineProvisionResult(
                    false,
                    false,
                    "Windows could not start Sunshine secure setup.");
            }

            await process.WaitForExitAsync(cancellationToken);
            if (process.ExitCode == 0)
            {
                if (existingCredential is null)
                {
                    _credentialStore.Write(
                        CredentialTarget,
                        new StoredCredential(credential.Username, credential.Secret));
                }
                return new SunshineProvisionResult(
                    true,
                    false,
                    "Sunshine is now controlled by your PiuLink device identity.",
                    credential);
            }

            var detail = TryReadErrorDetail(errorLogPath);
            return new SunshineProvisionResult(
                false,
                false,
                string.IsNullOrWhiteSpace(detail)
                    ? $"Sunshine secure setup exited with code {process.ExitCode}."
                    : $"Sunshine secure setup failed ({process.ExitCode}): {detail}");
        }
        catch (Win32Exception exception) when (exception.NativeErrorCode == 1223)
        {
            return new SunshineProvisionResult(
                false,
                true,
                "Sunshine secure setup was cancelled before elevation.");
        }
        finally
        {
            try { if (File.Exists(errorLogPath)) File.Delete(errorLogPath); } catch { }
        }
    }

    private static string? TryReadErrorDetail(string path)
    {
        try
        {
            if (!File.Exists(path)) return null;
            var text = File.ReadAllText(path, Encoding.UTF8).Trim();
            return text.Length > 240 ? text[..240] : text;
        }
        catch
        {
            return null;
        }
    }

    private static SunshineDeviceCredential CreateCredential()
    {
        var secret = Convert.ToBase64String(RandomNumberGenerator.GetBytes(32));
        return new SunshineDeviceCredential(DeviceUsername, secret);
    }

    private static string BuildProvisioningScript(
        string sunshinePath,
        SunshineDeviceCredential credential,
        string errorLogPath)
    {
        static string Quote(string value) => $"'{value.Replace("'", "''", StringComparison.Ordinal)}'";

        var sunshineDirectory = Path.GetDirectoryName(sunshinePath)
            ?? throw new InvalidOperationException("Sunshine's installation directory could not be resolved.");
        var configPath = Path.Combine(sunshineDirectory, "config", "sunshine.conf");
        var salt = Convert.ToHexString(RandomNumberGenerator.GetBytes(16));
        var digest = SHA256.HashData(Encoding.UTF8.GetBytes(credential.Secret + salt));
        // Sunshine's util::hex serializes digest bytes in reverse order.
        Array.Reverse(digest);
        var verifier = JsonSerializer.Serialize(new
        {
            username = credential.Username, salt, password = Convert.ToHexString(digest)
        });

        return string.Join(
            Environment.NewLine,
            "$ErrorActionPreference = 'Stop'",
            $"$errorLogPath = {Quote(errorLogPath)}",
            "try {",
            "  $service = @('PiuLinkStreamService', 'SunshineService', 'sunshinesvc') | ForEach-Object { Get-Service -Name $_ -ErrorAction SilentlyContinue } | Select-Object -First 1",
            "  if ($null -eq $service) { throw 'No PiuLinkStreamService or Sunshine Windows service was found.' }",
            "  $serviceName = $service.Name",
            "  if ($service.Status -ne 'Stopped') { Stop-Service -Name $serviceName -Force -ErrorAction Stop }",
            "  try {",
            $"    $configPath = {Quote(configPath)}",
            "    $configDirectory = Split-Path -Parent $configPath",
            "    [System.IO.Directory]::CreateDirectory($configDirectory) | Out-Null",
            "    $lines = if ([System.IO.File]::Exists($configPath)) { [System.IO.File]::ReadAllLines($configPath) } else { @() }",
            // Keep the existing Sunshine device state and paired certificates in their own file.
            "    $credentialPath = Join-Path $configDirectory 'piulink-control-credentials.json'",
            "    $temporary = Join-Path $configDirectory ([Guid]::NewGuid().ToString('N') + '.tmp')",
            "    try {",
            $"      [IO.File]::WriteAllText($temporary, {Quote(verifier)}, [Text.UTF8Encoding]::new($false))",
            "      if ([IO.File]::Exists($credentialPath)) { [IO.File]::Replace($temporary, $credentialPath, [System.Management.Automation.Language.NullString]::Value) }",
            "      else { [IO.File]::Move($temporary, $credentialPath) }",
            "    } finally { if ([IO.File]::Exists($temporary)) { [IO.File]::Delete($temporary) } }",
            "    $lines = @($lines | Where-Object { $_ -notmatch '^\\s*(system_tray|address_family|credentials_file)\\s*=' })",
            "    $updatedConfig = (@($lines) + 'system_tray = false' + 'address_family = both' + ('credentials_file = ' + $credentialPath)) -join [Environment]::NewLine",
            "    $updatedConfig += [Environment]::NewLine",
            "    [System.IO.File]::WriteAllText($configPath, $updatedConfig, [System.Text.UTF8Encoding]::new($false))",
            "  }",
            "  finally {",
            "    Start-Service -Name $serviceName -ErrorAction Stop",
            "  }",
            "}",
            "catch {",
            "  [System.IO.File]::WriteAllText($errorLogPath, $_.Exception.Message, [Text.UTF8Encoding]::new($false))",
            "  exit 1",
            "}");
    }
}
