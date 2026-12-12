[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateNotNullOrEmpty()]
    [string]$IdentityName,

    [Parameter(Mandatory = $true)]
    [ValidatePattern('^CN=')]
    [string]$Publisher,

    [ValidateNotNullOrEmpty()]
    [string]$PublisherDisplayName = 'ATIPiu Labs',

    [ValidatePattern('^\d+\.\d+\.\d+\.\d+$')]
    [string]$Version,

    [string]$RustEngineDirectory,

    [string]$OutputDirectory
)

$ErrorActionPreference = 'Stop'
$scriptDirectory = Split-Path -Parent $PSCommandPath
$hostRoot = (Resolve-Path (Join-Path $scriptDirectory '..\..')).Path
$repositoryRoot = (Resolve-Path (Join-Path $hostRoot '..\..')).Path
$hostProject = Join-Path $hostRoot 'src\PiuLink.Host\PiuLink.Host.csproj'
$manifestTemplate = Join-Path $scriptDirectory 'AppxManifest.template.xml'

$packagingToolsProject = Join-Path $scriptDirectory 'StorePackagingTools.csproj'

$productVersion = [version]([xml](Get-Content -LiteralPath $hostProject -Raw)).Project.PropertyGroup.Version
if (-not $Version) {
    $Version = '{0}.{1}.{2}.0' -f $productVersion.Major, $productVersion.Minor, $productVersion.Build
}

if ([string]::IsNullOrWhiteSpace($RustEngineDirectory)) {
    $workDirectory = Join-Path $repositoryRoot 'work'
    $available = @(Get-ChildItem -LiteralPath $workDirectory -Directory -Filter "release-run-$productVersion-*" -ErrorAction SilentlyContinue |
        ForEach-Object { Join-Path $_.FullName 'engine' } |
        Where-Object { Test-Path -LiteralPath (Join-Path $_ 'piulink-stream-host.exe') -PathType Leaf })
    if ($available.Count -ne 1) {
        throw "Provide -RustEngineDirectory or stage exactly one matching runtime in work\release-run-$productVersion-*\engine."
    }
    $RustEngineDirectory = $available[0]
}
$rustRuntime = (Resolve-Path -LiteralPath $RustEngineDirectory).ProviderPath

$dotnet = Join-Path $env:ProgramW6432 'dotnet\dotnet.exe'
if (-not (Test-Path -LiteralPath $dotnet)) {
    $dotnetCommand = Get-Command dotnet -ErrorAction SilentlyContinue
    if ($null -eq $dotnetCommand) {
        throw 'The .NET SDK could not be found.'
    }
    $dotnet = $dotnetCommand.Source
}

$windowsKitsRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$makeAppx = Get-ChildItem -LiteralPath $windowsKitsRoot -Recurse -Filter makeappx.exe -ErrorAction SilentlyContinue |
    Where-Object { $_.DirectoryName -match '\\x64$' } |
    Sort-Object FullName -Descending |
    Select-Object -First 1
if ($null -eq $makeAppx) {
    & $dotnet restore $packagingToolsProject --locked-mode
    if ($LASTEXITCODE -ne 0) {
        throw "The Windows SDK BuildTools restore failed with exit code $LASTEXITCODE."
    }
    $nugetToolsRoot = Join-Path $env:USERPROFILE '.nuget\packages\microsoft.windows.sdk.buildtools'
    $makeAppx = Get-ChildItem -LiteralPath $nugetToolsRoot -Recurse -Filter makeappx.exe -ErrorAction SilentlyContinue |
        Where-Object { $_.DirectoryName -match '\\x64$' } |
        Sort-Object FullName -Descending |
        Select-Object -First 1
}
if ($null -eq $makeAppx) {
    throw 'MakeAppx.exe was not found in the installed Windows SDK or restored Microsoft BuildTools package.'
}

if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path $repositoryRoot 'artifacts\store'
}
$outputRoot = [System.IO.Path]::GetFullPath($OutputDirectory)
$workRoot = Join-Path (Join-Path $repositoryRoot 'work\store-msix') ([guid]::NewGuid().ToString('N'))
$publishRoot = Join-Path $workRoot 'package'

New-Item -ItemType Directory -Path $publishRoot -Force | Out-Null
New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null

& $dotnet publish $hostProject -p:PiuLinkStore=true "-p:PiuLinkRustEngineDirectory=$rustRuntime" `
    -c Release `
    -r win-x64 `
    --self-contained true `
    -p:PublishSingleFile=false `
    -p:DebugType=None `
    -p:DebugSymbols=false `
    -o $publishRoot
if ($LASTEXITCODE -ne 0) {
    throw "The PiuLink Host publish failed with exit code $LASTEXITCODE."
}

& (Join-Path $repositoryRoot 'apps\windows-client\file-transfer\Build-FileTransfer.ps1') -OutputDirectory $publishRoot
foreach ($required in 'engine\piulink-stream-host.exe', 'engine\piulink-stream-service.exe', 'engine\VCRUNTIME140.dll', 'piulink_file_transfer.dll') {
    if (-not (Test-Path -LiteralPath (Join-Path $publishRoot $required) -PathType Leaf)) {
        throw "Published Host runtime is missing $required."
    }
}

$assetDirectory = Join-Path $publishRoot 'Assets'
New-Item -ItemType Directory -Path $assetDirectory -Force | Out-Null
Copy-Item -LiteralPath (Join-Path $hostRoot 'store-assets\StoreLogo.scale-100.png') `
    -Destination (Join-Path $assetDirectory 'StoreLogo.png')
Copy-Item -LiteralPath (Join-Path $hostRoot 'store-assets\Square150x150Logo.scale-100.png') `
    -Destination (Join-Path $assetDirectory 'Square150x150Logo.png')
Copy-Item -LiteralPath (Join-Path $hostRoot 'store-assets\Square44x44Logo.scale-100.png') `
    -Destination (Join-Path $assetDirectory 'Square44x44Logo.png')

$manifest = Get-Content -LiteralPath $manifestTemplate -Raw
$manifest = $manifest.Replace('__IDENTITY_NAME__', [Security.SecurityElement]::Escape($IdentityName))
$manifest = $manifest.Replace('__PUBLISHER__', [Security.SecurityElement]::Escape($Publisher))
$manifest = $manifest.Replace('__PUBLISHER_DISPLAY_NAME__', [Security.SecurityElement]::Escape($PublisherDisplayName))
$manifest = $manifest.Replace('__VERSION__', $Version)
Set-Content -LiteralPath (Join-Path $publishRoot 'AppxManifest.xml') -Value $manifest -Encoding utf8

$packagePath = Join-Path $outputRoot "PiuLink-$Version-x64.msix"
$stagedPackage = Join-Path $workRoot 'PiuLink.msix'
& $makeAppx.FullName pack /d $publishRoot /p $stagedPackage /o
if ($LASTEXITCODE -ne 0) {
    throw "MakeAppx failed with exit code $LASTEXITCODE."
}

Copy-Item -LiteralPath $stagedPackage -Destination $packagePath -Force
$hash = (Get-FileHash -LiteralPath $packagePath -Algorithm SHA256).Hash.ToLowerInvariant()
[pscustomobject]@{
    Package = $packagePath
    SHA256 = $hash
    IdentityName = $IdentityName
    Publisher = $Publisher
    Version = $Version
    Signed = $false
    IntendedDistribution = 'Microsoft Store submission only'
} | ConvertTo-Json
