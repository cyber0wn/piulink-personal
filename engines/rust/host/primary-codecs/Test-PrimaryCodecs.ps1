[CmdletBinding()]
param([Parameter(Mandatory)][string]$Directory)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path $Directory).Path
foreach ($file in 'Primary-Codecs-NOTICE.md','primary-source.tar.xz','ffmpeg.exe','libx264-164.dll','libx265.dll','SvtAv1Enc.dll','opus.dll') {
    if (!(Test-Path -LiteralPath "$root/$file" -PathType Leaf)) { throw "Missing primary codec payload: $file" }
}
$tar = Join-Path ([Environment]::SystemDirectory) 'tar.exe'
$source = @(& $tar -tf "$root/primary-source.tar.xz" | ForEach-Object { $_ -replace '^\./','' })
if ($LASTEXITCODE) { throw 'Unreadable primary codec source.' }
foreach ($file in 'build.sh','dependencies.json','Build-PrimaryCodecs.ps1','FFmpeg-GPL-2.0.txt','nv-codec-headers.tar','x264-1!164.3095-h8ffe710_2/x264.tar.gz','x265-3.5-h2d74725_3/x265.tar.gz') {
    if ($file -cnotin $source) { throw "Missing primary codec source: $file" }
}
$oldPath = $env:PATH
try {
    $env:PATH = [Environment]::SystemDirectory
    $exe = Join-Path $root 'ffmpeg.exe'
    $encoders = (& $exe -hide_banner -encoders) -join "`n"
    if ($LASTEXITCODE) { throw 'Primary FFmpeg could not start.' }
    foreach ($name in 'h264_nvenc','hevc_nvenc','av1_nvenc','h264_mf','hevc_mf','av1_mf','libx264','libx265','libsvtav1') {
        if ($encoders -notmatch "(?m)^\s*V\S*\s+$name\s") { throw "Missing primary encoder: $name" }
    }
    foreach ($trial in @(@('libx264','12'),@('libx265','38'))) {
        # Exercise the same CBS filters as NVENC on machines without NVIDIA hardware.
        & $exe -nostdin -v error -f lavfi -i 'color=size=320x240:rate=30' -frames:v 2 -c:v $trial[0] -preset ultrafast -tune zerolatency -bsf:v "filter_units=remove_types=$($trial[1])" -f null -
        if ($LASTEXITCODE) { throw "Host bitstream filter failed for $($trial[0])." }
    }
} finally { $env:PATH = $oldPath }
