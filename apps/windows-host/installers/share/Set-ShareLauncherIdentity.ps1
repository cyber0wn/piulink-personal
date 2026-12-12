param(
    [Parameter(Mandatory)][string]$Package,
    [Parameter(Mandatory)][string]$Launcher
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead([IO.Path]::GetFullPath($Package))
try {
    $reader = [IO.StreamReader]::new($archive.GetEntry('AppxManifest.xml').Open())
    try { [xml]$packageXml = $reader.ReadToEnd() } finally { $reader.Dispose() }
} finally { $archive.Dispose() }

[xml]$manifest = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\..\src\PiuLink.ShareTarget\app.manifest'))
$identity = $manifest.assembly.msix
$values = @{
    publisher = $packageXml.Package.Identity.Publisher
    packageName = $packageXml.Package.Identity.Name
    applicationId = $packageXml.Package.Applications.Application.Id
}
$changed = $false
foreach ($key in $values.Keys) {
    $value = $values[$key]
    if ($value -isnot [string] -or [string]::IsNullOrWhiteSpace($value)) { throw "Missing share identity field: $key" }
    if ($identity.GetAttribute($key) -cne $value) {
        $identity.SetAttribute($key, $value)
        $changed = $true
    }
}
if (!$changed) { return }

$sdk = Get-ChildItem (Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin') -Filter mt.exe -Recurse |
    Where-Object DirectoryName -match '\\x64$' | Sort-Object FullName -Descending | Select-Object -First 1
if (!$sdk) { throw 'Windows SDK Manifest Tool is required to embed the share package identity.' }
$temp = [IO.Path]::GetTempFileName()
try {
    $manifest.Save($temp)
    & $sdk.FullName -nologo -manifest $temp "-outputresource:$([IO.Path]::GetFullPath($Launcher));#1"
    if ($LASTEXITCODE) { throw "Embedding the share package identity failed ($LASTEXITCODE)." }
} finally { [IO.File]::Delete($temp) }
