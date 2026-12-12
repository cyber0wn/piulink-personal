[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutputDirectory,
    [ValidateSet('win-x64','win-x86','win-arm64')][string]$Runtime = 'win-x64'
)

$ErrorActionPreference = 'Stop'
$rustTarget = @{
    'win-x64' = 'x86_64-pc-windows-msvc'
    'win-x86' = 'i686-pc-windows-msvc'
    'win-arm64' = 'aarch64-pc-windows-msvc'
}[$Runtime]
$vcArchitecture = @{ 'win-x64' = 'amd64'; 'win-x86' = 'amd64_x86'; 'win-arm64' = 'amd64_arm64' }[$Runtime]
$cargoPath = (Get-Command cargo.exe -ErrorAction SilentlyContinue).Source
if (!$cargoPath) { $cargoPath = Join-Path $env:USERPROFILE '.cargo/bin/cargo.exe' }
if (!(Test-Path -LiteralPath $cargoPath)) { throw 'Rust Cargo is required to build Windows file transfer.' }
$repoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../../..'))
$targetDirectory = if (-not [string]::IsNullOrWhiteSpace($env:PIULINK_RUST_CACHE_ROOT)) {
    Join-Path $env:PIULINK_RUST_CACHE_ROOT 'file-transfer'
} elseif (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    $env:CARGO_TARGET_DIR
} else {
    Join-Path $repoRoot 'artifacts/windows-file-transfer-native'
}
$manifest = Join-Path $PSScriptRoot 'Cargo.toml'
$vcvars = 'C:\BuildTools\VC\Auxiliary\Build\vcvarsall.bat'
if (!(Test-Path -LiteralPath $vcvars)) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    if (Test-Path -LiteralPath $vswhere) {
        $studio = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($studio) { $vcvars = Join-Path $studio 'VC/Auxiliary/Build/vcvarsall.bat' }
    }
}
if (!(Test-Path -LiteralPath $vcvars)) { throw 'Visual Studio C++ Build Tools are required to link Windows file transfer.' }
$linkConfig = "target.$rustTarget.rustflags=['-C','target-feature=+crt-static']"
$buildLine = 'call "{0}" {1} >nul && "{2}" --config "{3}" build --release --locked --target "{4}" --manifest-path "{5}" --target-dir "{6}"' -f $vcvars, $vcArchitecture, $cargoPath, $linkConfig, $rustTarget, $manifest, $targetDirectory
& cmd.exe /d /s /c $buildLine
if ($LASTEXITCODE) { throw 'Windows file transfer Rust build failed.' }
$nativeDll = Join-Path $targetDirectory "$rustTarget/release/piulink_file_transfer.dll"
if (!(Test-Path -LiteralPath $nativeDll)) { throw 'The built Rust file transfer DLL is missing.' }
$null = New-Item -ItemType Directory -Force -Path $OutputDirectory
Copy-Item -LiteralPath $nativeDll -Destination $OutputDirectory -Force
