[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$WorkDirectory,
    [Parameter(Mandatory)][string]$MsysRoot,
    [string]$FFmpegRepository,
    [string]$VplRepository,
    [string]$AmfRepository
)
$ErrorActionPreference = 'Stop'
$work = [IO.Path]::GetFullPath($WorkDirectory)
$source = Join-Path $work 'source'
$build = Join-Path $work 'build'
if (Test-Path -LiteralPath $source) { throw "Use a new directory or rebuild the existing source with build.sh." }
$bash = (Resolve-Path -LiteralPath (Join-Path $MsysRoot 'usr/bin/bash.exe')).Path
$tar = (Resolve-Path -LiteralPath (Join-Path ([Environment]::SystemDirectory) 'tar.exe')).Path
$env:MSYS2_PATH_TYPE = 'inherit'
if (!(Get-Command cl.exe -ErrorAction SilentlyContinue)) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (!$vs) { throw 'Install the Visual Studio x64 C++ build tools and Windows SDK.' }
    & (Join-Path $vs 'Common7/Tools/Launch-VsDevShell.ps1') -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
}
if ($env:VSCMD_ARG_TGT_ARCH -notin @('x64', 'amd64')) { throw 'Use the x64 MSVC environment.' }
foreach ($tool in 'cmake', 'ninja', 'git') { Get-Command $tool -ErrorAction Stop | Out-Null }
New-Item -ItemType Directory -Path $source -Force | Out-Null
function Export-Pin($Name, $Repo, $Origin, $Pin, [string[]]$Paths) {
    if (!$Repo) {
        $Repo = Join-Path $work "upstream-$Name"
        & git init -q $Repo
        if ($LASTEXITCODE) { throw "Failed to prepare $Name." }
        & git -C $Repo remote add origin $Origin
        if ($LASTEXITCODE) { throw "Failed to register the upstream remote for $Name." }
        & git -C $Repo config remote.origin.promisor true
        if ($LASTEXITCODE) { throw "Failed to configure partial clone for $Name." }
        & git -C $Repo config remote.origin.partialclonefilter blob:none
        if ($LASTEXITCODE) { throw "Failed to configure the blob filter for $Name." }
        & git -C $Repo fetch --depth=1 --filter=blob:none origin $Pin
        if ($LASTEXITCODE) { throw "Failed to fetch $Name at $Pin." }
    }
    $dir = New-Item -ItemType Directory -Path (Join-Path $source $Name)
    $archive = Join-Path $work "$Name.tar"
    & git -C $Repo archive --format=tar "--output=$archive" $Pin -- @Paths
    if ($LASTEXITCODE) { throw "Failed to export $Name at $Pin." }
    & $tar -xf $archive -C $dir.FullName
    if ($LASTEXITCODE) { throw "Failed to extract $Name." }
}
Export-Pin ffmpeg $FFmpegRepository 'https://github.com/FFmpeg/FFmpeg.git' '38b88335f99e76ed89ff3c93f877fdefce736c13'
Export-Pin libvpl $VplRepository 'https://github.com/intel/libvpl.git' 'd77f9195cf495b937631607333288fd917ae8939'
Export-Pin amf $AmfRepository 'https://github.com/GPUOpen-LibrariesAndSDKs/AMF.git' 'eadd00804d5f7e5cd8c85d540073198312870776' @('amf/public/include', 'LICENSE.txt')
# Use a private index/work tree so applying the patch never traverses into a parent checkout.
& git init -q (Join-Path $source 'ffmpeg')
if ($LASTEXITCODE) { throw 'Failed to isolate the exported FFmpeg work tree.' }
foreach ($name in 'amf-full-range.patch', 'msvc-banner.patch') {
    $patch = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot $name)).Path
    & git -C (Join-Path $source 'ffmpeg') apply $patch
    if ($LASTEXITCODE) { throw "The FFmpeg patch $name did not apply." }
    Copy-Item -LiteralPath $patch -Destination $source
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'build.sh') -Destination $source
Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../../LICENSE.txt') -Destination (Join-Path $source 'Build-recipe-GPL-3.0.txt')
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'README.md') -Destination $source
[IO.File]::WriteAllText((Join-Path $source 'ffmpeg/VERSION'), "8.1.2`n")
$originalPath = $env:PATH
try {
    $env:PATH = (Join-Path $MsysRoot 'usr/bin') + ';' + $originalPath
    & $bash ((Join-Path $source 'build.sh').Replace('\','/')) ($source.Replace('\','/')) ($build.Replace('\','/'))
    if ($LASTEXITCODE) { throw "Vendor FFmpeg build failed with exit code $LASTEXITCODE." }
} finally { $env:PATH = $originalPath }
$runtime = Join-Path $build 'runtime'
$systemLibraries = @('advapi32.dll','bcrypt.dll','kernel32.dll','ole32.dll','psapi.dll','shell32.dll','user32.dll')
$windowsPath = $work.Replace('\','/').TrimEnd('/') + '/'
$workspacePaths = @($windowsPath, ($windowsPath -replace '^([A-Za-z]):/', '/$1/'))
foreach ($binary in (Get-ChildItem -LiteralPath $runtime -File | Where-Object Extension -in '.dll','.exe')) {
    $bytes = [IO.File]::ReadAllBytes($binary.FullName)
    foreach ($encoding in [Text.Encoding]::ASCII, [Text.Encoding]::Unicode) {
        $strings = $encoding.GetString($bytes).Replace('\','/')
        foreach ($localPath in $workspacePaths) {
            if ($strings.IndexOf($localPath, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
                throw "$($binary.Name) contains the private build workspace path."
            }
        }
    }
    $imports = & dumpbin.exe /nologo /dependents $binary.FullName
    if ($LASTEXITCODE) { throw "Cannot read imports of $($binary.Name)." }
    foreach ($line in $imports) {
        if ($line -match '^\s+([\w.+-]+\.dll)\s*$') {
            $dll = $Matches[1]
            if ($dll -notin $systemLibraries -and !(Test-Path -LiteralPath (Join-Path $runtime $dll) -PathType Leaf)) {
                throw "$($binary.Name) requires unaccounted library $dll."
            }
        }
    }
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'README.md') -Destination (Join-Path $runtime 'Vendor-Codecs-NOTICE.md')
& (Join-Path $PSScriptRoot 'Test-VendorCodecs.ps1') -Directory $runtime
Write-Output "Vendor codec payload: $runtime"
