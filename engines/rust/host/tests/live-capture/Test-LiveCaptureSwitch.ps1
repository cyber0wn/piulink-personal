[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $PackagedFfmpeg,
    [Parameter(Mandatory)] [string] $WorkDirectory,
    [string] $Cargo = (Join-Path $env:USERPROFILE ".cargo/bin/cargo.exe")
)

$ErrorActionPreference = "Stop"
$source = (Resolve-Path -LiteralPath $PackagedFfmpeg).Path
if ([IO.Path]::GetFileName($source) -ne "ffmpeg.exe") {
    throw "Select the packaged Windows ffmpeg.exe."
}
$root = (Resolve-Path (Join-Path $PSScriptRoot "../../../../..")).Path
$work = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($WorkDirectory)
if (Test-Path -LiteralPath $work) {
    throw "Use a new fixture directory."
}
$ffmpegDir = Join-Path $work "codecs"
$fixture = Join-Path $work "fixture"
New-Item -ItemType Directory -Path $ffmpegDir, $fixture | Out-Null
$ffmpeg = Join-Path $ffmpegDir "ffmpeg.exe"
Copy-Item -LiteralPath $source -Destination $ffmpeg
Get-ChildItem -LiteralPath (Split-Path $source) -Filter "*.dll" -File |
    ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $ffmpegDir }

$player = (Join-Path $root "engines/rust/integration/windows-player").Replace("\", "/")
@"
[package]
name = "capture-switch-fixture"
version = "0.0.0"
edition = "2021"
publish = false

[dependencies]
piulink-windows-player = { path = "$player" }

[[bin]]
name = "synthetic-capture-source"
path = "capture_source.rs"

[[bin]]
name = "capture-switch-viewer"
path = "viewer.rs"
"@ | Set-Content -LiteralPath (Join-Path $fixture "Cargo.toml") -Encoding utf8NoBOM
foreach ($file in "capture_source.rs", "viewer.rs") {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination $fixture
}
$target = Join-Path $work "fixture-target"
& $Cargo build --offline --manifest-path (Join-Path $fixture "Cargo.toml") --target-dir $target
if ($LASTEXITCODE -ne 0) { throw "Could not build the fixture processes." }
Copy-Item -LiteralPath (Join-Path $target "debug/synthetic-capture-source.exe") -Destination (Join-Path $ffmpegDir "piulink-dxgi-sdr.exe")
Copy-Item -LiteralPath (Join-Path $target "debug/capture-switch-viewer.exe") -Destination $work

$previousFfmpeg = $env:PIULINK_FFMPEG
$previousFixture = $env:PIULINK_LIVE_CAPTURE_FIXTURE_DIR
try {
    $env:PIULINK_FFMPEG = $ffmpeg
    $env:PIULINK_LIVE_CAPTURE_FIXTURE_DIR = $work
    & $Cargo test --offline --locked --manifest-path (Join-Path $root "engines/rust/host/Cargo.toml") `
        --target-dir (Join-Path $work "host-target") --bin piulink-stream-host -- `
        --ignored --exact session::live_capture_fixture::original_session_delivers_a_b_a_when_capture_outputs_change --nocapture
    if ($LASTEXITCODE -ne 0) { throw "The live capture fixture failed." }
} finally {
    $env:PIULINK_FFMPEG = $previousFfmpeg
    $env:PIULINK_LIVE_CAPTURE_FIXTURE_DIR = $previousFixture
}
