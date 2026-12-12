using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text.RegularExpressions;
using Microsoft.Win32;

namespace PiuLink.Host.Services;

internal sealed record VirtualDisplayDeviceStatus(
    bool Installed,
    bool Enabled,
    string? InstanceId,
    string DisplayName,
    uint? ProblemCode)
{
    public bool StateKnown { get; init; } = true;
}

internal sealed record VirtualDisplayActionResult(
    bool Succeeded,
    bool Cancelled,
    string Message,
    VirtualDisplayDeviceStatus Status);

/// <summary>
/// Controls only the explicitly allow-listed MikeTheTech virtual display device.
/// The UI remains unelevated; Windows displays a UAC prompt for the single
/// enable/disable operation.
/// </summary>
internal sealed partial class VirtualDisplayControlService
{
    private const string EnumRoot = @"SYSTEM\CurrentControlSet\Enum\ROOT\DISPLAY";
    private const string AllowedHardwareId = @"Root\MttVDD";
    private const uint CrSuccess = 0;
    private const uint DnStarted = 0x00000008;
    private const uint CmProbDisabled = 22;

    public VirtualDisplayDeviceStatus Inspect(string? expectedInstanceId = null)
    {
        using var displayRoot = Registry.LocalMachine.OpenSubKey(EnumRoot);
        if (displayRoot is null)
        {
            return MissingStatus();
        }

        var candidates = new List<VirtualDisplayDeviceStatus>();
        foreach (var deviceKeyName in displayRoot.GetSubKeyNames())
        {
            var instanceId = $@"ROOT\DISPLAY\{deviceKeyName}";
            if (expectedInstanceId != null && !string.Equals(instanceId, expectedInstanceId, StringComparison.OrdinalIgnoreCase)) continue;
            if (!AllowedInstanceId().IsMatch(instanceId))
            {
                continue;
            }

            using var deviceKey = displayRoot.OpenSubKey(deviceKeyName);
            if (deviceKey is null || !HasAllowedHardwareId(deviceKey))
            {
                continue;
            }

            var displayName = deviceKey.GetValue("FriendlyName") as string;
            if (string.IsNullOrWhiteSpace(displayName))
            {
                displayName = "Virtual Display Driver";
            }

            var locateResult = CM_Locate_DevNode(out var deviceNode, instanceId, 0);
            if (locateResult != CrSuccess)
            {
                candidates.Add(new(true, false, instanceId, displayName, null) { StateKnown = false });
                continue;
            }

            var statusResult = CM_Get_DevNode_Status(
                out var nodeStatus,
                out var problemCode,
                deviceNode,
                0);
            if (statusResult != CrSuccess)
            {
                candidates.Add(new(true, false, instanceId, displayName, null) { StateKnown = false });
                continue;
            }

            var enabled = problemCode != CmProbDisabled && (nodeStatus & DnStarted) != 0;
            candidates.Add(new VirtualDisplayDeviceStatus(
                true,
                enabled,
                instanceId,
                displayName,
                problemCode == 0 ? null : problemCode));
        }

        return SelectCandidate(candidates);
    }

    internal static VirtualDisplayDeviceStatus SelectCandidate(IReadOnlyList<VirtualDisplayDeviceStatus> candidates)
    {
        var present = candidates.Where(candidate => candidate.StateKnown).ToArray();
        if (present.Length > 1)
        {
            var bundled = present.FirstOrDefault(candidate =>
                string.Equals(candidate.InstanceId, VirtualDisplaySetup.InstanceId, StringComparison.OrdinalIgnoreCase));
            if (bundled is not null)
            {
                return bundled;
            }
            var enabledOnly = present.Where(candidate => candidate.Enabled).ToArray();
            if (enabledOnly.Length == 1)
            {
                return enabledOnly[0];
            }
            if (enabledOnly.Length == 0)
            {
                return present.FirstOrDefault(candidate => candidate.ProblemCode is null or CmProbDisabled)
                    ?? present[^1];
            }
            return new(true, true, null,
                "Multiple virtual display instances; choose an instance before changing driver state.", null) { StateKnown = false };
        }
        return present.FirstOrDefault() ?? candidates.FirstOrDefault() ?? MissingStatus();
    }

    internal static string[] GetConflictingVirtualDisplayAdapters() =>
        EnumerateConflictingVirtualDisplayAdapters()
            .Select(item => item.DisplayName)
            .Distinct(StringComparer.OrdinalIgnoreCase)
            .ToArray();

    private static (string InstanceId, string DisplayName)[] EnumerateConflictingVirtualDisplayAdapters()
    {
        using var displayRoot = Registry.LocalMachine.OpenSubKey(EnumRoot);
        if (displayRoot is null) return [];

        var activeConflicts = new List<(string InstanceId, string DisplayName)>();
        foreach (var deviceKeyName in displayRoot.GetSubKeyNames())
        {
            var instanceId = $@"ROOT\DISPLAY\{deviceKeyName}";
            if (!AllowedInstanceId().IsMatch(instanceId))
            {
                continue;
            }
            using var deviceKey = displayRoot.OpenSubKey(deviceKeyName);
            if (deviceKey is null || HasAllowedHardwareId(deviceKey))
            {
                continue;
            }

            if (CM_Locate_DevNode(out var deviceNode, instanceId, 0) != CrSuccess ||
                CM_Get_DevNode_Status(out var nodeStatus, out var problemCode, deviceNode, 0) != CrSuccess)
            {
                continue;
            }

            if (problemCode == CmProbDisabled || (nodeStatus & DnStarted) == 0)
            {
                continue;
            }

            var name = deviceKey.GetValue("FriendlyName") as string
                ?? deviceKey.GetValue("DeviceDesc") as string
                ?? instanceId;
            var semi = name.LastIndexOf(';');
            if (semi >= 0 && semi + 1 < name.Length)
            {
                name = name[(semi + 1)..];
            }
            activeConflicts.Add((instanceId, string.IsNullOrWhiteSpace(name) ? instanceId : name.Trim()));
        }
        return activeConflicts.ToArray();
    }

    public async Task<VirtualDisplayActionResult> SetEnabledAsync(
        bool enabled,
        CancellationToken cancellationToken = default)
    {
        var before = Inspect();
        if (!before.Installed || !before.StateKnown || string.IsNullOrWhiteSpace(before.InstanceId))
        {
            return new VirtualDisplayActionResult(
                false,
                false,
                "Install the supported virtual display driver first.",
                before);
        }

        if (before.Enabled == enabled &&
            (!enabled || DisplayTopologyService.HasAvailableVirtualTarget()))
        {
            return new VirtualDisplayActionResult(
                true,
                false,
                enabled ? "The virtual display is already active." : "The virtual display is already off.",
                before);
        }

        // Revalidate immediately before elevation. No user-controlled path or argument is accepted.
        if (!IsAllowedInstalledDevice(before.InstanceId))
        {
            return new VirtualDisplayActionResult(
                false,
                false,
                "The installed display device did not match PiuLink's safety allow-list.",
                before);
        }

        var restart = enabled && before.Enabled;
        var startInfo = CreateDeviceControlRequest(before.InstanceId, enabled, restart);

        try
        {
            using var process = Process.Start(startInfo);
            if (process is null)
            {
                return new VirtualDisplayActionResult(
                    false,
                    false,
                    "Windows could not start the driver control request.",
                    Inspect());
            }

            await process.WaitForExitAsync(cancellationToken);
            if (process.ExitCode != 0)
            {
                return new VirtualDisplayActionResult(
                    false,
                    false,
                    $"Windows returned driver control error {process.ExitCode}.",
                    Inspect());
            }
        }
        catch (Win32Exception exception) when (exception.NativeErrorCode == 1223)
        {
            return new VirtualDisplayActionResult(
                false,
                true,
                "The Windows permission prompt was cancelled.",
                Inspect());
        }

        VirtualDisplayDeviceStatus after = Inspect(before.InstanceId);
        for (var attempt = 0; attempt < 10 && after.Enabled != enabled; attempt++)
        {
            await Task.Delay(TimeSpan.FromMilliseconds(350), cancellationToken);
            after = Inspect(before.InstanceId);
        }

        var succeeded = after.StateKnown && after.Installed && after.InstanceId == before.InstanceId && after.Enabled == enabled;
        if (succeeded && enabled)
        {
            var monitorAvailable = DisplayTopologyService.HasAvailableVirtualTarget();
            for (var attempt = 0; attempt < 10 && !monitorAvailable; attempt++)
            {
                await Task.Delay(TimeSpan.FromMilliseconds(300), cancellationToken);
                monitorAvailable = DisplayTopologyService.HasAvailableVirtualTarget();
            }

            if (!monitorAvailable)
            {
                var remainingConflicts = GetConflictingVirtualDisplayAdapters();
                var message = remainingConflicts.Length > 0
                    ? $"Virtual display driver started, but Windows did not attach a monitor (conflicting virtual adapter active: {string.Join(", ", remainingConflicts)}). Disable conflicting adapters in Device Manager and retry."
                    : "Virtual display driver started, but Windows did not attach a virtual monitor. Check vdd_settings.xml or restart the driver.";
                return new VirtualDisplayActionResult(false, false, message, after);
            }
        }

        return new VirtualDisplayActionResult(
            succeeded,
            false,
            succeeded
                ? enabled
                    ? "Virtual display created. Windows can now use it as a screen."
                    : "Virtual display closed safely."
                : "Windows accepted the request, but the display state did not change.",
            after);
    }

    internal static ProcessStartInfo CreateDeviceControlRequest(string instanceId, bool enabled, bool restart)
    {
        if (!AllowedInstanceId().IsMatch(instanceId))
            throw new ArgumentException("Invalid virtual display instance id.", nameof(instanceId));

        var verb = restart ? "/restart-device" : enabled ? "/enable-device" : "/disable-device";
        return new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "pnputil.exe"))
        {
            Arguments = $"{verb} \"{instanceId}\"",
            WorkingDirectory = Environment.SystemDirectory,
            UseShellExecute = true,
            Verb = "runas",
            WindowStyle = ProcessWindowStyle.Hidden
        };
    }

    public async Task InstallFromWinGetAsync(CancellationToken cancellationToken = default)
    {
        if (Inspect().Installed) return;

        var (infPath, devconPath, settingsPath) = FindWinGetVddAssets();
        if (infPath is null)
        {
            using var identity = WindowsIdentity.GetCurrent();
            if (new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator))
                throw new InvalidOperationException("请使用普通权限运行或通过下载页安装虚拟屏驱动。");

            using var winget = Process.Start(new ProcessStartInfo(
                "winget.exe",
                "install --id=VirtualDrivers.Virtual-Display-Driver -e --version 25.7.23 --accept-package-agreements --accept-source-agreements")
            {
                UseShellExecute = false,
                CreateNoWindow = true
            }) ?? throw new InvalidOperationException("无法启动 winget 下载虚拟显示驱动。");

            await winget.WaitForExitAsync(cancellationToken);
            (infPath, devconPath, settingsPath) = FindWinGetVddAssets();
            if (infPath is null)
                throw new InvalidOperationException("WinGet 未能获取到 MttVDD.inf 驱动文件，请通过官方驱动页手动安装。");
        }

        const string defaultVddDir = @"C:\VirtualDisplayDriver";
        var targetSettings = Path.Combine(defaultVddDir, "vdd_settings.xml");
        if (!File.Exists(targetSettings) && settingsPath is not null && File.Exists(settingsPath))
        {
            try
            {
                Directory.CreateDirectory(defaultVddDir);
                File.Copy(settingsPath, targetSettings, overwrite: false);
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { }
        }
        var installer = CreateVerifiedDriverInstaller(infPath, devconPath);
        try
        {
            using var install = Process.Start(installer) ?? throw new InvalidOperationException("无法启动 Windows 驱动安装程序。");

            await install.WaitForExitAsync(cancellationToken);
            if (install.ExitCode is not (0 or 3010))
                throw new InvalidOperationException($"虚拟显示驱动安装失败（退出码 {install.ExitCode}）。");
        }
        catch (Win32Exception exception) when (exception.NativeErrorCode == 1223)
        {
            throw new InvalidOperationException("已取消管理员授权，未安装虚拟显示驱动。", exception);
        }

        for (var attempt = 0; attempt < 15 && !Inspect().Installed; attempt++)
        {
            await Task.Delay(TimeSpan.FromMilliseconds(300), cancellationToken);
        }

        if (!Inspect().Installed)
            throw new InvalidOperationException("驱动安装命令已执行，但 Windows 尚未检测到虚拟显示设备，请重启电脑或检查设备管理器。");
    }

    // WinGet 25.7.23. All files are reviewed as one package before the device installer starts.
    internal static ProcessStartInfo CreateVerifiedDriverInstaller(string infPath, string? devconPath)
    {
        var directory = Path.GetDirectoryName(infPath) ?? throw new InvalidDataException("Missing driver directory.");
        if (devconPath is null) throw new InvalidDataException("WinGet 驱动包缺少经验证的设备安装程序。");
        var arm = RuntimeInformation.OSArchitecture == Architecture.Arm64;
        var payload = new (string Path, string Name, string Hash)[]
        {
            (devconPath, "devcon.exe", "77E87E7C4E23D6B9A4F5D86D15ED9EC61A16A242FB299C390AF6F179225BFA05"),
            (infPath, "MttVDD.inf", arm ? "A8B8D1C939EE49BB44B4CC3EF9A820B9943B1DBFA456D5B6880B6F106B51011B" : "550D211FE481E74DFE3F9D724ED78BE48B3A9113405965D683D9373E8D672F5D"),
            (Path.Combine(directory, "MttVDD.dll"), "MttVDD.dll", arm ? "9BD5429A71F2103309B291C18D97DAA5E2D8E1A35794F375AE718F1F1EB27C4F" : "C9CA837F57A98FBD43BC416A7F535A95843626E7759EAF85CF0CD7CE334DBB05"),
            (Path.Combine(directory, "mttvdd.cat"), "mttvdd.cat", arm ? "9E62DD01DE5D80773819E6C92C76DACB175B4632E0D551026975DA5F815B5A97" : "08A0093FC9B2E32B287A6F8A77CA4DE0A31830D29FC33D2B13A918DC859468F6")
        };
        static string Literal(string value) => "'" + value.Replace("'", "''") + "'";
        var script = new System.Text.StringBuilder();
        script.AppendLine("$ErrorActionPreference = 'Stop'");
        script.AppendLine("$system = [Environment]::SystemDirectory");
        script.AppendLine("$stage = [IO.Path]::Combine($system, 'PiuLink-VDD-' + [Guid]::NewGuid().ToString('N'))");
        script.AppendLine("[void][IO.Directory]::CreateDirectory($stage)");
        script.AppendLine("try {");
        foreach (var file in payload)
        {
            using var input = File.OpenRead(file.Path);
            var actual = Convert.ToHexString(System.Security.Cryptography.SHA256.HashData(input));
            if (!string.Equals(actual, file.Hash, StringComparison.Ordinal))
                throw new InvalidDataException("WinGet 驱动文件与 PiuLink 已验证的 25.7.23 版本不匹配，请使用官方签名安装包。");
            script.AppendLine($"  $target = [IO.Path]::Combine($stage, '{file.Name}')");
            script.AppendLine($"  [IO.File]::Copy({Literal(Path.GetFullPath(file.Path))}, $target, $false)");
            script.AppendLine("  $hash = [Security.Cryptography.SHA256]::Create()");
            script.AppendLine("  $stream = [IO.File]::OpenRead($target)");
            script.AppendLine("  try { $actual = [BitConverter]::ToString($hash.ComputeHash($stream)).Replace('-', '') } finally { $stream.Dispose(); $hash.Dispose() }");
            script.AppendLine($"  if ($actual -ne '{file.Hash}') {{ throw 'Driver package changed' }}");
        }
        script.AppendLine("  [Environment]::CurrentDirectory = $system");
        script.AppendLine("  & ([IO.Path]::Combine($stage, 'devcon.exe')) install ([IO.Path]::Combine($stage, 'MttVDD.inf')) 'Root\\MttVDD'");
        script.AppendLine("  $result = if ($LASTEXITCODE -eq 1) { 3010 } else { $LASTEXITCODE }");
        script.AppendLine("} finally {");
        script.AppendLine("  foreach ($name in 'devcon.exe','MttVDD.inf','MttVDD.dll','mttvdd.cat') { [IO.File]::Delete([IO.Path]::Combine($stage, $name)) }");
        script.AppendLine("  [IO.Directory]::Delete($stage, $false)");
        script.AppendLine("}");
        script.AppendLine("exit $result");
        var encoded = Convert.ToBase64String(System.Text.Encoding.Unicode.GetBytes(script.ToString()));
        return new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, @"WindowsPowerShell\v1.0\powershell.exe"))
        {
            Arguments = "-NoProfile -NonInteractive -EncodedCommand " + encoded,
            UseShellExecute = true,
            Verb = "runas",
            WorkingDirectory = Environment.SystemDirectory,
            WindowStyle = ProcessWindowStyle.Hidden
        };
    }

    private static (string? InfPath, string? DevconPath, string? SettingsPath) FindWinGetVddAssets()
    {
        var packagesRoot = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "Microsoft", "WinGet", "Packages");
        if (!Directory.Exists(packagesRoot)) return (null, null, null);

        var archFolder = RuntimeInformation.OSArchitecture == Architecture.Arm64 ? "ARM64" : "x86";
        foreach (var packageDir in Directory.EnumerateDirectories(packagesRoot, "VirtualDrivers.Virtual-Display-Driver*"))
        {
            var preferredInf = Path.Combine(packageDir, "SignedDrivers", archFolder, "VDD", "MttVDD.inf");
            if (!File.Exists(preferredInf)) continue;
            var infPath = preferredInf;

            var preferredDevcon = Path.Combine(packageDir, "Dependencies", "devcon.exe");
            var devconPath = File.Exists(preferredDevcon) ? preferredDevcon : null;

            var depSettings = Path.Combine(packageDir, "Dependencies", "vdd_settings.xml");
            var infDirSettings = Path.Combine(Path.GetDirectoryName(infPath)!, "vdd_settings.xml");
            var settingsPath = File.Exists(depSettings) ? depSettings
                : File.Exists(infDirSettings) ? infDirSettings : null;

            return (infPath, devconPath, settingsPath);
        }

        return (null, null, null);
    }

    // The supported driver's SETDISPLAYCOUNT command reloads its adapter. Keep
    // that operation off a captured virtual display and verify a new Windows target.
    internal (int? Count, string Status) GetCreationCapability(DisplayTopologyService.SessionOutput[] outputs)
    {
        var device = Inspect();
        if (!device.Installed) return (null, "driver_required");
        if (!device.Enabled || !device.StateKnown) return (null, "enable_driver");
        if (!outputs.Any(o => o.Active && o.Capture && !o.Virtual)) return (null, "physical_capture_required");
        try
        {
            using var key = Registry.LocalMachine.OpenSubKey(@"SOFTWARE\MikeTheTech\VirtualDisplayDriver");
            var directory = key?.GetValue("VDDPATH") as string ?? @"C:\VirtualDisplayDriver";
            var document = System.Xml.Linq.XDocument.Load(Path.Combine(directory, "vdd_settings.xml"));
            var count = (int?)document.Root?.Element("monitors")?.Element("count");
            if (count is null or < 0) return (null, "driver_unavailable");
            if (count >= 16) return (null, "limit_reached");
            return (count, "available");
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or System.Xml.XmlException or FormatException or OverflowException)
        {
            return (null, "driver_unavailable");
        }
    }

    internal async Task CreateOutputAsync(string captureKey, int expectedCount, CancellationToken token)
    {
        var before = DisplayTopologyService.SessionOutputs(captureKey);
        var capability = GetCreationCapability(before);
        if (capability.Count != expectedCount) throw new InvalidOperationException("outputs_changed");
        await using var pipe = new System.IO.Pipes.NamedPipeClientStream(".", "MTTVirtualDisplayPipe",
            System.IO.Pipes.PipeDirection.InOut, System.IO.Pipes.PipeOptions.Asynchronous);
        await pipe.ConnectAsync(1500, token);
        if (GetCreationCapability(DisplayTopologyService.SessionOutputs(captureKey)).Count != expectedCount)
            throw new InvalidOperationException("outputs_changed");
        var command = System.Text.Encoding.Unicode.GetBytes(FormattableString.Invariant($"SETDISPLAYCOUNT {expectedCount + 1}"));
        await pipe.WriteAsync(command, token);
        await pipe.FlushAsync(token);
        pipe.Close();
        var previousVirtual = before.Where(o => o.Virtual).Select(o => o.Key).ToHashSet();
        for (var attempt = 0; attempt < 36; attempt++)
        {
            await Task.Delay(250, token);
            var after = DisplayTopologyService.SessionOutputs(captureKey);
            if (after.Any(o => o.Active && o.Capture) &&
                after.Count(o => o.Virtual) > previousVirtual.Count &&
                previousVirtual.IsSubsetOf(after.Where(o => o.Virtual).Select(o => o.Key))) return;
        }
        throw new InvalidOperationException("creation_unconfirmed");
    }

    internal static bool UpgradeVddSettingsXml()
    {
        try
        {
            using var key = Registry.LocalMachine.OpenSubKey(@"SOFTWARE\MikeTheTech\VirtualDisplayDriver");
            var directory = key?.GetValue("VDDPATH") as string ?? @"C:\VirtualDisplayDriver";
            if (!IsBundledAdapter()) return false;
            using var devices = Registry.LocalMachine.OpenSubKey(EnumRoot);
            if (devices is null) return false;
            var adapters = new List<string>();
            foreach (var name in devices.GetSubKeyNames())
            {
                using var device = devices.OpenSubKey(name);
                if (device != null && HasAllowedHardwareId(device)) adapters.Add($@"ROOT\DISPLAY\{name}");
            }
            if (!OwnsSharedDriverSettings(adapters)) return false;

            var xmlPath = Path.Combine(directory, "vdd_settings.xml");
            if (!File.Exists(xmlPath))
            {
                var packaged = Path.Combine(AppContext.BaseDirectory, "drivers", "display", "vdd_settings.xml");
                if (!File.Exists(packaged)) return false;
                Directory.CreateDirectory(directory);
                File.Copy(packaged, xmlPath, overwrite: false);
            }
            return UpgradeVddSettingsFile(xmlPath);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            return false;
        }
    }

    internal static bool OwnsSharedDriverSettings(IReadOnlyList<string> adapters) =>
        adapters.Count == 1 && string.Equals(adapters[0], VirtualDisplaySetup.InstanceId, StringComparison.OrdinalIgnoreCase);

    internal static bool UpgradeVddSettingsFile(string xmlPath)
    {
        try
        {
            if (!File.Exists(xmlPath)) return false;

            var rawBytes = File.ReadAllBytes(xmlPath);
            using var source = new MemoryStream(rawBytes, writable: false);
            var document = System.Xml.Linq.XDocument.Load(source);
            var root = document.Root;
            if (root is null) return false;
            var customEdid = (string?)root.Element("options")?.Element("CustomEdid");
            if (string.Equals(customEdid?.Trim(), "true", StringComparison.OrdinalIgnoreCase))
                return false;

            var changed = false;
            if (rawBytes.Length >= 3 && rawBytes[0] == 0xEF && rawBytes[1] == 0xBB && rawBytes[2] == 0xBF)
                changed = true;

            const int maxSafeTargetModes = 80;
            var resolutions = root.Element("resolutions");
            var configuredResolutions = resolutions?.Elements("resolution").Count() ?? 0;
            var rateCount = 0;
            var global = root.Element("global");
            if (global != null)
            {
                var existingRates = global.Elements("g_refresh_rate")
                    .Select(e => int.TryParse(e.Value.Trim(), out var hz) ? hz : -1)
                    .Where(hz => hz > 0)
                    .ToHashSet();
                foreach (var hz in new[] { 60, 90, 120, 144 })
                {
                    if ((long)configuredResolutions * (existingRates.Count + 2) <= maxSafeTargetModes && existingRates.Add(hz))
                    {
                        global.Add(new System.Xml.Linq.XElement("g_refresh_rate", hz));
                        changed = true;
                    }
                }
                rateCount = existingRates.Count;
            }

            if (resolutions != null)
            {
                (int Width, int Height)[] safeCurated =
                [
                    (1280, 720), (1920, 1080), (2560, 1440), (3840, 2160),
                    (1920, 1200), (2560, 1600), (2880, 1800),
                    (2160, 1440), (2048, 1536), (3440, 1440),
                    (2880, 1920), (3408, 2272), (2732, 2048), (1366, 768), (800, 600)
                ];

                // MttVDD's IddCxMonitorArrival buffer rejects > ~90 target modes with STATUS_NOT_SUPPORTED (0xC00000BB).
                var maxResolutions = maxSafeTargetModes / (1 + rateCount);

                var existingPairs = resolutions.Elements("resolution")
                    .Select(r => (
                        W: int.TryParse(r.Element("width")?.Value.Trim(), out var w) ? w : 0,
                        H: int.TryParse(r.Element("height")?.Value.Trim(), out var h) ? h : 0))
                    .Where(p => p.W > 0 && p.H > 0)
                    .ToHashSet();

                foreach (var (w, h) in safeCurated)
                {
                    if (configuredResolutions >= maxResolutions) break;
                    if (existingPairs.Add((w, h)))
                    {
                        configuredResolutions++;
                        resolutions.Add(new System.Xml.Linq.XElement("resolution",
                            new System.Xml.Linq.XElement("width", w),
                            new System.Xml.Linq.XElement("height", h),
                            new System.Xml.Linq.XElement("refresh_rate", 30)));
                        changed = true;
                    }
                }
            }

            if (!changed) return false;

            var tempPath = xmlPath + "." + Guid.NewGuid().ToString("N") + ".tmp";
            try
            {
                using (var fs = new FileStream(tempPath, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                using (var writer = new StreamWriter(fs, new System.Text.UTF8Encoding(encoderShouldEmitUTF8Identifier: false)))
                    document.Save(writer);
                if (!File.ReadAllBytes(xmlPath).AsSpan().SequenceEqual(rawBytes)) return false;
                File.Move(tempPath, xmlPath, overwrite: true);
                return true;
            }
            finally { File.Delete(tempPath); }
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or System.Xml.XmlException)
        {
            return false;
        }
    }

    internal static Task<bool> EnsureCuratedSettingsAsync(CancellationToken token = default)
    {
        token.ThrowIfCancellationRequested();
        return Task.FromResult(UpgradeVddSettingsXml());
    }

    private static bool IsAllowedInstalledDevice(string instanceId)
    {
        if (!AllowedInstanceId().IsMatch(instanceId))
        {
            return false;
        }

        var keyName = instanceId[(instanceId.LastIndexOf('\\') + 1)..];
        using var deviceKey = Registry.LocalMachine.OpenSubKey($@"{EnumRoot}\{keyName}");
        return deviceKey is not null && HasAllowedHardwareId(deviceKey);
    }

    internal static bool HasBundledAdapterHardwareId()
    {
        using var device = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Enum\" + VirtualDisplaySetup.InstanceId);
        return device is not null && HasAllowedHardwareId(device);
    }

    internal static bool IsBundledAdapter()
    {
        using var device = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Enum\" + VirtualDisplaySetup.InstanceId);
        return device is not null && HasAllowedHardwareId(device) &&
            string.Equals(device.GetValue("FriendlyName") as string, VirtualDisplaySetup.Name, StringComparison.Ordinal);
    }

    private static bool HasAllowedHardwareId(RegistryKey deviceKey)
    {
        var value = deviceKey.GetValue("HardwareID");
        var hardwareIds = value switch
        {
            string one => new[] { one },
            string[] many => many,
            _ => Array.Empty<string>()
        };

        return hardwareIds.Any(id =>
            string.Equals(id, AllowedHardwareId, StringComparison.OrdinalIgnoreCase));
    }

    private static VirtualDisplayDeviceStatus MissingStatus() =>
        new(false, false, null, "Virtual Display Driver", null);

    [GeneratedRegex(@"^ROOT\\DISPLAY\\(?:[0-9A-F]{4}|PIULINK)$", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex AllowedInstanceId();

    [DllImport("cfgmgr32.dll", CharSet = CharSet.Unicode)]
    private static extern uint CM_Locate_DevNode(
        out uint deviceInstance,
        string deviceId,
        uint flags);

    [DllImport("cfgmgr32.dll")]
    private static extern uint CM_Get_DevNode_Status(
        out uint status,
        out uint problemNumber,
        uint deviceInstance,
        uint flags);
}
