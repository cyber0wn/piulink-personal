[CmdletBinding()]
param(
    [string]$Source = (Join-Path $env:ProgramFiles 'ATIPiu Labs\PiuLink Host\engine\config'),
    [string]$Destination = (Join-Path $env:LOCALAPPDATA 'PiuLink\RustHost')
)
$ErrorActionPreference = 'Stop'
$dst = [IO.Path]::GetFullPath($Destination)
if (Test-Path -LiteralPath $dst) { throw 'The destination already exists. Existing pairings were preserved.' }
$parent = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($dst))
$tmp = Join-Path $parent.FullName ('piulink-import-' + [Guid]::NewGuid().ToString('N'))
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetAccessRuleProtection($true, $false)
$user = [Security.Principal.WindowsIdentity]::GetCurrent().User
$acl.SetOwner($user)
foreach ($sid in @($user, [Security.Principal.SecurityIdentifier]::new('S-1-5-18'), [Security.Principal.SecurityIdentifier]::new('S-1-5-32-544'))) {
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($sid, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))
}
# Apply the private DACL when creating the staging directory, before writing credentials.
if ($PSVersionTable.PSEdition -eq 'Core') {
    [IO.FileSystemAclExtensions]::Create([IO.DirectoryInfo]::new($tmp), $acl)
} else {
    [IO.Directory]::CreateDirectory($tmp, $acl) | Out-Null
}
$inputs = @{}
try {
    $names = [ordered]@{'host.pem'='credentials\cacert.pem'; 'host-key.pem'='credentials\cakey.pem'; 'state.json'='sunshine_state.json'}
    foreach ($optional in @('apps.json', 'sunshine.conf')) {
        if (Test-Path -LiteralPath (Join-Path $Source $optional) -PathType Leaf) { $names[$optional] = $optional }
    }
    foreach ($name in $names.Keys) {
        $inputs[$name] = [IO.File]::Open((Join-Path $Source $names[$name]), 'Open', 'Read', 'Read')
    }
    foreach ($name in $names.Keys) {
        $output = [IO.File]::Open((Join-Path $tmp $name), 'CreateNew', 'Write', 'None')
        try { $inputs[$name].CopyTo($output); $output.Flush($true) } finally { $output.Dispose() }
    }
    $state = Get-Content -LiteralPath (Join-Path $tmp 'state.json') -Raw -Encoding utf8 | ConvertFrom-Json
    $id = [Guid]::Empty
    if (![Guid]::TryParse($state.root.uniqueid, [ref]$id) -or $id -eq [Guid]::Empty) { throw 'Imported state has no valid Host identity.' }
    [IO.Directory]::Move($tmp, $dst)
    Write-Output "Imported Host identity and pairing state into $dst."
} finally {
    foreach ($stream in $inputs.Values) { $stream.Dispose() }
    if ([IO.Directory]::Exists($tmp)) {
        # Remove only staging files created above, never an existing profile.
        foreach ($name in $names.Keys) { [IO.File]::Delete((Join-Path $tmp $name)) }
        [IO.Directory]::Delete($tmp)
    }
}
