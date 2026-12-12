[CmdletBinding()]
param([switch]$Inspect, [switch]$Uninstall, [switch]$ClearUserData)
$ErrorActionPreference = 'Stop'
$programs = [Environment]::GetFolderPath('ProgramFiles')
$local = [Environment]::GetFolderPath('LocalApplicationData')
function Get-RoleRoot($role) {
    $registered = (Get-ItemProperty -LiteralPath "HKLM:\Software\ATIPiu Labs\PiuLink $role" -ErrorAction SilentlyContinue).InstallLocation
    if ($registered) { return $registered.TrimEnd('\') }
    Join-Path $programs "ATIPiu Labs\PiuLink $role"
}
$hostRoot = Get-RoleRoot 'Host'
$clientRoot = Get-RoleRoot 'Client'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$serviceFiles = @{
    PiuLinkRustStream = @("$hostRoot\engine\piulink-stream-service.exe")
    SunshineService = @("$hostRoot\engine\tools\PiuLink.Engine.Service.exe","$hostRoot\engine\tools\sunshinesvc.exe")
}
$keys = @('HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*','HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*')

function Get-OwnedService([string]$Name) {
    foreach ($key in $serviceFiles.Keys) {
        if ($Name -and $key -ne $Name) { continue }
        $service = Get-CimInstance Win32_Service -Filter "Name='$key'"
        if ($service -and $service.PathName.Trim().Trim('"') -in $serviceFiles[$key]) { $service }
    }
}
function Assert-HostServiceOwnership {
    $modern = Get-CimInstance Win32_Service -Filter "Name='PiuLinkRustStream'"
    if ($modern -and !(Get-OwnedService 'PiuLinkRustStream')) {
        throw 'PiuLinkRustStream 指向其他安装位置，已停止清理。'
    }
    $legacy = Get-CimInstance Win32_Service -Filter "Name='SunshineService'"
    if (!$legacy -or (Get-OwnedService 'SunshineService')) { return }
    # Check the registered MSI component, including after the service itself was removed.
    $installer = New-Object -ComObject WindowsInstaller.Installer
    foreach ($item in $installer.ProductsEx('','',4)) {
        if ($item.InstallProperty('ProductName') -ne 'PiuLink Host' -or
            $item.InstallProperty('Publisher') -ne 'ATIPiu Labs') { continue }
        $component = $installer.ComponentPath($item.ProductCode(),'{39360C2C-30A1-4AE7-A9CD-D2EA4C2764B3}')
        if ($component -ne $serviceFiles.PiuLinkRustStream[0]) {
            throw '旧版 Host 与其他 SunshineService 共存，请先修复 Host 安装记录。'
        }
    }
}
function Get-OwnedProcesses {
    Get-CimInstance Win32_Process | Where-Object {
        $_.ExecutablePath -and ($_.ExecutablePath.StartsWith($hostRoot+'\',[StringComparison]::OrdinalIgnoreCase) -or
            $_.ExecutablePath.StartsWith($clientRoot+'\',[StringComparison]::OrdinalIgnoreCase))
    }
}
function Get-Startup {
    $cmd = (Get-ItemProperty -LiteralPath $runKey -ErrorAction SilentlyContinue).'PiuLink Host'
    return $cmd -in @("""$hostRoot\PiuLink.Host.exe""","""$hostRoot\PiuLink.Host.exe"" --silent","""$hostRoot\PiuLink.Host.exe"" --sign-in")
}
function Get-Suite {
    Get-ItemProperty $keys -ErrorAction SilentlyContinue | Where-Object {
        $_.DisplayName -eq 'PiuLink Windows' -and $_.Publisher -eq 'ATIPiu Labs' -and
        $_.BundleUpgradeCode -contains '{F64CE4C2-4931-47CE-91CA-4E3760AA1CA5}'
    }
}
function Assert-PlainPath($path) {
    for ($node = [IO.Path]::GetFullPath($path); $node; $node = [IO.Path]::GetDirectoryName($node)) {
        $item = Get-Item -Force -LiteralPath $node -ErrorAction SilentlyContinue
        if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "路径含有链接，已停止清理：$node" }
    }
}
function Remove-UserFolders {
    foreach ($relative in @('ATIPiu Labs\PiuLink Host','ATIPiu Labs\PiuLink Client','PiuLink\GameStream','PiuLink\Invitations','PiuLink\Installers','PiuLink\Updates','PiuLink\send-queue')) {
        $path = [IO.Path]::GetFullPath((Join-Path $local $relative))
        if (!$path.StartsWith($local+'\',[StringComparison]::OrdinalIgnoreCase)) { throw '用户目录无效' }
        Assert-PlainPath $path
        if (!(Test-Path -LiteralPath $path)) { continue }
        $pending = New-Object 'System.Collections.Generic.Stack[string]'
        $pending.Push($path)
        while ($pending.Count) {
            foreach ($item in Get-ChildItem -Force -LiteralPath $pending.Pop()) {
                if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "文件夹含有链接，已保留：$relative" }
                if ($item.PSIsContainer) { $pending.Push($item.FullName) }
            }
        }
        Remove-Item -LiteralPath $path -Recurse -Force
    }
    foreach ($key in @('HKCU:\Software\ATIPiu Labs\PiuLink Host','HKCU:\Software\ATIPiu Labs\PiuLink Client')) {
        if (Test-Path -LiteralPath $key) { Remove-Item -LiteralPath $key -Recurse }
    }
}
# The elevated process resolves the receiver root from the MSI registration.
$receiverFirewallRules = {
    param([switch]$Remove, [string]$Root)
    $ErrorActionPreference = 'Stop'
    if (!$Root) {
        $Root = (Get-ItemProperty -LiteralPath 'HKLM:\Software\ATIPiu Labs\PiuLink Client' -ErrorAction SilentlyContinue).InstallLocation
        if (!$Root) { $Root = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'ATIPiu Labs\PiuLink Client' }
    }
    $programs = @('PiuLink.Client.Rust.exe','PiuLink-Stream-Rust.exe','moonlight-qt\PiuLink-Stream.exe','moonlight-qt\PiuLink-Moonlight.exe',
                  'third_party\moonlight\PiuLink-Moonlight.exe') | ForEach-Object { Join-Path $root $_ }
    foreach ($rule in Get-NetFirewallRule -PolicyStore PersistentStore) {
        if ($rule.Direction -ne 'Inbound' -or $rule.Action -ne 'Allow' -or
            $rule.Name -notmatch '^(TCP|UDP) Query User\{[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\}(?<exe>.+)$') { continue }
        $exe = $Matches.exe
        if ($exe -notin $programs) { continue }
        $application = $rule | Get-NetFirewallApplicationFilter
        if ($application.Program -ne $exe) { continue }
        if ($Remove) { $rule | Remove-NetFirewallRule -Confirm:$false }
        else { $rule.Name }
    }
}
function Remove-ReceiverFirewallRules {
    if (!@(& $receiverFirewallRules -Root $clientRoot).Count) { return }
    $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        & $receiverFirewallRules -Remove
    } else {
        # Resolve the registered location before MSI removes the registration.
        $shell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
        $command = '& {' + $receiverFirewallRules.ToString() + '} -Remove'
        $process = Start-Process -FilePath $shell -ArgumentList '-NoProfile','-NonInteractive','-Command',('"'+$command+'"') -Verb RunAs -WindowStyle Hidden -Wait -PassThru
        if ($process.ExitCode) { throw 'Windows 未能清除 PiuLink 的防火墙放行记录。请重试卸载与清理。' }
    }
}
function Get-Inventory {
    [pscustomobject]@{ Suite = @(Get-Suite).Count; Processes = @(Get-OwnedProcesses).Count
        Service = [bool](Get-OwnedService); Startup = [bool](Get-Startup)
        ReceiverFirewallRules = @(& $receiverFirewallRules -Root $clientRoot).Count
        EngineProgram = [bool]@('piulink-stream-host.exe','PiuLink.Engine.exe' | Where-Object { Test-Path -LiteralPath (Join-Path "$hostRoot\engine" $_) })
        HostProgram = Test-Path -LiteralPath "$hostRoot\PiuLink.Host.exe"
        ClientProgram = [bool]@('PiuLink.Client.Rust.exe','PiuLink-Stream-Rust.exe','PiuLink.Client.exe' |
            Where-Object { Test-Path -LiteralPath (Join-Path $clientRoot $_) }) }
}
function Remove-RegisteredRoles {
    # Windows Installer retains product registrations independently of the Apps list.
    $installer = New-Object -ComObject WindowsInstaller.Installer
    foreach ($item in $installer.ProductsEx('','',4)) {
        $name = $item.InstallProperty('ProductName')
        if ($name -notin 'PiuLink Host','PiuLink Client') { continue }
        if ($item.InstallProperty('Publisher') -ne 'ATIPiu Labs') { continue }
        if ($name -eq 'PiuLink Host') { Assert-HostServiceOwnership }
        $id = $item.ProductCode()
        $msi = Join-Path ([Environment]::SystemDirectory) 'msiexec.exe'
        $result = Start-Process -FilePath $msi -ArgumentList '/x',$id,'/quiet','/norestart','MSIDISABLERMRESTART=1' -Wait -PassThru -WindowStyle Hidden
        if ($result.ExitCode -eq 3010) { throw 'Windows 要求重新启动。重启后请再次检查。' }
        if ($result.ExitCode -notin 0,1605) { throw "卸载 $name 失败（$($result.ExitCode)）。" }
    }
}
function Remove-Product {
    Assert-HostServiceOwnership
    $suites = @(Get-Suite)
    if ($suites.Count -gt 1) { throw '检测到多条安装记录，请先修复安装。' }
    Remove-ReceiverFirewallRules
    if ($suites.Count) {
        $bundle = $suites[0]
        $id = $bundle.PSChildName
        $version = [version]$bundle.DisplayVersion
        if ($id -notmatch '^\{[\da-f-]{36}\}$') { throw '安装记录无效。' }
        $expected = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) "Package Cache\$id\PiuLink-Windows-$version-win-x64.exe"
        Assert-PlainPath $expected
        if ($bundle.BundleCachePath -ne $expected -or !(Test-Path -LiteralPath $expected -PathType Leaf)) { throw '原卸载程序缺失。请用对应版本的 PiuLink 安装包修复，然后再卸载。' }
        $exitCode = (Start-Process -FilePath $expected -ArgumentList '/uninstall','/quiet','/norestart' -PassThru -Wait -WindowStyle Hidden).ExitCode
        if ($exitCode -notin 0,3010) { throw "Windows 卸载未完成（$exitCode）。" }
        if ($exitCode -eq 3010) { throw 'Windows 要求重新启动。重启后请再次检查。' }
    }
    Remove-RegisteredRoles
    foreach ($service in Get-OwnedService) {
        $serviceName = $service.Name
        foreach ($action in 'stop','delete') {
            if (!(Get-OwnedService $serviceName)) { break }
            $p = Start-Process -FilePath "$env:SystemRoot\System32\sc.exe" -Verb RunAs -ArgumentList $action,$serviceName -WindowStyle Hidden -PassThru -Wait
            if ($p.ExitCode -ne 0 -and !($action -eq 'stop' -and $p.ExitCode -eq 1062)) { throw "Windows 服务清理失败（$($p.ExitCode)）。" }
        }
    }
    foreach ($record in Get-OwnedProcesses) {
        $process = Get-Process -Id $record.ProcessId -ErrorAction SilentlyContinue
        if ($process -and $process.Path -eq $record.ExecutablePath) { $process.Kill(); $process.WaitForExit(5000) | Out-Null }
    }
    if (Get-Startup) { Remove-ItemProperty -LiteralPath $runKey -Name 'PiuLink Host' }
    $after = Get-Inventory
    if ($after.ReceiverFirewallRules) { throw '仍有 PiuLink 接收端防火墙放行记录，请重试卸载与清理。' }
    if ($after.Service -or $after.Processes -or $after.Startup -or $after.Suite -or $after.EngineProgram -or $after.HostProgram -or $after.ClientProgram) {
        throw '仍有 PiuLink 注册项或程序文件。若第三方卸载工具已删除安装记录，请用整合版安装包修复，然后再卸载。'
    }
    if ($ClearUserData) { Remove-UserFolders }
    $after
}
if ($Inspect) { Get-Inventory; return }
if ($Uninstall) { Remove-Product; return }
Add-Type -AssemblyName System.Windows.Forms
$ask = [Windows.Forms.MessageBox]::Show("将卸载 PiuLink 并检查后台服务、进程、开机启动项和防火墙放行记录。正在进行的远控会断开。继续吗？",'卸载与清理','OKCancel','Question','Button2')
if ($ask -ne 'OK') { return }
$data = [Windows.Forms.MessageBox]::Show("同时删除当前 Windows 用户的 PiuLink 设置、保存的电脑、客户端身份和下载缓存？选择「否」可在重装后继续使用。主机配对、备份和显示恢复记录会保留。",'清理个人数据','YesNoCancel','Question','Button2')
if ($data -eq 'Cancel') { return }
$ClearUserData = $data -eq 'Yes'
try { $null = Remove-Product; [void][Windows.Forms.MessageBox]::Show('已卸载。已检查 PiuLink 后台进程、服务、当前用户开机启动项及接收端防火墙放行记录。','PiuLink') }
catch { [void][Windows.Forms.MessageBox]::Show($_.Exception.Message,'清理未完成','OK','Warning'); exit 1 }
