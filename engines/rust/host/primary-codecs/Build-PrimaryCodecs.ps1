[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$VendorDirectory,
    [Parameter(Mandatory)][string]$CondaPrefix,
    [Parameter(Mandatory)][string]$NvCodecHeaders,
    [Parameter(Mandatory)][string]$MsysRoot,
    [Parameter(Mandatory)][string]$VcRuntimeDirectory,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [string]$ArchiveDirectory
)
$ErrorActionPreference = 'Stop'
$out = [IO.Path]::GetFullPath($OutputDirectory)
if (Test-Path -LiteralPath $out) { throw 'Choose a fresh output directory.' }
$vendor = (Resolve-Path -LiteralPath $VendorDirectory).Path
& "$PSScriptRoot/../vendor-codecs/Test-VendorCodecs.ps1" -Directory $vendor
$tar = (Join-Path ([Environment]::SystemDirectory) 'tar.exe')
$bash = (Resolve-Path "$MsysRoot/usr/bin/bash.exe").Path
$pin = & git -C $NvCodecHeaders rev-parse HEAD
$dirty = & git -C $NvCodecHeaders status --porcelain -- include ffnvcodec.pc.in
if ($LASTEXITCODE -or $dirty -or $pin -ne '33a9ede8d9914299d9262539c576a15bd0a19621') { throw 'Unexpected nv-codec-headers checkout.' }
if (!(Get-Command cl.exe -ErrorAction SilentlyContinue)) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (!$vs) { throw 'Install the x64 Visual Studio C++ build tools.' }
    & (Join-Path $vs 'Common7/Tools/Launch-VsDevShell.ps1') -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
}
if ($env:VSCMD_ARG_TGT_ARCH -notin 'x64','amd64') { throw 'Use x64 MSVC.' }
$source = (New-Item -ItemType Directory "$out/source" -Force).FullName
$kit = (New-Item -ItemType Directory "$out/source-kit").FullName
$vendorArchive = Get-ChildItem $vendor -File -Filter 'corresponding-source.tar.*'
& $tar -xf $vendorArchive.FullName -C $source ./ffmpeg
if ($LASTEXITCODE) { throw 'Cannot extract the matching vendor FFmpeg source.' }
$ffmpeg = "$source/ffmpeg"
Copy-Item "$ffmpeg/COPYING.GPLv2" "$kit/FFmpeg-GPL-2.0.txt"
Copy-Item "$PSScriptRoot/../../LICENSE.txt" "$kit/Build-recipe-GPL-3.0.txt"
Copy-Item "$PSScriptRoot/build.sh","$PSScriptRoot/README.md","$PSScriptRoot/dependencies.json","$PSScriptRoot/Build-PrimaryCodecs.ps1" $kit
& git -C $NvCodecHeaders archive "--output=$kit/nv-codec-headers.tar" $pin
if ($LASTEXITCODE) { throw 'Cannot export nv-codec-headers.' }
$prefix = (Resolve-Path $CondaPrefix).Path
$dependencies = Get-Content "$PSScriptRoot/dependencies.json" -Raw | ConvertFrom-Json
foreach ($item in $dependencies) {
    $record = Get-Content "$prefix/conda-meta/$($item.pkg).json" -Raw | ConvertFrom-Json
    if ((Get-FileHash "$prefix/Library/bin/$($item.dll)").Hash -ne $item.sha256) { throw "Unexpected $($item.dll)." }
    $component = New-Item -ItemType Directory -Path "$kit/$($item.pkg)"
    Copy-Item "$($record.link.source)/info/licenses","$($record.link.source)/info/recipe" $component.FullName -Recurse
    if ($item.archive) {
        $dest = Join-Path $component.FullName $item.archive
        if ($ArchiveDirectory) { Copy-Item -LiteralPath (Join-Path $ArchiveDirectory $item.archive) $dest }
        else { Invoke-WebRequest -Uri $item.source -OutFile $dest }
        if ((Get-FileHash $dest).Hash -ne $item.sourceSha256) { throw "Incorrect source for $($item.pkg)." }
    }
}
$env:MSYS2_PATH_TYPE = 'inherit'
$oldPath = $env:PATH
try {
    $env:PATH = "$MsysRoot/usr/bin;$env:PATH"
    $paths = @($ffmpeg, "$prefix/Library", (Resolve-Path $NvCodecHeaders).Path, $out) | ForEach-Object { $_.Replace('\','/') }
    & $bash "$($PSScriptRoot.Replace('\','/'))/build.sh" @paths
    if ($LASTEXITCODE) { throw 'Primary FFmpeg build failed.' }
} finally { $env:PATH = $oldPath }
$runtime = "$out/runtime"
foreach ($dll in 'VCRUNTIME140.dll','VCRUNTIME140_1.dll','MSVCP140.dll') {
    Copy-Item -LiteralPath (Join-Path $VcRuntimeDirectory $dll) -Destination $runtime
}
& $tar -cJf "$runtime/primary-source.tar.xz" -C $kit .
if ($LASTEXITCODE) { throw 'Cannot archive primary codec sources.' }
Copy-Item "$PSScriptRoot/README.md" "$runtime/Primary-Codecs-NOTICE.md"
Write-Output "Primary codec payload: $runtime"
