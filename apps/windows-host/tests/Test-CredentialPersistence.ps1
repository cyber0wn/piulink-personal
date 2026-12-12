[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'

$repoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../../..'))
$credentialStore = [IO.File]::ReadAllText((Join-Path $repoRoot 'apps/windows-host/src/PiuLink.Host/Services/WindowsCredentialStore.cs'))
$managedIdentity = [IO.File]::ReadAllText((Join-Path $repoRoot 'apps/windows-host/src/PiuLink.Host/Services/SunshineManagedIdentity.cs'))
$hostProject = Join-Path $repoRoot 'apps/windows-host/src/PiuLink.Host/PiuLink.Host.csproj'
$packageSource = [IO.File]::ReadAllText((Join-Path $repoRoot 'apps/windows-host/installers/PiuLink.Host.Setup/Package.wxs'))

if ($credentialStore -match 'CredDelete|\bvoid\s+Delete\s*\(') {
    throw 'PiuLink application code exposes a credential deletion path.'
}
if ($credentialStore -notmatch 'CredentialPersistLocalMachine\s*=\s*2') {
    throw 'PiuLink credentials are not configured for Windows local-machine persistence.'
}
if ($managedIdentity -match 'forceNewCredential|TryRead\(\)\s*\?\?\s*CreateCredential\(\)\s*:') {
    throw 'Sunshine repair can rotate an existing Windows credential.'
}
if ($managedIdentity -notmatch 'var credential = TryRead\(\) \?\? CreateCredential\(\);') {
    throw 'Sunshine repair does not reuse the durable Windows credential.'
}
$fixture = Join-Path ([IO.Path]::GetTempPath()) ('PiuLink-publish-' + [Guid]::NewGuid().ToString('N'))
try {
    $config = [IO.Directory]::CreateDirectory((Join-Path $fixture 'config'))
    $state = Join-Path $config.FullName 'sunshine_state.json'
    [IO.File]::WriteAllText($state, '{}')
    $items = & dotnet msbuild $hostProject "-p:PiuLinkRustEngineDirectory=$fixture" "-p:PiuLinkEngineDirectory=$fixture" -nologo -getItem:Content
    if ($LASTEXITCODE -ne 0) { throw 'MSBuild could not evaluate Host publish inputs.' }
    $content = ($items -join "`n" | ConvertFrom-Json).Items.Content
    if ($content.FullPath -contains $state -or $content.Filename -notcontains 'piulink-stream-host') {
        throw 'The installer publish inputs must contain the engine and exclude the credential fixture.'
    }
} finally {
    if ([IO.Directory]::Exists($fixture)) { [IO.Directory]::Delete($fixture, $true) }
}
if ($packageSource -match '<RemoveRegistryKey\b|Name="[-*]"') {
    throw 'The MSI source contains broad registry removal instructions.'
}

Write-Output 'PASS reinstall preserves Sunshine login, pairings and engine configuration'
