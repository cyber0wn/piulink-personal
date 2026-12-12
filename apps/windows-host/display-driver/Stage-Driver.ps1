[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PackageDirectory,
    [Parameter(Mandatory)][string]$PublishDirectory,
    [switch]$LayoutTest
)

$ErrorActionPreference = 'Stop'
$source = (Resolve-Path -LiteralPath $PackageDirectory).Path
$files = 'MttVDD.inf', 'MttVDD.dll', 'MttVDD.cat', 'vdd_settings.xml'
foreach ($file in $files) {
    if (!(Test-Path -LiteralPath (Join-Path $source $file) -PathType Leaf)) {
        throw "Missing virtual display package file: $file"
    }
}

$inf = Get-Content -LiteralPath (Join-Path $source 'MttVDD.inf') -Raw
if ($inf -notmatch '(?im)^\s*Class\s*=\s*Display\s*$' -or
    $inf -notmatch '(?im)^\s*CatalogFile\s*=\s*MttVDD\.cat\s*$' -or
    $inf -notmatch '(?im)^\s*\[[^\]\r\n]+\.NTamd64\]' -or
    $inf -notmatch '(?im)^\s*%[^%\r\n]+%\s*=\s*\w+\s*,\s*Root\\MttVDD\s*(?:;|$)') {
    throw 'Expected the x64 MttVDD display adapter with its original catalog and hardware ID.'
}

if (!$LayoutTest) {
    $catalog = Join-Path $source 'MttVDD.cat'
    $signature = Get-AuthenticodeSignature -LiteralPath $catalog
    if ($signature.Status -ne 'Valid' -or
        $signature.SignerCertificate.Subject -notmatch '(?:^|, )O=Microsoft Corporation(?:,|$)') {
        throw 'This virtual display package requires a catalog signed by Microsoft to support clean offline deployment.'
    }
    $signTool = Get-ChildItem -Path "${env:ProgramFiles(x86)}/Windows Kits/10/bin/*/x64/signtool.exe" |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
    if (!$signTool) { throw 'Install Windows SDK SignTool on the build computer.' }
    foreach ($member in 'MttVDD.inf', 'MttVDD.dll') {
        & $signTool.FullName verify /q /kp /c $catalog (Join-Path $source $member)
        if ($LASTEXITCODE) { throw "Driver catalog verification failed for $member." }
    }
}

$target = (New-Item -ItemType Directory -Force -Path "$PublishDirectory/drivers/display").FullName
foreach ($file in $files) {
    Copy-Item -LiteralPath (Join-Path $source $file) -Destination $target -Force
}
Copy-Item -LiteralPath "$PSScriptRoot/Virtual-Display-Driver-MIT.txt" -Destination $target -Force
