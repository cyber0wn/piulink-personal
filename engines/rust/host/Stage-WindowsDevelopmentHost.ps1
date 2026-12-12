[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$RustHost,
    [string]$RustService,
    [string]$RustDesktopCapture,
    [string]$ViGEmBusInstaller,
    [Parameter(Mandatory)][string]$Ffmpeg,
    [string]$VendorCodecsDirectory,
    [Parameter(Mandatory)][string]$Dumpbin,
    [Parameter(Mandatory)][string]$Destination,
    [string]$UsbDevicesDirectory,
    [switch]$SkipUsbDevices
)
$ErrorActionPreference = 'Stop'
$codecSource = Split-Path (Resolve-Path -LiteralPath $Ffmpeg)
$dump = (Resolve-Path -LiteralPath $Dumpbin).Path
if (Test-Path -LiteralPath $Destination) { throw 'Select a new staging directory.' }
if ($VendorCodecsDirectory) {
    $vendor = (Resolve-Path -LiteralPath $VendorCodecsDirectory).Path
    & (Join-Path $PSScriptRoot 'vendor-codecs/Test-VendorCodecs.ps1') -Directory $vendor
}

function Get-NativeImports([string]$Binary) {
    $imports = & $dump /nologo /dependents $Binary
    if ($LASTEXITCODE) { throw "Cannot inspect $Binary." }
    foreach ($line in $imports) {
        if ($line -match '^\s+([\w.+-]+\.dll)\s*$') { $Matches[1] }
    }
}

function Copy-AppLocalRuntime([string]$Directory, [string[]]$Executables) {
    $pendingRuntime = [Collections.Generic.Queue[string]]::new()
    foreach ($exe in $Executables) {
        foreach ($library in (Get-NativeImports $exe)) { $pendingRuntime.Enqueue($library) }
    }
    $seenRuntime = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    while ($pendingRuntime.Count) {
        $library = $pendingRuntime.Dequeue()
        if ($library -notmatch '^(vcruntime|msvcp|concrt|vccorlib)14[\w-]*\.dll$' -or !$seenRuntime.Add($library)) { continue }
        $source = Join-Path $codecSource $library
        if (!(Test-Path -LiteralPath $source -PathType Leaf)) { throw "Missing app-local C++ runtime $library." }
        $signer = Get-AuthenticodeSignature -LiteralPath $source
        if ($signer.Status -ne 'Valid' -or $signer.SignerCertificate.Subject -notmatch '(^|,\s*)O=Microsoft Corporation(,|$)') {
            throw "Invalid Microsoft runtime signature for $library."
        }
        Copy-Item -LiteralPath $source -Destination $Directory -Force
        foreach ($dependency in (Get-NativeImports $source)) { $pendingRuntime.Enqueue($dependency) }
    }
}
if ($ViGEmBusInstaller) {
    $installer = (Resolve-Path -LiteralPath $ViGEmBusInstaller).Path
    $expected = (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'vigembus-installer.sha256') -Raw).Trim()
    if ((Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash -ne $expected) {
        throw 'ViGEmBus installer SHA-256 does not match the pinned release.'
    }
    if ((Get-AuthenticodeSignature -LiteralPath $installer).Status -ne 'Valid') {
        throw 'ViGEmBus installer Authenticode signature could not be verified.'
    }
    $scripts = New-Item -ItemType Directory -Path (Join-Path $Destination 'scripts')
    Copy-Item -LiteralPath $installer -Destination (Join-Path $scripts.FullName 'vigembus_installer.exe')
}
$codecDir = New-Item -ItemType Directory -Path (Join-Path $Destination 'codecs')
if ($UsbDevicesDirectory) {
    $source = (Resolve-Path -LiteralPath $UsbDevicesDirectory).Path
    $notices = Join-Path $source 'licenses/piulink-usb-devices'
    if (!(Test-Path -LiteralPath (Join-Path $notices 'NOTICE.md') -PathType Leaf)) {
        throw 'The USB device runtime must include its notices in licenses/piulink-usb-devices.'
    }
    Copy-Item -LiteralPath (Join-Path $source 'piulink_usb_devices.dll') -Destination $Destination
    $licenses = New-Item -ItemType Directory -Force -Path (Join-Path $Destination 'licenses')
    Copy-Item -LiteralPath $notices -Destination $licenses.FullName -Recurse
} elseif (-not $SkipUsbDevices) {
    & (Join-Path $PSScriptRoot 'native/usb-devices/Build.ps1') -OutputDirectory $Destination
}
if ($VendorCodecsDirectory) {
    $vendorDir = New-Item -ItemType Directory -Path (Join-Path $codecDir.FullName 'vendor')
    Get-ChildItem -LiteralPath $vendor -File | Copy-Item -Destination $vendorDir.FullName
}
if (Test-Path -LiteralPath (Join-Path $codecSource 'Primary-Codecs-NOTICE.md')) {
    foreach ($name in 'primary-source.tar.xz','Primary-Codecs-NOTICE.md') {
        Copy-Item -LiteralPath (Join-Path $codecSource $name) -Destination $codecDir.FullName
    }
}
Copy-Item -LiteralPath $RustHost -Destination (Join-Path $Destination 'piulink-stream-host.exe')
if (!$RustDesktopCapture) { $RustDesktopCapture = Join-Path (Split-Path (Resolve-Path $RustHost)) 'piulink-dxgi-sdr.exe' }
Copy-Item -LiteralPath $RustDesktopCapture -Destination $codecDir.FullName
if ($RustService) {
    Copy-Item -LiteralPath $RustService -Destination (Join-Path $Destination 'piulink-stream-service.exe')
}
$engineExecutables = @($RustHost)
if ($RustService) { $engineExecutables += $RustService }
Copy-AppLocalRuntime -Directory $Destination -Executables $engineExecutables
Copy-AppLocalRuntime -Directory $codecDir.FullName -Executables @($RustDesktopCapture)
New-Item -ItemType File -Path (Join-Path $Destination 'piulink-device-access.required') | Out-Null
$pending = [Collections.Generic.Queue[string]]::new()
$seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
$pending.Enqueue('ffmpeg.exe')
$pending.Enqueue('opus.dll')
while ($pending.Count) {
    $name = $pending.Dequeue()
    if (!$seen.Add($name)) { continue }
    $source = Join-Path $codecSource $name
    Copy-Item -LiteralPath $source -Destination $codecDir.FullName
    foreach ($dll in (Get-NativeImports $source)) {
        if ($dll -match '^(api-ms-|ext-ms-)') { continue }
        if (Test-Path -LiteralPath (Join-Path $codecSource $dll) -PathType Leaf) { $pending.Enqueue($dll) }
        elseif (!(Test-Path -LiteralPath (Join-Path ([Environment]::SystemDirectory) $dll) -PathType Leaf)) {
            throw "Missing dependency $dll for $name."
        }
    }
}
$originalPath = $env:PATH
try {
    $env:PATH = [Environment]::SystemDirectory
    & (Join-Path $codecDir.FullName 'ffmpeg.exe') -hide_banner -v error -f lavfi -i color=size=128x72 -frames:v 1 -c:v libx264 -f null -
    if ($LASTEXITCODE) { throw 'Staged FFmpeg failed to encode with a system-only PATH.' }
} finally { $env:PATH = $originalPath }
if (Test-Path -LiteralPath (Join-Path $codecDir.FullName 'Primary-Codecs-NOTICE.md')) {
    & "$PSScriptRoot/primary-codecs/Test-PrimaryCodecs.ps1" -Directory $codecDir.FullName
}
Write-Output "Staged Rust Host and $($seen.Count) local codec files."
