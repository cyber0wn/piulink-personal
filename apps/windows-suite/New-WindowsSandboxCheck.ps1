[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Bundle,
    [Parameter(Mandatory)][string]$WorkDirectory
)

$ErrorActionPreference = 'Stop'
$installer = Get-Item -LiteralPath $Bundle
if ($installer.Name -notmatch '^PiuLink-Windows-(\d+\.\d+\.\d+(?:\.\d+)?)-win-x64\.exe$') {
    throw 'Select a Windows x64 suite installer.'
}
$version = $Matches[1]
$work = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($WorkDirectory)
if (Test-Path -LiteralPath $work) { throw 'Select a new Windows Sandbox check directory.' }
$inputs = Join-Path $work 'input'
$results = Join-Path $work 'results'
$null = New-Item -ItemType Directory -Path $inputs, $results
Copy-Item -LiteralPath $installer.FullName -Destination (Join-Path $inputs 'PiuLink-Windows.exe')
$testName = 'Test-WindowsSandboxInstall.ps1'
$testScript = [IO.File]::ReadAllText((Join-Path $PSScriptRoot $testName))
[IO.File]::WriteAllText((Join-Path $inputs $testName), $testScript, [Text.UTF8Encoding]::new($true))
$version | Set-Content -LiteralPath (Join-Path $inputs 'suite-version.txt') -Encoding ascii

$inputXml = [Security.SecurityElement]::Escape($inputs)
$resultsXml = [Security.SecurityElement]::Escape($results)
$configuration = @"
<Configuration>
  <vGPU>Enable</vGPU>
  <Networking>Disable</Networking>
  <AudioInput>Disable</AudioInput>
  <VideoInput>Disable</VideoInput>
  <ClipboardRedirection>Disable</ClipboardRedirection>
  <MappedFolders>
    <MappedFolder>
      <HostFolder>$inputXml</HostFolder>
      <SandboxFolder>C:\PiuLinkQA\Input</SandboxFolder>
      <ReadOnly>true</ReadOnly>
    </MappedFolder>
    <MappedFolder>
      <HostFolder>$resultsXml</HostFolder>
      <SandboxFolder>C:\PiuLinkQA\Results</SandboxFolder>
      <ReadOnly>false</ReadOnly>
    </MappedFolder>
  </MappedFolders>
  <LogonCommand>
    <Command>powershell.exe -NoProfile -ExecutionPolicy RemoteSigned -File C:\PiuLinkQA\Input\Test-WindowsSandboxInstall.ps1</Command>
  </LogonCommand>
</Configuration>
"@
$file = Join-Path $work 'PiuLink-Windows-Sandbox.wsb'
[IO.File]::WriteAllText($file, $configuration)
Get-Item -LiteralPath $file
