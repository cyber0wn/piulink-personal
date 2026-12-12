using PiuLink.Host.Core.Models;

namespace PiuLink.Host.Core.Diagnostics;

public sealed class SunshineProbe
{
    public const string IndependentSunshine = "Waiting for independent Sunshine";
    private static readonly string[] PiuLinkServiceNames = ["PiuLinkStreamService"];
    private static readonly string[] LegacyServiceNames = ["SunshineService", "sunshinesvc"];
    private readonly IProcessRunner _processRunner;
    private readonly Func<string?> _executableLocator;

    public SunshineProbe(IProcessRunner processRunner, Func<string?>? executableLocator = null)
    {
        _processRunner = processRunner;
        _executableLocator = executableLocator ?? (() => ExecutableLocator.FindBundledRustHost() ?? ExecutableLocator.FindBundledSunshine());
    }

    public async Task<ComponentHealth> CheckAsync(CancellationToken cancellationToken = default)
    {
        var executable = _executableLocator();
        if (executable is null)
        {
            return new ComponentHealth("Sunshine", ComponentState.Missing, "Not installed");
        }

        var rustHost = string.Equals(Path.GetFileName(executable), "piulink-stream-host.exe", StringComparison.OrdinalIgnoreCase);
        var label = rustHost ? "PiuLink Rust Host" : "Sunshine";
        string? piulinkRunning = null;
        bool piulinkAutoStart = false;
        string? piulinkStopped = null;

        foreach (var serviceName in rustHost ? new[] { "PiuLinkRustStream" } : PiuLinkServiceNames)
        {
            var result = await _processRunner.RunAsync(
                "sc.exe",
                ["query", serviceName],
                TimeSpan.FromSeconds(5),
                cancellationToken);

            if (!result.Succeeded)
            {
                continue;
            }

            if (result.StandardOutput.Contains("RUNNING", StringComparison.OrdinalIgnoreCase))
            {
                if (rustHost)
                {
                    var service = Path.Combine(Path.GetDirectoryName(executable)!, "piulink-stream-service.exe");
                    if (File.Exists(service))
                    {
                        var conflict = await _processRunner.RunAsync(service, ["--check-sunshine-conflict"],
                            TimeSpan.FromSeconds(3), cancellationToken);
                        if (conflict.Succeeded && conflict.StandardOutput.Trim() == "blocked")
                            return new ComponentHealth(label, ComponentState.NeedsAttention, IndependentSunshine);
                    }
                }
                var configuration = await _processRunner.RunAsync(
                    "sc.exe",
                    ["qc", serviceName],
                    TimeSpan.FromSeconds(5),
                    cancellationToken);
                piulinkAutoStart = configuration.Succeeded &&
                    configuration.StandardOutput.Contains("AUTO_START", StringComparison.OrdinalIgnoreCase);
                piulinkRunning = serviceName;
                break;
            }

            piulinkStopped ??= serviceName;
        }

        string? legacyRunning = null;
        string? legacyStopped = null;
        if (!rustHost)
        {
            foreach (var serviceName in LegacyServiceNames)
            {
                var result = await _processRunner.RunAsync(
                    "sc.exe",
                    ["query", serviceName],
                    TimeSpan.FromSeconds(5),
                    cancellationToken);

                if (!result.Succeeded)
                {
                    continue;
                }

                if (result.StandardOutput.Contains("RUNNING", StringComparison.OrdinalIgnoreCase))
                {
                    legacyRunning = serviceName;
                    break;
                }

                legacyStopped ??= serviceName;
            }
        }

        if (legacyRunning is not null)
        {
            var detail = piulinkRunning is not null
                ? $"Stop or disable {legacyRunning} so {piulinkRunning} can operate without port conflicts."
                : $"PiuLink requires PiuLinkStreamService; stop or remove standalone {legacyRunning}.";
            return new ComponentHealth(
                label,
                ComponentState.NeedsAttention,
                $"Legacy {legacyRunning} service conflict",
                detail);
        }

        if (piulinkRunning is not null)
        {
            return new ComponentHealth(
                label,
                ComponentState.Ready,
                piulinkAutoStart ? "Service running · starts with Windows" : "Service running",
                piulinkAutoStart ? piulinkRunning : $"{piulinkRunning}; automatic start was not detected");
        }

        if (piulinkStopped is not null)
        {
            return new ComponentHealth(label, ComponentState.NeedsAttention, "Installed; service not running", piulinkStopped);
        }

        if (legacyStopped is not null)
        {
            return new ComponentHealth(
                label,
                ComponentState.NeedsAttention,
                "Installed; PiuLink service not found",
                $"Legacy service {legacyStopped} is present, but PiuLinkStreamService is missing.");
        }

        return new ComponentHealth(
            label,
            ComponentState.Installed,
            "Installed; Windows service not found",
            "Sunshine may be running as a user process. Service setup is recommended for unattended access.");
    }
}
