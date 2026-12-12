#Requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Baseline', 'Upgraded', 'Rebooted')][string]$Phase,
    [Parameter(Mandatory)][string]$StatePath,
    [string]$SuiteCheckDirectory,
    [ValidateRange(1, 65535)][int]$ServerInfoPort = 47989
)
$ErrorActionPreference = 'Stop'
$stateFile = [IO.Path]::GetFullPath($StatePath)
$programRoot = Join-Path $env:ProgramFiles 'ATIPiu Labs'
$rustProfile = Join-Path $env:LOCALAPPDATA 'PiuLink/RustHost'
$qtSettings = 'HKCU:/Software/Moonlight Game Streaming Project/Moonlight'

function Get-JsonDigest($Value) {
    $json = ConvertTo-Json -InputObject $Value -Depth 10 -Compress
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($json)))
}

function Get-ExecutableDigests($HostRoot, $ClientRoot) {
    $paths = [ordered]@{
        RustHost = (Join-Path $HostRoot 'engine/piulink-stream-host.exe')
        RustService = (Join-Path $HostRoot 'engine/piulink-stream-service.exe')
        CaptureHelper = (Join-Path $HostRoot 'engine/codecs/piulink-dxgi-sdr.exe')
    }
    if (Test-Path -LiteralPath (Join-Path $ClientRoot 'PiuLink-Stream-Rust.exe') -PathType Leaf) {
        $paths.NativeController = Join-Path $ClientRoot 'PiuLink.Client.Rust.exe'
        $paths.NativeReceiver = Join-Path $ClientRoot 'PiuLink-Stream-Rust.exe'
        $paths.NativeClientCli = Join-Path $ClientRoot 'piulink.exe'
    } else {
        $paths.QtReceiver = Join-Path $ClientRoot 'moonlight-qt/PiuLink-Stream.exe'
    }
    $digests = [ordered]@{}
    foreach ($item in $paths.GetEnumerator()) {
        $digests[$item.Key] = (Get-FileHash -LiteralPath $item.Value).Hash
    }
    $digests
}

function Get-InstalledProducts {
    $names = 'PiuLink Windows', 'PiuLink Host', 'PiuLink Client'
    $keys = @(
        'HKLM:/Software/Microsoft/Windows/CurrentVersion/Uninstall/*',
        'HKLM:/Software/WOW6432Node/Microsoft/Windows/CurrentVersion/Uninstall/*'
    )
    $matches = @(Get-ItemProperty $keys -ErrorAction SilentlyContinue |
        Where-Object { $_.DisplayName -in $names })
    $products = [ordered]@{}
    foreach ($name in $names) {
        $entries = @($matches | Where-Object DisplayName -eq $name)
        if ($entries.Count -ne 1) { throw "Expected one installed $name entry, found $($entries.Count)." }
        $products[$name] = $entries[0].DisplayVersion
    }
    $products
}

function Get-PairingFingerprints {
    $result = [ordered]@{}
    foreach ($name in 'state.json', 'host.pem', 'host-key.pem', 'apps.json') {
        $result[$name] = (Get-FileHash -LiteralPath (Join-Path $rustProfile $name)).Hash
    }
    # The Rust Host can use built-in defaults. A machine used only as a Host
    # may also have no saved Windows Client identity or destinations yet.
    $config = Join-Path $rustProfile 'sunshine.conf'
    $result['sunshine.conf'] = if (Test-Path -LiteralPath $config) { (Get-FileHash -LiteralPath $config).Hash }
    if (Test-Path -LiteralPath $qtSettings) {
        $settings = Get-Item -LiteralPath $qtSettings
        $client = [ordered]@{ certificate = $settings.GetValue('certificate'); key = $settings.GetValue('key') }
        if ([bool]$client.certificate -ne [bool]$client.key) { throw 'Incomplete Windows client identity.' }
        foreach ($entry in @(Get-ChildItem -LiteralPath "$qtSettings/hosts" -ErrorAction SilentlyContinue | Sort-Object PSChildName)) {
            $values = [ordered]@{}
            foreach ($item in ($entry.GetValueNames() | Sort-Object)) { $values[$item] = $entry.GetValue($item) }
            $client[$entry.PSChildName] = $values
        }
        $result.QtPairings = Get-JsonDigest $client
    } else { $result.QtPairings = $null }
    $hostsFile = "$env:LOCALAPPDATA/ATIPiu Labs/PiuLink Client/hosts.json"
    # First launch materializes an empty list on a Host-only installation.
    $result.SavedHosts = $null
    if (Test-Path -LiteralPath $hostsFile) {
        $contents = Get-Content -LiteralPath $hostsFile -Raw
        if ($contents -notmatch '^\s*\[\s*\]\s*$') { $result.SavedHosts = (Get-FileHash -LiteralPath $hostsFile).Hash }
    }
    $result
}

function Get-LocalState {
    [xml]$info = (Invoke-WebRequest -Uri "http://127.0.0.1:$ServerInfoPort/serverinfo" -TimeoutSec 5).Content
    if ($info.root.state -ne 'SUNSHINE_SERVER_FREE' -or $info.root.currentgame -ne '0') { throw 'Host is not idle.' }
    if (Test-Path -LiteralPath "$env:LOCALAPPDATA/PiuLink/DisplayRecovery/transaction.json") {
        throw 'A display recovery transaction is still pending.'
    }
    if (Get-Service -Name SunshineService -ErrorAction SilentlyContinue) { throw 'SunshineService is still registered.' }
    $hostRoot = Join-Path $programRoot 'PiuLink Host'
    $clientRoot = Join-Path $programRoot 'PiuLink Client'
    $engineRoot = Join-Path $hostRoot 'engine'
    $legacyFiles = 'sunshine.exe', 'PiuLink.Engine.exe', 'piulink_nvenc_rate.dll',
        'tools/sunshinesvc.exe', 'tools/PiuLink.Engine.Service.exe'
    foreach ($name in $legacyFiles) {
        if (Test-Path -LiteralPath (Join-Path $engineRoot $name)) { throw "Legacy engine file still installed: $name." }
    }
    $service = Get-CimInstance Win32_Service -Filter "Name='PiuLinkRustStream'"
    if ($null -eq $service -or $service.State -ne 'Running' -or $service.StartMode -ne 'Auto') {
        throw 'The Rust service must be running with automatic startup.'
    }
    $worker = @(Get-CimInstance Win32_Process -Filter "Name='piulink-stream-host.exe'" |
        Where-Object { $_.ExecutablePath -eq (Join-Path $hostRoot 'engine/piulink-stream-host.exe') })
    if ($worker.Count -ne 1 -or $worker[0].ParentProcessId -ne $service.ProcessId) {
        throw 'Expected one installed worker started by the Rust service.'
    }
    $boot = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToUniversalTime()
    $id = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $machine = (Get-ItemProperty -LiteralPath 'HKLM:/Software/Microsoft/Cryptography' -Name MachineGuid).MachineGuid
    [ordered]@{
        ComputerUser = Get-JsonDigest @($machine, $id)
        Boot = $boot.ToString('o')
        BootUtcTicks = $boot.Ticks
        Products = Get-InstalledProducts
        Executables = Get-ExecutableDigests $hostRoot $clientRoot
        Fingerprints = Get-PairingFingerprints
        PairedDevices = (Get-Content -Raw -LiteralPath (Join-Path $rustProfile 'state.json') | ConvertFrom-Json).root.named_devices.Count
    }
}

function Confirm-Matches($Actual, $Expected, $Label) {
    foreach ($key in $Expected.Keys) {
        if ($Actual[$key] -cne $Expected[$key]) { throw "$Label mismatch for $key." }
    }
}

function ConvertTo-ProductVersion([string]$Value) {
    $version = [version]$Value
    # MSI displays three components for products whose file version ends in zero.
    [version]::new($version.Major, $version.Minor, $version.Build, [Math]::Max(0, $version.Revision))
}

$snapshot = Get-LocalState
if ($Phase -eq 'Baseline') {
    if (Test-Path -LiteralPath $stateFile) { throw 'Select a new baseline state file.' }
    if (!$SuiteCheckDirectory) { throw 'Baseline needs the output directory from Test-WindowsSuite.ps1.' }
    $layout = (Resolve-Path -LiteralPath $SuiteCheckDirectory).Path
    [xml]$manifest = Get-Content -Raw -LiteralPath (Join-Path $layout 'ba/manifest.xml')
    [xml]$bundlePackages = Get-Content -Raw -LiteralPath (Join-Path $layout 'ba/BootstrapperApplicationData.xml')
    $suite = $manifest.SelectSingleNode("//*[local-name()='Registration']").Version
    $hostRoot = Join-Path $layout 'bundle-Host/PFiles64/ATIPiu Labs/PiuLink Host'
    $clientRoot = Join-Path $layout 'bundle-Client/PFiles64/ATIPiu Labs/PiuLink Client'
    $expectedProducts = [ordered]@{
        'PiuLink Windows' = $suite
        'PiuLink Host' = $bundlePackages.SelectSingleNode("//*[local-name()='WixPackageProperties' and @Package='Host']").Version
        'PiuLink Client' = $bundlePackages.SelectSingleNode("//*[local-name()='WixPackageProperties' and @Package='Client']").Version
    }
    if ([version]$expectedProducts['PiuLink Windows'] -le [version]$snapshot.Products['PiuLink Windows']) {
        throw 'The candidate suite does not upgrade the installed suite.'
    }
    $evidence = [ordered]@{
        Schema = 1
        Baseline = $snapshot
        ExpectedProducts = $expectedProducts
        ExpectedExecutables = Get-ExecutableDigests $hostRoot $clientRoot
    }
} else {
    $evidence = Get-Content -Raw -LiteralPath $stateFile | ConvertFrom-Json -AsHashtable
    if ($evidence.Schema -ne 1 -or $evidence.Baseline.ComputerUser -ne $snapshot.ComputerUser) {
        throw 'The baseline belongs to a different machine, Windows account or schema.'
    }
    if ([version]$evidence.ExpectedProducts['PiuLink Windows'] -le [version]$evidence.Baseline.Products['PiuLink Windows']) {
        throw 'The recorded candidate does not upgrade the baseline suite.'
    }
    foreach ($key in $evidence.ExpectedProducts.Keys) {
        $actual = $snapshot.Products[$key]
        $expected = $evidence.ExpectedProducts[$key]
        if ((ConvertTo-ProductVersion $actual) -ne (ConvertTo-ProductVersion $expected)) {
            throw "Installed version mismatch for $key. Expected $expected, observed $actual."
        }
    }
    Confirm-Matches $snapshot.Executables $evidence.ExpectedExecutables 'Installed executable'
    Confirm-Matches $snapshot.Fingerprints $evidence.Baseline.Fingerprints 'Pairing or profile fingerprint'
    if ($snapshot.PairedDevices -ne $evidence.Baseline.PairedDevices) { throw 'The pairing count changed.' }
    if ($Phase -eq 'Rebooted') {
        if (!$evidence.Upgraded.BootUtcTicks -or $snapshot.BootUtcTicks -le $evidence.Upgraded.BootUtcTicks) {
            throw 'Capture the installed upgrade phase and then verify after a new Windows boot.'
        }
    } elseif ($evidence.Upgraded) {
        throw 'This evidence already contains a successful upgrade phase.'
    }
    $evidence[$Phase] = $snapshot
}

$temporary = Join-Path (Split-Path $stateFile -Parent) ('.upgrade-' + [guid]::NewGuid() + '.tmp')
try {
    $evidence | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $temporary -Encoding utf8
    [IO.File]::Move($temporary, $stateFile, $Phase -ne 'Baseline')
} finally {
    if (Test-Path -LiteralPath $temporary) { Remove-Item -LiteralPath $temporary }
}

[pscustomobject]@{
    Phase = $Phase
    InstalledSuite = $snapshot.Products['PiuLink Windows']
    CandidateSuite = $evidence.ExpectedProducts['PiuLink Windows']
    PairedDevices = $snapshot.PairedDevices
    WindowsBoot = $snapshot.Boot
    State = $stateFile
} | ConvertTo-Json -Compress
