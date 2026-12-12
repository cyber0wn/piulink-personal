[CmdletBinding()]
param([Parameter(Mandatory)][string]$InstallerPath, [switch]$LayoutOnly, [switch]$UseThisComputersMicrophone, [switch]$PublicPreview, [switch]$WithPreviewMicrophone, [switch]$WithVirtualDisplay, [switch]$RequireCli, [switch]$RequireEngineRuntime, [switch]$RequireVendorCodecs)
$ErrorActionPreference = 'Stop'
$path = (Resolve-Path -LiteralPath $InstallerPath).Path
$installer = New-Object -ComObject WindowsInstaller.Installer
$database = $installer.OpenDatabase($path, 0)
$query = $database.OpenView("SELECT `Value` FROM `Property` WHERE `Property`='ProductVersion'")
$query.Execute()
$packageVersion = [version]$query.Fetch().StringData(1)
if ($WithPreviewMicrophone -and (!$PublicPreview -or $UseThisComputersMicrophone)) { throw 'Unexpected microphone validation mode.' }
$microphoneFree = $UseThisComputersMicrophone -or ($PublicPreview -and !$WithPreviewMicrophone)
$nativeMicrophone = $packageVersion -ge [version]'0.2.101' -and !$microphoneFree
$query.Close()
$view = $database.OpenView("SELECT `Name` FROM `_Tables` WHERE `Name`='RemoveRegistry'")
$view.Execute()
if ($view.Fetch()) {
    $view.Close()
    $view = $database.OpenView('SELECT `Key`, `Name` FROM `RemoveRegistry`')
    $view.Execute()
    while ($record = $view.Fetch()) {
        if ($record.StringData(1) -ne 'Software\Microsoft\Windows\CurrentVersion\Run' -or $record.StringData(2) -ne 'PiuLink Host') {
            throw "Installer contains unexpected RemoveRegistry entry: $($record.StringData(1))\$($record.StringData(2))"
        }
    }
}
$view.Close()
$view = $database.OpenView('SELECT `Key`, `Name` FROM `Registry`')
$view.Execute()
while ($record = $view.Fetch()) {
    $registryKey = $record.StringData(1)
    $registryName = $record.StringData(2)
    if ($registryName -in @('-', '*') -or
        ($registryKey -eq 'Software\ATIPiu Labs\PiuLink Host' -and
         $registryName -in @(
            'ActivationInstallationId',
            'FileTransferDevices',
            'FileTransferPeers',
            'AccountClientId'))) {
        throw "Installer attempts to manage persistent PiuLink identity data: $registryKey\$registryName"
    }
}
$view.Close()
$view = $database.OpenView('SELECT `FileName` FROM `File`')
$view.Execute()
$files = @()
while ($record = $view.Fetch()) { $files += ($record.StringData(1) -split '\|')[-1] }
$view.Close()
$requiredFiles = @('PiuLink.Engine.exe', 'PiuLink.Engine.Service.exe', 'dxgi-info.exe', 'piulink-engine.json', 'PiuLink.ShareTarget.exe', 'PiuLink.Share.msix', 'Register-ShareTarget.ps1')
$rust = 'piulink-stream-service.exe' -in $files
$view = $database.OpenView('SELECT `Value` FROM `Property` WHERE `Property` = ''PIULINK_RUST_SUNSHINE_COEXISTENCE''')
$view.Execute()
$record = $view.Fetch()
$coexistence = $record -and $record.StringData(1) -eq '1'
$view.Close()
if ($coexistence -and !$rust) { throw 'Sunshine coexistence requires the Rust Host service.' }
if ($RequireVendorCodecs -and !$rust) { throw 'Expected a native Rust Host for vendor codec verification.' }
if ($PublicPreview) { $requiredFiles += 'piulink-device-access.required' }
if ($rust -or $RequireEngineRuntime -or $PublicPreview -or $WithVirtualDisplay) {
    $view = $database.OpenView('SELECT `File`.`FileName`, `Component`.`Directory_` FROM `File`, `Component` WHERE `File`.`Component_` = `Component`.`Component`')
    $view.Execute()
    $locations = @{}
    while ($record = $view.Fetch()) {
        $name = ($record.StringData(1) -split '\|')[-1]
        $locations[$name] = @($locations[$name]) + $record.StringData(2)
    }
    $view.Close()
    $engineName = if ($rust) { 'piulink-stream-host.exe' } else { 'PiuLink.Engine.exe' }
    $engineDirectory = $locations[$engineName][-1]
    if ($PublicPreview -and $engineDirectory -notin @($locations['piulink-device-access.required'])) { throw 'Missing device access marker in the engine directory' }
    if ($rust -and (!$engineDirectory -or $engineDirectory -notin @($locations['vcruntime140.dll']))) {
        throw 'Missing Rust streaming service runtime in the engine directory: VCRUNTIME140.dll'
    }
    if ($RequireEngineRuntime -and !$rust) {
        foreach ($dll in 'vcruntime140.dll','vcruntime140_1.dll','msvcp140.dll') {
            if ($engineDirectory -notin @($locations[$dll])) { throw "Missing engine-local runtime: $dll" }
        }
    }
}
if ($rust) {
    if (@($files | Where-Object { $_ -in @('PiuLink.Engine.exe','PiuLink.Engine.Service.exe','sunshine.exe','sunshinesvc.exe','piulink_nvenc_rate.dll') }).Count) { throw 'Mixed Rust and Sunshine engine payloads.' }
    $requiredFiles = @('piulink-stream-host.exe','piulink-stream-service.exe','piulink-dxgi-sdr.exe','ffmpeg.exe','opus.dll','piulink-device-access.required','PiuLink.ShareTarget.exe','PiuLink.Share.msix','Register-ShareTarget.ps1')
}
if ($rust -and $PublicPreview -and $packageVersion -ge [version]'0.2.264') {
    if (@($files | Where-Object { $_ -eq 'coreclr.dll' }).Count -ne 1) {
        throw 'Expected a single deduplicated .NET runtime (coreclr.dll) in the Host MSI.'
    }
    $requiredFiles += @('PiuLink.ShareTarget.dll', 'PiuLink.ShareTarget.deps.json', 'PiuLink.ShareTarget.runtimeconfig.json')
    $versionView = $database.OpenView('SELECT `FileName`, `Version` FROM `File`')
    $versionView.Execute()
    $shareTargetVersion = $null
    while ($row = $versionView.Fetch()) {
        if (($row.StringData(1) -split '\|')[-1] -eq 'PiuLink.ShareTarget.exe') {
            $shareTargetVersion = $row.StringData(2)
        }
    }
    $versionView.Close()
    if ([string]::IsNullOrWhiteSpace($shareTargetVersion) -or [version]$shareTargetVersion -lt [version]'2.0.0.0') {
        throw "Expected PiuLink.ShareTarget.exe MSI file version >= 2.0.0.0 for clean major upgrades (found: '$shareTargetVersion')."
    }
}
if ($rust -and $PublicPreview -and $packageVersion -ge [version]'0.2.228') {
    $primary = $locations['ffmpeg.exe'][-1]
    foreach ($name in 'Primary-Codecs-NOTICE.md','libx264-164.dll','libx265.dll','SvtAv1Enc.dll','opus.dll') {
        if ($primary -notin @($locations[$name])) { throw "Missing compact primary codec payload beside ffmpeg.exe: $name" }
    }
}
if ($RequireCli) { $requiredFiles += @('piulink-host.exe', 'piulink-host.dll', 'piulink-host.deps.json', 'piulink-host.runtimeconfig.json') }
$displayFiles = @('MttVDD.inf','MttVDD.dll','MttVDD.cat','vdd_settings.xml','Virtual-Display-Driver-MIT.txt')
if (!$WithVirtualDisplay -and ($files | Where-Object { $_ -in $displayFiles })) {
    throw 'Unexpected virtual display driver payload.'
}
if ($microphoneFree -and ($files -match '\.(sys|cat|inf)$' | Where-Object { !$WithVirtualDisplay -or $_ -notin $displayFiles })) {
    throw 'Unexpected driver package in an installer configured without a microphone.'
}
if ($LayoutOnly -and !$nativeMicrophone -and !$WithVirtualDisplay) {
    throw 'Driver layout verification requires a microphone or virtual display payload.'
}
if ($nativeMicrophone) { $requiredFiles += @('PiuLinkMic.sys','PiuLinkMic.inf','PiuLinkMic.cat') }
if ($WithVirtualDisplay) { $requiredFiles += $displayFiles }
if ($RequireVendorCodecs -or $WithVirtualDisplay) {
    $directories = @{}
    $view = $database.OpenView('SELECT `Directory`, `Directory_Parent`, `DefaultDir` FROM `Directory`')
    $view.Execute()
    while ($row = $view.Fetch()) {
        $directories[$row.StringData(1)] = @{
            Name = $row.StringData(3).Split(':')[0].Split('|')[-1]
            Parent = $row.StringData(2)
        }
    }
    $view.Close()
}
if ($WithVirtualDisplay) {
    if (!$locations['MttVDD.inf']) { throw 'Expected MttVDD.inf in the virtual display payload.' }
    $displayDirectory = $locations['MttVDD.inf'][-1]
    $displayFolder = $directories[$displayDirectory]
    $driversFolder = $directories[$displayFolder.Parent]
    if ($displayFolder.Name -ne 'display' -or $driversFolder.Name -ne 'drivers' -or $driversFolder.Parent -ne 'INSTALLFOLDER') {
        throw 'Expected the virtual display package under INSTALLFOLDER/drivers/display.'
    }
    foreach ($name in $displayFiles) {
        if ($displayDirectory -notin @($locations[$name])) { throw "Missing virtual display file beside MttVDD.inf: $name" }
    }
}
if (@($files | Where-Object { $_ -like '*-source.tar.*' }).Count) {
    throw 'Unexpected source archive embedded inside the user MSI.'
}
if ($RequireVendorCodecs) {
    $view = $database.OpenView('SELECT `File`.`FileName`, `Component`.`Directory_` FROM `File`, `Component` WHERE `File`.`Component_` = `Component`.`Component`')
    $view.Execute()
    $vendorFiles = while ($row = $view.Fetch()) {
        $folder = $directories[$row.StringData(2)]
        if ($folder.Name -ne 'vendor') { continue }
        $codecs = $directories[$folder.Parent]
        $engine = $directories[$codecs.Parent]
        if ($codecs.Name -eq 'codecs' -and $engine.Name -eq 'engine' -and $engine.Parent -eq 'INSTALLFOLDER') {
            $row.StringData(1).Split('|')[-1]
        }
    }
    $view.Close()
    foreach ($required in 'ffmpeg-vendor.exe','avcodec-62.dll','avdevice-62.dll','avfilter-11.dll','avformat-62.dll','avutil-60.dll','swresample-6.dll','swscale-9.dll','libvpl.dll','FFmpeg-LGPL-2.1.txt','Intel-libvpl-MIT.txt','AMD-AMF-LICENSE.txt','Vendor-Codecs-NOTICE.md') {
        if (@($vendorFiles | Where-Object { $_ -eq $required }).Count -ne 1) { throw "Expected one engine/codecs/vendor/$required in the MSI." }
    }
}
foreach ($required in $requiredFiles) {
    if (@($files | Where-Object { $_ -eq $required }).Count -ne 1) { throw "Expected one embedded $required" }
}
if (@($files | Where-Object { $_ -match '^sunshine(svc)?\.exe$|Sunshine-Windows.*\.msi|sunshine\.(conf|log)|sunshine_state\.json|^credentials$' }).Count) {
    throw 'Installer contains a nested installer or runtime configuration.'
}
$view = $database.OpenView('SELECT `Name`, `DisplayName` FROM `ServiceInstall`')
$view.Execute()
$found = $false
while ($record = $view.Fetch()) {
    if ($rust -and $record.StringData(1) -eq 'SunshineService') { throw 'Unexpected Sunshine service in Rust package.' }
    if ($rust -and $record.StringData(1) -eq 'PiuLinkRustStream' -and $record.StringData(2) -eq 'PiuLink Rust Streaming Service') { $found = $true }
    if (!$rust -and $record.StringData(1) -eq 'SunshineService'  -and $record.StringData(2) -eq 'PiuLink Streaming Engine') { $found = $true }
}
$view.Close()
if (!$found) { throw 'Integrated engine service registration is missing.' }
$view = $database.OpenView('SELECT `Condition`, `Description` FROM `LaunchCondition`')
$view.Execute()
$found = $false
$localGuard = $false
$layoutGuard = $false
$expectedGuard = 'Installed OR (WIX_UPGRADE_DETECTED AND ComputerName ~= "' + [Environment]::MachineName + '" AND PIULINK_LOCAL_MIC_SERVICE ~= "SteamStreamingMicrophone")'
while ($record = $view.Fetch()) {
    if ($record.StringData(1) -ceq 'Installed') { $layoutGuard = $true }
    if ($PublicPreview -and $record.StringData(1) -match 'ComputerName|PIULINK_LOCAL_MIC_SERVICE') {
        throw 'A public preview must allow a fresh install on another computer.'
    }
    if ($record.StringData(1) -eq $expectedGuard) { $localGuard = $true }
    if ($coexistence) {
        if ($record.StringData(1) -match 'NOT WIX_UPGRADE_DETECTED.*NOT PIULINK_EXISTING_SUNSHINE_SERVICE.*KnownLegacySunshineImages.*KnownLegacyEngineImages') { $found = $true }
    } else { $found = $true }
    if ($record.StringData(2) -match '^(Packaging validation only|此安装包仅供打包验证)' -and !$LayoutOnly) {
        throw 'This MSI is for layout verification only and is blocked from installation.'
    }
}
$view.Close()
if (!$found) { throw 'Existing-service migration guard is missing.' }
if ($layoutGuard -ne $LayoutOnly.IsPresent) { throw 'Layout-only installation guard does not match the expected installer mode.' }
if ($localGuard -ne $UseThisComputersMicrophone.IsPresent) { throw 'The machine-bound local microphone upgrade guard does not match the requested installer mode.' }
if ($UseThisComputersMicrophone) {
    $view = $database.OpenView("SELECT Signature_ FROM AppSearch WHERE Property='PIULINK_LOCAL_MIC_SERVICE'")
    $view.Execute()
    $signature = $view.Fetch().StringData(1)
    $view.Close()
    $view = $database.OpenView("SELECT * FROM RegLocator WHERE Signature_='$signature'")
    $view.Execute()
    $locator = $view.Fetch()
    if (!$locator -or $locator.IntegerData(2) -ne 2 -or $locator.StringData(3) -ne 'SYSTEM\CurrentControlSet\Enum\ROOT\PIULINKVIRTUALMICROPHONE\0000' -or $locator.StringData(4) -ne 'Service') {
        throw 'Local microphone binding lookup is missing.'
    }
    $view.Close()
    $view = $database.OpenView('SELECT `Action`, `Sequence` FROM `InstallExecuteSequence`')
    $view.Execute()
    $sequence = @{}
    while ($record = $view.Fetch()) { $sequence[$record.StringData(1)] = $record.IntegerData(2) }
    $view.Close()
    if ($sequence['RemoveExistingProducts'] -le $sequence['InstallInitialize'] -or $sequence['RemoveExistingProducts'] -ge $sequence['InstallFiles']) {
        throw 'Local upgrade must fully remove the previous engine before installing the new files, within the rollback transaction.'
    }
    Write-Output 'PASS local upgrade guard, existing microphone binding and transactional engine replacement.'
}
$view = $database.OpenView('SELECT `Action`, `Type`, `Target` FROM `CustomAction`')
$view.Execute()
$actions = @()
$autoRegisterShare = $PublicPreview -and $packageVersion -ge [version]'0.2.229'
$displayActions = @{
    InstallBundledVirtualDisplay = @{Type = 0xC22; Command = '--msi-install-display [ProductCode]'}
    RollbackBundledVirtualDisplay = @{Type = 0xD22; Command = '--msi-rollback-display [ProductCode]'}
    CommitBundledVirtualDisplay = @{Type = 0xE62; Command = '--msi-commit-display [ProductCode]'}
    RemoveOwnedVirtualDisplay = @{Type = 0xE62; Command = '/remove-device "ROOT\DISPLAY\PIULINK"'}
}
while ($record = $view.Fetch()) {
    $action = $record.StringData(1)
    $actions += $action
    if ($displayActions.ContainsKey($action)) {
        $expected = $displayActions[$action]
        if (!$WithVirtualDisplay -or $record.IntegerData(2) -ne $expected.Type -or
            !$record.StringData(3).EndsWith($expected.Command, [StringComparison]::Ordinal)) {
            throw "Unexpected virtual display custom action: $action"
        }
    }
    if ($packageVersion -ge [version]'0.2.102') {
        if ($action -eq 'RegisterPiuLinkShareTarget' -and [bool]($record.IntegerData(2) -band 64) -ne $autoRegisterShare) {
            throw 'Unexpected ShareTarget registration failure policy.'
        }
        if ($action -in 'InstallBundledMicrophone','RollbackBundledMicrophone','CommitBundledMicrophone' -and
            !$record.StringData(3).Contains('[ProductCode]')) { throw "Missing microphone transaction identity: $action" }
    }
}
$view.Close()
$micActions = @('InstallBundledMicrophone','RollbackBundledMicrophone','CommitBundledMicrophone','RemoveOwnedMicrophoneDevice')
if ($microphoneFree -and ($actions | Where-Object { $_ -in $micActions })) { throw 'This installer must leave microphone devices alone.' }
if ($PublicPreview) {
    $view = $database.OpenView("SELECT `Condition` FROM `InstallExecuteSequence` WHERE `Action`='RegisterPiuLinkShareTarget'")
    $view.Execute()
    $expected = if ($autoRegisterShare) { 'NOT (REMOVE~="ALL") AND PIULINK_REGISTER_SHARE<>"0"' }
        else { 'NOT (REMOVE~="ALL") AND PIULINK_REGISTER_SHARE=1' }
    if ($view.Fetch().StringData(1) -ne $expected) {
        throw 'Unexpected ShareTarget registration condition for the public preview.'
    }
    $view.Close()
}
if ($packageVersion -ge [version]'0.2.229') {
    $view = $database.OpenView('SELECT `Root`, `Key`, `Value` FROM `Registry`')
    $view.Execute()
    $shellEntry = $false
    while ($record = $view.Fetch()) {
        if ($record.IntegerData(1) -eq 2 -and
            $record.StringData(2) -eq 'Software\Classes\*\shell\PiuLink.Send\command' -and
            $record.StringData(3) -eq '"[INSTALLFOLDER]PiuLink.Host.exe" --send "%1"') {
            $shellEntry = $true
        }
    }
    $view.Close()
    if (!$shellEntry) { throw 'The Host MSI must install the machine-wide Explorer file verb.' }
}
$requiredActions = @('RegisterPiuLinkShareTarget', 'UnregisterPiuLinkShareTarget')
if ($nativeMicrophone) { $requiredActions += @('InstallBundledMicrophone','RollbackBundledMicrophone','CommitBundledMicrophone') }
foreach ($requiredAction in $requiredActions) {
    if ($requiredAction -notin $actions) { throw "Share target custom action is missing: $requiredAction" }
}
if ($nativeMicrophone -or $WithVirtualDisplay) {
    $view = $database.OpenView('SELECT `Action`, `Sequence`, `Condition` FROM `InstallExecuteSequence`')
    $view.Execute()
    $order = @{}
    $conditions = @{}
    while ($record = $view.Fetch()) {
        $order[$record.StringData(1)] = $record.IntegerData(2)
        $conditions[$record.StringData(1)] = $record.StringData(3)
    }
    $view.Close()
    $sequence = @('InstallFiles')
    if ($nativeMicrophone) { $sequence += 'RollbackBundledMicrophone','InstallBundledMicrophone','CommitBundledMicrophone' }
    if ($WithVirtualDisplay) {
        $sequence += 'RollbackBundledVirtualDisplay','InstallBundledVirtualDisplay','CommitBundledVirtualDisplay','RemoveOwnedVirtualDisplay'
        if ($conditions['RemoveOwnedVirtualDisplay'] -ne 'Installed AND REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE AND PIULINK_DISPLAY_DEVICE_NAME="PiuLink Virtual Display"') {
            throw 'The virtual display removal must target the PiuLink-owned device only on complete uninstall.'
        }
        if ($conditions['InstallBundledVirtualDisplay'] -ne 'NOT (REMOVE~="ALL")' -or
            !$order.ContainsKey('StartServices') -or $order['InstallBundledVirtualDisplay'] -ge $order['StartServices']) {
            throw 'Virtual display provisioning must complete before starting the installed Host service.'
        }
        foreach ($action in $displayActions.Keys) {
            if ($action -notin $actions) { throw "Missing virtual display custom action: $action" }
        }
    }
    $sequence += 'InstallFinalize'
    $previous = 0
    foreach ($action in $sequence) {
        if ($order[$action] -le $previous) { throw "Unexpected MSI driver action order: $action" }
        $previous = $order[$action]
    }
    Write-Output 'PASS bundled driver install and rollback sequence.'
}
Write-Output 'PASS embedded engine, share target, service registration, migration guard, persistent identity, no nested installer or runtime config'
