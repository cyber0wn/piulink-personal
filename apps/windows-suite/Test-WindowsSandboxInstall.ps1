param([switch]$SkipInstaller)

$ErrorActionPreference = 'Stop'
if ($env:USERNAME -ne 'WDAGUtilityAccount' -or $PSScriptRoot -ine 'C:\PiuLinkQA\Input') {
    throw 'Run this check through the PiuLink Windows Sandbox configuration.'
}

$results = 'C:\PiuLinkQA\Results'
$report = [ordered]@{ Status = 'Starting'; Scope = 'InstallAndRestartService'; Started = (Get-Date).ToString('o') }
$receipt = Join-Path $results $(if ($SkipInstaller) { 'installed-suite-result.json' } else { 'install-result.json' })

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class NativeSuiteCheck {
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern IntPtr FindWindow(string className, string title);
    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")]
    public static extern IntPtr GetDlgItem(IntPtr window, int id);
    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")]
    public static extern bool PostMessage(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")]
    public static extern IntPtr SendMessage(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr SendMessageTimeout(IntPtr window, uint message, IntPtr capacity,
        StringBuilder text, uint flags, uint timeout, out IntPtr result);
    public static string ReadControlText(IntPtr window) {
        if (window == IntPtr.Zero) return "";
        var text = new StringBuilder(256);
        IntPtr result;
        return SendMessageTimeout(window, 0x000D, (IntPtr)text.Capacity, text, 3, 500, out result)
            == IntPtr.Zero ? "" : text.ToString();
    }
}
'@

function Wait-RustService {
    $deadline = (Get-Date).AddSeconds(35)
    do {
        $service = Get-CimInstance Win32_Service -Filter "Name='PiuLinkRustStream'"
        if ($service.State -eq 'Running' -and $service.StartMode -eq 'Auto' -and $service.ProcessId) {
            return $service.ProcessId
        }
        Start-Sleep -Milliseconds 500
    } until ((Get-Date) -ge $deadline)
    throw 'The automatic Rust service did not start.'
}

function Wait-NativeWindow([string]$Class, [string]$Title, [int]$Seconds) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    do {
        $window = [NativeSuiteCheck]::FindWindow($Class, $Title)
        if ($window -ne [IntPtr]::Zero -and [NativeSuiteCheck]::IsWindowVisible($window)) { return $window }
        Start-Sleep -Milliseconds 150
    } until ((Get-Date) -ge $deadline)
    throw "Missing window: $Title"
}

function Wait-ControllerProcess([string]$Path) {
    $deadline = (Get-Date).AddSeconds(30)
    do {
        foreach ($candidate in Get-Process -Name 'PiuLink.Client.Rust' -ErrorAction SilentlyContinue) {
            if ($candidate.Path -ieq $Path -and $candidate.MainWindowHandle -ne [IntPtr]::Zero -and
                $candidate.MainWindowTitle -in 'PiuLink','PiuLink 控制端') { return $candidate }
        }
        Start-Sleep -Milliseconds 200
    } until ((Get-Date) -ge $deadline)
    throw 'The installed Rust controller did not show its main window.'
}

function Confirm-HostPage([IntPtr]$Window) {
    Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
    $target = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, '安全与授权')
    $deadline = (Get-Date).AddSeconds(30)
    do {
        $rootElement = [System.Windows.Automation.AutomationElement]::FromHandle($Window)
        $tab = $rootElement.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $target)
        if ($tab -and !$tab.Current.IsOffscreen) { return }
        Start-Sleep -Milliseconds 300
    } until ((Get-Date) -ge $deadline)
    throw 'Host activation did not show the Security and Authorization tab.'
}

function Click-NativeButton([IntPtr]$Window, [int]$Id) {
    $button = [NativeSuiteCheck]::GetDlgItem($Window, $Id)
    if ($button -eq [IntPtr]::Zero -or ![NativeSuiteCheck]::IsWindowVisible($button) -or
        ![NativeSuiteCheck]::PostMessage($button, 0x00F5, [IntPtr]::Zero, [IntPtr]::Zero)) {
        throw "The controller did not expose button $Id."
    }
}

try {
    $report | ConvertTo-Json | Set-Content -LiteralPath $receipt -Encoding utf8
    $expected = (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'suite-version.txt') -Raw).Trim()
    $bundle = Join-Path $PSScriptRoot 'PiuLink-Windows.exe'
    $log = Join-Path $results 'suite-install.log'
    if (!$SkipInstaller) {
        $installation = Start-Process -FilePath $bundle -ArgumentList "-quiet -norestart -log $log" -WindowStyle Hidden -PassThru
        $installation.WaitForExit()
        $report.InstallerExitCode = $installation.ExitCode
        if ($installation.ExitCode -notin 0, 3010) { throw "Suite installer exited $($installation.ExitCode)." }
        $report.GuestRestartRequired = $installation.ExitCode -eq 3010
    } else {
        $report.Scope = 'VerifyInstalledSuite'
    }
    $paths = 'HKLM:/Software/Microsoft/Windows/CurrentVersion/Uninstall/*',
        'HKLM:/Software/WOW6432Node/Microsoft/Windows/CurrentVersion/Uninstall/*'
    $suite = @(Get-ItemProperty $paths -ErrorAction SilentlyContinue | Where-Object DisplayName -eq 'PiuLink Windows')
    if ($suite.Count -ne 1 -or $suite[0].DisplayVersion -ne $expected) { throw "Expected suite $expected." }
    $report.SuiteVersion = $suite[0].DisplayVersion
    $root = Join-Path $env:ProgramFiles 'ATIPiu Labs'
    foreach ($path in 'PiuLink Host/engine/piulink-stream-host.exe', 'PiuLink Client/PiuLink.Client.Rust.exe',
        'PiuLink Client/PiuLink-Stream-Rust.exe', 'PiuLink Client/piulink.exe') {
        if (!(Test-Path -LiteralPath (Join-Path $root $path) -PathType Leaf)) { throw "Missing installed component $path." }
    }
    if ([version]$expected -ge [version]'0.2.247') {
        $directoryTransfer = Join-Path $root 'PiuLink Host/piulink_file_transfer.dll'
        if (!(Test-Path -LiteralPath $directoryTransfer -PathType Leaf)) {
            throw 'The installed Host is missing the native directory-transfer component.'
        }
        $report.NativeDirectoryTransferSha256 = (Get-FileHash -LiteralPath $directoryTransfer).Hash
    }
    foreach ($path in 'PiuLink Client/PiuLink.Client.exe', 'PiuLink Client/coreclr.dll', 'PiuLink Client/moonlight-qt') {
        if (Test-Path -LiteralPath (Join-Path $root $path)) { throw "Unexpected legacy client component $path." }
    }
    $cli = Join-Path $root 'PiuLink Client/piulink.exe'
    $help = & $cli --help
    if ($LASTEXITCODE -ne 0 -or ($help -join "`n") -notmatch 'stream') { throw 'The native Windows client CLI did not start.' }
    $client = Join-Path $root 'PiuLink Client/PiuLink.Client.Rust.exe'
    $shell = New-Object -ComObject WScript.Shell
    $desktop = $shell.SpecialFolders.Item('AllUsersDesktop')
    $menu = $shell.SpecialFolders.Item('AllUsersPrograms')
    foreach ($path in (Join-Path $desktop 'PiuLink.lnk'), (Join-Path $menu 'PiuLink/PiuLink.lnk')) {
        if (!(Test-Path -LiteralPath $path) -or $shell.CreateShortcut($path).TargetPath -ine $client) {
            throw "The integrated shortcut does not launch the Rust client: $path."
        }
    }
    Start-Process -FilePath (Join-Path $desktop 'PiuLink.lnk')
    $process = Wait-ControllerProcess $client
    $controller = $process.MainWindowHandle
    $modernController = $process.MainWindowTitle -eq 'PiuLink'
    $report.NativeClient = $process.Path
    [void][NativeSuiteCheck]::PostMessage($controller, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
    if (!$process.WaitForExit(8000)) { throw 'The native controller did not close before the activation check.' }
    if ((Get-Service -Name SunshineService -ErrorAction SilentlyContinue) -or
        (Test-Path -LiteralPath (Join-Path $root 'PiuLink Host/engine/sunshine.exe'))) {
        throw 'The clean installation deployed a legacy Sunshine executable or service.'
    }
    $report.FirstService = Wait-RustService
    Restart-Service -Name PiuLinkRustStream
    $report.RestartedService = Wait-RustService
    if ($report.FirstService -eq $report.RestartedService) { throw 'The service process did not restart.' }
    $hostBinary = Join-Path $root 'PiuLink Host/PiuLink.Host.exe'
    Start-Process -FilePath $hostBinary -ArgumentList '--access'
    if ($modernController) {
        $activation = Wait-ControllerProcess $client
        Confirm-HostPage $activation.MainWindowHandle
        $report.DefaultHostAccessPage = $true
        [void][NativeSuiteCheck]::PostMessage($activation.MainWindowHandle, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
        if (!$activation.WaitForExit(8000)) { throw 'The default controller did not exit before the classic UI check.' }
        Start-Process -FilePath $client -ArgumentList '--classic-ui','--local-access'
    }
    $access = Wait-NativeWindow 'PiuLinkNativeSettings' 'PiuLink · 允许连接本机' 30
    [uint32]$controllerPid = 0
    [void][NativeSuiteCheck]::GetWindowThreadProcessId($access, [ref]$controllerPid)
    if ((Get-Process -Id $controllerPid).Path -ine $client) { throw 'Local access did not open the native controller.' }
    $report.NativeLocalAccess = $true
    if ([version]$expected -ge [version]'0.2.244') {
        Click-NativeButton $access 551
        $deadline = (Get-Date).AddSeconds(18)
        $listed = $null
        do {
            $status = [NativeSuiteCheck]::ReadControlText([NativeSuiteCheck]::GetDlgItem($access, 552))
            if ($status -match '^已读取 (\d+) 台授权设备。$') {
                $list = [NativeSuiteCheck]::GetDlgItem($access, 660)
                if ($list -ne [IntPtr]::Zero -and [NativeSuiteCheck]::IsWindowVisible($list)) {
                    $count = [NativeSuiteCheck]::SendMessage($list, 0x018B, [IntPtr]::Zero, [IntPtr]::Zero).ToInt32()
                    if ($count -eq [int]$Matches[1]) { $listed = $count; break }
                }
            }
            Start-Sleep -Milliseconds 250
        } until ((Get-Date) -ge $deadline)
        if ($null -eq $listed) { throw 'The native controller did not receive the installed Host authorized-device list.' }
        $report.NativeAuthorizedDeviceCount = $listed
    }
    $controller = Wait-NativeWindow 'PiuLinkRustClient' 'PiuLink 控制端' 10
    [void][NativeSuiteCheck]::PostMessage($access, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 250
    Click-NativeButton $controller 118
    Start-Sleep -Milliseconds 250
    Click-NativeButton $controller 113
    $settings = Wait-NativeWindow 'PiuLinkNativeSettings' 'PiuLink · 应用设置' 15
    $deadline = (Get-Date).AddSeconds(12)
    do {
        $combo = [NativeSuiteCheck]::GetDlgItem($settings, 509)
        $count = [NativeSuiteCheck]::SendMessage($combo, 0x0146, [IntPtr]::Zero, [IntPtr]::Zero).ToInt32()
        if ($count -ge 13) { break }
        Start-Sleep -Milliseconds 250
    } until ((Get-Date) -ge $deadline)
    if ($count -lt 13) { throw 'The native settings did not receive the installed Host language list.' }
    $report.LocalHostLanguageChoices = $count
    [void][NativeSuiteCheck]::PostMessage($settings, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 250
    Click-NativeButton $controller 116
    $deadline = (Get-Date).AddSeconds(10)
    do {
        $mapping = [NativeSuiteCheck]::FindWindow('#32770', 'PiuLink keyboard mappings')
        if ($mapping -eq [IntPtr]::Zero) {
            $mapping = [NativeSuiteCheck]::FindWindow('#32770', 'PiuLink 键盘按键映射')
        }
        if ($mapping -ne [IntPtr]::Zero -and [NativeSuiteCheck]::IsWindowVisible($mapping)) { break }
        Start-Sleep -Milliseconds 150
    } until ((Get-Date) -ge $deadline)
    if ($mapping -eq [IntPtr]::Zero -or ![NativeSuiteCheck]::IsWindowVisible($mapping)) {
        throw 'The native controller did not open keyboard mappings.'
    }
    [uint32]$mappingPid = 0
    [void][NativeSuiteCheck]::GetWindowThreadProcessId($mapping, [ref]$mappingPid)
    $player = Join-Path $root 'PiuLink Client/PiuLink-Stream-Rust.exe'
    if ((Get-Process -Id $mappingPid).Path -ine $player) { throw 'Keyboard mappings did not open in the installed Rust player.' }
    $report.NativeKeyboardMappings = $true
    [void][NativeSuiteCheck]::PostMessage($mapping, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
    [void][NativeSuiteCheck]::PostMessage($controller, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
    $report.Status = 'Passed'
} catch {
    $report.Status = 'Failed'
    $report.Error = $_.Exception.Message
    exit 1
} finally {
    $report.Completed = (Get-Date).ToString('o')
    $report | ConvertTo-Json | Set-Content -LiteralPath $receipt -Encoding utf8
}
