# Run in PowerShell 7 after building the Windows Host WPF project.
param([Parameter(Mandatory)][string]$HostAssembly)
$ErrorActionPreference = 'Stop'
$assembly = [Reflection.Assembly]::LoadFrom((Resolve-Path -LiteralPath $HostAssembly).Path)
$identity = $assembly.GetType('PiuLink.Host.Services.SunshineManagedIdentity', $true)
$credentialType = $assembly.GetType('PiuLink.Host.Services.SunshineDeviceCredential', $true)
$build = $identity.GetMethod('BuildProvisioningScript', [Reflection.BindingFlags]'NonPublic, Static')
$fixture = Join-Path ([IO.Path]::GetTempPath()) ("PiuLink credential test " + [Guid]::NewGuid().ToString('N'))
$configDir = Join-Path $fixture 'config'
[void][IO.Directory]::CreateDirectory($configDir)
try {
    $config = Join-Path $configDir 'sunshine.conf'
    $pairedState = Join-Path $configDir 'sunshine_state.json'
    $originalState = '{"root":{"pairedDevices":[{"name":"fixture"}]}}'
    [IO.File]::WriteAllText($pairedState, $originalState)
    [IO.File]::WriteAllText($config, "file_state = sunshine_state.json`ncredentials_file = older.json`n")
    # Shadow each service cmdlet so that the generated production script operates on a fixture.
    function Get-Service { param($Name) [pscustomobject]@{ Status = 'Running' } }
    function Stop-Service { param($Name, [switch]$Force) $script:stops++ }
    function Start-Service { param($Name) $script:starts++ }
    $script:starts = $script:stops = 0
    $username = 'fixture'
    foreach ($attempt in 1..2) {
        $secret = [Guid]::NewGuid().ToString('N')
        $credential = [Activator]::CreateInstance($credentialType, [object[]]@($username, $secret))
        $executable = [IO.Path]::Combine($fixture, 'PiuLink.Engine.exe')
        $command = $build.Invoke($null, [object[]]@($executable, $credential))
        if ($command.Contains($secret) -or $command.Contains('--creds')) {
            throw 'Provisioning passed the management secret to another process.'
        }
        & ([scriptblock]::Create($command))
        $lines = [IO.File]::ReadAllLines($config)
        $credentialSettings = @($lines | Where-Object { $_ -match '^credentials_file\s*=' })
        if ($credentialSettings.Count -ne 1) { throw 'Unexpected credentials_file settings.' }
        $path = ($credentialSettings[0] -split '=', 2)[1].Trim()
        $record = [IO.File]::ReadAllText($path) | ConvertFrom-Json
        $digest = [Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($secret + $record.salt))
        [Array]::Reverse($digest)
        if ($record.username -ne $username -or $record.password -cne [Convert]::ToHexString($digest)) {
            throw 'Generated credential verifier did not match the legacy Sunshine format.'
        }
        if ([IO.File]::ReadAllText($pairedState) -cne $originalState -or $lines -notcontains 'file_state = sunshine_state.json') {
            throw 'Provisioning modified existing paired-device state.'
        }
    }
    if ($script:starts -ne 2 -or $script:stops -ne 2) { throw 'Service fixture was not exercised twice.' }
    'PASS legacy credential setup, repair, process arguments and preservation of pairings'
} finally {
    [IO.Directory]::Delete($fixture, $true)
}
