[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Directory,
    [ValidateSet('amf','qsv')][string[]]$AbsentVendors = @()
)
$ErrorActionPreference = 'Stop'
$Directory = (Resolve-Path -LiteralPath $Directory).Path
$exe = Join-Path $Directory 'ffmpeg-vendor.exe'
function Invoke-Codec([string[]]$Arguments) {
    # Windows PowerShell 5 wraps stderr in ErrorRecords, including successful FFmpeg statistics.
    $ErrorActionPreference = 'Continue'
    $lines = & $exe @Arguments 2>&1 | ForEach-Object { $_.ToString() }
    [pscustomobject]@{ Code = $LASTEXITCODE; Text = $lines -join "`n" }
}
$sourceArchives = @(Get-ChildItem -LiteralPath $Directory -File | Where-Object { $_.Name -in 'corresponding-source.tar.xz','corresponding-source.tar.gz' })
if ($sourceArchives.Count -ne 1) { throw 'Expected exactly one vendor corresponding source archive.' }
$required = @(
    'ffmpeg-vendor.exe','avcodec-62.dll','avdevice-62.dll','avfilter-11.dll','avformat-62.dll',
    'avutil-60.dll','swresample-6.dll','swscale-9.dll','libvpl.dll','FFmpeg-LGPL-2.1.txt',
    'Intel-libvpl-MIT.txt','AMD-AMF-LICENSE.txt','Vendor-Codecs-NOTICE.md',$sourceArchives[0].Name
)
foreach ($file in $required) {
    if (!(Test-Path -LiteralPath (Join-Path $Directory $file) -PathType Leaf)) { throw "Missing vendor payload file $file." }
}
$unexpected = @(Get-ChildItem -LiteralPath $Directory -Force | Where-Object { $_.Name -notin $required })
if ($unexpected) { throw "Unexpected vendor payload files: $($unexpected.Name -join ', ')." }
$archive = & (Join-Path ([Environment]::SystemDirectory) 'tar.exe') -tf $sourceArchives[0].FullName
if ($LASTEXITCODE) { throw 'Unreadable corresponding source.' }
$entries = @($archive | ForEach-Object { $_ -replace '^\./','' })
foreach ($entry in 'ffmpeg/configure','ffmpeg/libavcodec/amfenc_av1.c','libvpl/CMakeLists.txt','amf/amf/public/include/core/Factory.h','build.sh','Build-recipe-GPL-3.0.txt','amf-full-range.patch','msvc-banner.patch') {
    if ($entry -cnotin $entries) { throw "Corresponding source lacks $entry." }
}
$oldPath = $env:PATH
$scratch = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ('piulink-vendor-' + [guid]::NewGuid().ToString('N')))
Push-Location -LiteralPath $Directory
try {
    $env:PATH = [Environment]::SystemDirectory
    $run = Invoke-Codec @('-hide_banner','-encoders')
    $encoders = $run.Text
    if ($run.Code) { throw 'Vendor FFmpeg failed with only the Windows system directory on PATH.' }
    foreach ($codec in 'h264','hevc','av1') {
        foreach ($vendor in 'amf','qsv') {
            if ($encoders -notmatch "(?m)^\s*V\S*\s+${codec}_${vendor}\s") { throw "Encoder ${codec}_$vendor is missing." }
        }
    }
    $run = Invoke-Codec @('-version')
    $configuration = $run.Text
    if ($run.Code -or $configuration -notmatch '8\.1\.2-piulink-vendor' -or
        $configuration -match '--enable-(gpl|version3|nonfree)') { throw 'Unexpected FFmpeg release or license configuration.' }
    $run = Invoke-Codec @('-hide_banner','-L')
    if ($run.Code -or $run.Text -notmatch 'GNU Lesser General Public\s+License') { throw 'Expected LGPL FFmpeg.' }
    $run = Invoke-Codec @('-hide_banner','-init_hw_device','list')
    if ($run.Code) { throw 'Cannot enumerate FFmpeg hardware devices.' }
    $devices = $run.Text
    foreach ($device in 'd3d11va','qsv') {
        if ($devices -notmatch "(?m)^$device\s*$") { throw "Missing device type $device." }
    }
    $output = Join-Path $scratch.FullName 'frames.raw'
    $run = Invoke-Codec @('-nostdin','-hide_banner','-loglevel','error','-f','lavfi','-i','color=size=128x72,format=nv12','-frames:v','2','-map','0:v:0','-c:v','rawvideo','-stats_mux_pre','pipe:2','-stats_mux_pre_fmt','PLFRAME {size} {key} {pts} {tb}','-f','data',$output)
    $log = $run.Text
    if ($run.Code -or ([regex]::Matches($log, '(?m)^PLFRAME 13824 ')).Count -ne 2 -or
        (Get-Item -LiteralPath $output).Length -ne 27648) { throw "Vendor FFmpeg raw input/packet smoke failed. $log" }
    foreach ($vendor in $AbsentVendors) {
        $id = if ($vendor -eq 'amf') { '0x1002' } else { '0x8086' }
        $argsList = @('-nostdin','-hide_banner','-loglevel','error','-init_hw_device',"d3d11va=d:,vendor_id=$id")
        if ($vendor -eq 'qsv') { $argsList += @('-init_hw_device','qsv=q@d','-filter_hw_device','q') }
        else { $argsList += @('-filter_hw_device','d') }
        $bitstream = Join-Path $scratch.FullName "$vendor.h264"
        $argsList += @('-f','lavfi','-i','color=size=320x240,format=nv12','-vf','hwupload','-frames:v','1','-c:v',"h264_$vendor",'-f','h264',$bitstream)
        $run = Invoke-Codec $argsList
        $failure = $run.Text
        if (!$run.Code -or $failure -notmatch "Failed to find d3d11va adapter by vendor id $id" -or
            ((Test-Path -LiteralPath $bitstream) -and (Get-Item -LiteralPath $bitstream).Length)) {
            throw "Expected missing $vendor adapter with no output. $failure"
        }
    }
} finally {
    Pop-Location
    $env:PATH = $oldPath
    # The scratch path is created by this invocation and contains only our output files.
    Get-ChildItem -LiteralPath $scratch.FullName -File | Remove-Item
    Remove-Item -LiteralPath $scratch.FullName
}
Write-Output "Validated FFmpeg vendor registrations, license, corresponding source and packet output. Absent adapter checks: $($AbsentVendors -join ', ')."
