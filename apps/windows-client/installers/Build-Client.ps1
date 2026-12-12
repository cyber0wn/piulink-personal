[CmdletBinding()]
param(
    [ValidateSet('Debug', 'Release')]
    [string]$Configuration = 'Release',
    [ValidateSet('win-x64', 'win-arm64', 'win-x86')]
    [string]$Runtime = 'win-x64',
    [string]$OutputDirectory,
    [switch]$SkipArchive
)

$ErrorActionPreference = 'Stop'
$clientRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$repoRoot = [IO.Path]::GetFullPath((Join-Path $clientRoot '..\..'))
if (!$OutputDirectory) {
    $OutputDirectory = Join-Path $repoRoot "artifacts\windows-client\$Runtime"
}
$resolvedOutput = [IO.Path]::GetFullPath($OutputDirectory)
$resolvedRepo = $repoRoot.TrimEnd('\') + '\'
if (!$resolvedOutput.StartsWith($resolvedRepo, [StringComparison]::OrdinalIgnoreCase)) {
    throw "Output directory must remain inside the PiuLink repository: $resolvedOutput"
}

$rustTarget = switch ($Runtime) {
    'win-x64' { 'x86_64-pc-windows-msvc' }
    'win-arm64' { 'aarch64-pc-windows-msvc' }
    'win-x86' { 'i686-pc-windows-msvc' }
}
$cargo = (Get-Command cargo -ErrorAction SilentlyContinue).Source
if (!$cargo) { $cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe' }
$rustStage = if (-not [string]::IsNullOrWhiteSpace($env:PIULINK_RUST_CACHE_ROOT)) {
    Join-Path $env:PIULINK_RUST_CACHE_ROOT 'windows-client'
} elseif (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    $env:CARGO_TARGET_DIR
} else {
    Join-Path $repoRoot 'artifacts\windows-rust-shell-target'
}
$controller = Join-Path $clientRoot 'rust-client'
$player = Join-Path $repoRoot 'engines\rust\integration\windows-player'
$artifacts = [ordered]@{
    'piulink-windows-client.exe' = 'PiuLink.Client.Rust.exe'
    'piulink.exe' = 'piulink.exe'
    'piulink-stream-rust.exe' = 'PiuLink-Stream-Rust.exe'
}
$cargoProfile = $Configuration.ToLowerInvariant()
foreach ($project in $controller, $player) {
    $manifest = Join-Path $project 'Cargo.toml'
    $cargoArguments = @('--config', "target.$rustTarget.rustflags=['-C','target-feature=+crt-static']",
                        'build', '--locked', '--manifest-path', $manifest, '--target', $rustTarget,
                        '--target-dir', $rustStage)
    if ($Configuration -eq 'Release') { $cargoArguments += '--release' }
    & $cargo @cargoArguments
    if ($LASTEXITCODE) { throw "PiuLink Rust build failed for $manifest (exit code $LASTEXITCODE)." }
}

if (Test-Path -LiteralPath $resolvedOutput) {
    for ($node = $resolvedOutput; $node.StartsWith($resolvedRepo, [StringComparison]::OrdinalIgnoreCase); $node = [IO.Path]::GetDirectoryName($node)) {
        if ((Get-Item -LiteralPath $node -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "The client output contains a redirected path: $node"
        }
    }
    Remove-Item -LiteralPath $resolvedOutput -Recurse -Force
}
New-Item -ItemType Directory -Path $resolvedOutput | Out-Null
foreach ($artifact in $artifacts.GetEnumerator()) {
    $built = Join-Path $rustStage "$rustTarget\$cargoProfile\$($artifact.Key)"
    Copy-Item -LiteralPath $built -Destination (Join-Path $resolvedOutput $artifact.Value)
}
Copy-Item -LiteralPath (Join-Path $repoRoot 'assets\brand\exports\windows\piulink-host.ico') `
    -Destination (Join-Path $resolvedOutput 'PiuLink.ico')
Copy-Item -LiteralPath (Join-Path $repoRoot 'LICENSE.md') -Destination $resolvedOutput
Write-Output "PiuLink Rust Client $Configuration build published to $resolvedOutput"

if (!$SkipArchive) {
    $clientVersion = (Get-Content -LiteralPath (Join-Path $controller 'installer-version.txt') -Raw).Trim()
    $archivePath = Join-Path (Split-Path -Parent $resolvedOutput) "PiuLink.Client-$clientVersion-$Runtime.zip"
    Compress-Archive -Path (Join-Path $resolvedOutput '*') -DestinationPath $archivePath -CompressionLevel Optimal -Force
    Write-Output "Portable archive created at $archivePath"
}
