[CmdletBinding()]
param(
    [switch]$Windows,
    [switch]$Android,
    [switch]$SkipBuild,
    [switch]$SkipGitHub,
    [switch]$SkipSite,
    [switch]$SkipVps,
    [switch]$SkipQuark,
    [switch]$SkipPush,
    [switch]$DryRun,
    [string]$RustEngineDir,
    [string]$PrebuiltShareDir,
    [string]$AndroidSigningDir,
    [string]$OutputDir,
    [string]$VpsHost = 'atipiu-vps',
    [string]$QuarkCli,
    [string]$QuarkArchiveScript,
    [string]$NotesFile
)

$ErrorActionPreference = 'Stop'

# Default to releasing both Windows and Android when neither switch is specified.
if (-not $Windows -and -not $Android) {
    $Windows = $true
    $Android = $true
}

$RepoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$ParentWork = [IO.Path]::GetFullPath((Join-Path $RepoRoot '..'))

function Write-Phase([string]$Message) {
    Write-Host "`n=== $Message ===" -ForegroundColor Cyan
}

function Initialize-ToolchainEnvironment {
    $cleanedEntries = @()
    foreach ($entry in (($env:PATH -replace '"', '') -split ';')) {
        $trimmed = $entry.Trim()
        if ($trimmed -and $trimmed -notmatch '\\Microsoft\\WindowsApps\\?$') {
            $cleanedEntries += $trimmed
        }
    }

    $candidates = @(
        (Join-Path $env:USERPROFILE '.cargo\bin'),
        'C:\Program Files\PowerShell\7',
        (Join-Path $env:USERPROFILE 'miniforge3'),
        (Join-Path $env:USERPROFILE 'miniconda3')
    )
    $prepend = @($candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Container })
    $env:PATH = (($prepend + $cleanedEntries) | Select-Object -Unique) -join ';'

    if (-not $env:PYTHON -or $env:PYTHON -match 'WindowsApps' -or -not (Test-Path -LiteralPath $env:PYTHON -PathType Leaf)) {
        $pyExe = $null
        foreach ($dir in $prepend + $cleanedEntries) {
            $candidate = Join-Path $dir 'python.exe'
            if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                $pyExe = $candidate
                break
            }
        }
        if ($pyExe) {
            $env:PYTHON = $pyExe
        }
    }

    if ([string]::IsNullOrWhiteSpace($env:PIULINK_RUST_CACHE_ROOT)) {
        $userCache = [Environment]::GetEnvironmentVariable('PIULINK_RUST_CACHE_ROOT', 'User')
        if (-not [string]::IsNullOrWhiteSpace($userCache)) {
            $env:PIULINK_RUST_CACHE_ROOT = $userCache
        } else {
            $defaultCache = Join-Path $RepoRoot 'work\.rust-target-cache'
            if (Test-Path -LiteralPath (Join-Path $ParentWork '.rust-target-cache')) {
                $defaultCache = Join-Path $ParentWork '.rust-target-cache'
            }
            $env:PIULINK_RUST_CACHE_ROOT = $defaultCache
        }
    }
    New-Item -ItemType Directory -Force -Path $env:PIULINK_RUST_CACHE_ROOT | Out-Null
}

function Resolve-HostVersion {
    $csproj = Join-Path $RepoRoot 'apps\windows-host\src\PiuLink.Host\PiuLink.Host.csproj'
    [xml]$xml = Get-Content -LiteralPath $csproj -Raw
    return $xml.SelectSingleNode('/Project/PropertyGroup/Version').InnerText.Trim()
}

function Resolve-ClientVersion {
    $verFile = Join-Path $RepoRoot 'apps\windows-client\rust-client\installer-version.txt'
    return (Get-Content -LiteralPath $verFile -Raw).Trim()
}

function Resolve-AndroidVersion {
    $gradle = Join-Path $RepoRoot 'piulink-android\app\build.gradle'
    $raw = Get-Content -LiteralPath $gradle -Raw
    $name = if ($raw -match 'versionName\s+"([^"]+)"') { $Matches[1] } else { throw 'Cannot parse Android versionName.' }
    $code = if ($raw -match 'versionCode\s*=\s*(\d+)') { $Matches[1] } else { '' }
    return @{ Name = $name; Code = $code }
}

function Resolve-DefaultInputDir([string[]]$Candidates, [string]$Label) {
    foreach ($dir in $Candidates) {
        if (-not [string]::IsNullOrWhiteSpace($dir) -and (Test-Path -LiteralPath $dir -PathType Container)) {
            return (Resolve-Path -LiteralPath $dir).Path
        }
    }
    if ($DryRun) {
        return $Candidates[0]
    }
    throw "Cannot locate $Label. Pass it explicitly."
}

function Sync-AndroidSigningFiles([string]$SourceDir) {
    if ([string]::IsNullOrWhiteSpace($SourceDir)) { return }
    $androidRoot = Join-Path $RepoRoot 'piulink-android'
    foreach ($name in 'local.properties', 'keystore.properties') {
        $src = Join-Path $SourceDir $name
        $dst = Join-Path $androidRoot $name
        if ((Test-Path -LiteralPath $src -PathType Leaf) -and -not (Test-Path -LiteralPath $dst -PathType Leaf)) {
            Copy-Item -LiteralPath $src -Destination $dst -Force
        }
    }
}

function Find-LlvmNm([string]$AndroidRoot) {
    $sdk = $env:ANDROID_HOME
    $localProps = Join-Path $AndroidRoot 'local.properties'
    if (Test-Path -LiteralPath $localProps -PathType Leaf) {
        $line = Get-Content -LiteralPath $localProps | Where-Object { $_ -like 'sdk.dir=*' } | Select-Object -First 1
        if ($line) { $sdk = $line.Substring(8).Replace('\:', ':').Replace('\\', '\') }
    }
    if (-not $sdk) { return $null }
    $ndkBase = Join-Path $sdk 'ndk'
    if (-not (Test-Path -LiteralPath $ndkBase -PathType Container)) { return $null }
    $ndk = Get-ChildItem -LiteralPath $ndkBase -Directory | Sort-Object Name -Descending | Select-Object -First 1
    if (-not $ndk) { return $null }
    $nm = Join-Path $ndk.FullName 'toolchains\llvm\prebuilt\windows-x86_64\bin\llvm-nm.exe'
    if (Test-Path -LiteralPath $nm -PathType Leaf) { return $nm }
    return $null
}

function Build-AndroidRelease([string]$StageDir, [string]$AndroidVersion, [string]$SigningDir) {
    $androidRoot = Join-Path $RepoRoot 'piulink-android'
    Sync-AndroidSigningFiles $SigningDir

    Push-Location $androidRoot
    try {
        $gradle = '.\gradlew.bat'
        & $gradle :app:verifyReleaseSigningConfiguration :app:testNonRootReleaseUnitTest :app:lintNonRootRelease --console=plain
        if ($LASTEXITCODE -ne 0) { throw 'Android preflight verification failed.' }

        # Fast-fail gate: build arm64-v8a first and verify NativeTunnel JNI exports before 4-ABI universal build.
        & $gradle -PpiulinkAbi=arm64-v8a :app:assembleNonRootRelease --console=plain
        if ($LASTEXITCODE -ne 0) { throw 'Android arm64-v8a build failed.' }
        $armName = "PiuLink-Android-$AndroidVersion-nonRoot-arm64-v8a-release.apk"
        $armSrc = Join-Path $androidRoot "app\build\outputs\apk\nonRoot\release\$armName"
        $armDst = Join-Path $StageDir $armName
        Copy-Item -LiteralPath $armSrc -Destination $armDst -Force
        & (Join-Path $RepoRoot 'tools\Get-VerifiedAndroidRelease.ps1') -ApkPath $armDst -Architecture arm64-v8a
        if ($LASTEXITCODE -ne 0) { throw 'Android arm64-v8a verification failed.' }

        $nm = Find-LlvmNm $androidRoot
        if ($nm) {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $zip = [System.IO.Compression.ZipFile]::OpenRead($armDst)
            $tmpSo = Join-Path ([IO.Path]::GetTempPath()) ("libmoonlight-core-" + [guid]::NewGuid() + ".so")
            try {
                $entry = $zip.GetEntry('lib/arm64-v8a/libmoonlight-core.so')
                if ($null -eq $entry) { throw 'lib/arm64-v8a/libmoonlight-core.so missing in APK.' }
                [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $tmpSo, $true)
                $syms = @(& $nm -D $tmpSo | Select-String 'Java_com_limelight_piulink_NativeTunnel_')
                if ($syms.Count -lt 9) {
                    throw "Fast-fail check: expected 9 NativeTunnel JNI exports in libmoonlight-core.so, found $($syms.Count)."
                }
            } finally {
                $zip.Dispose()
                Remove-Item -LiteralPath $tmpSo -Force -ErrorAction SilentlyContinue
            }
        }

        & $gradle :app:assembleNonRootRelease --console=plain
        if ($LASTEXITCODE -ne 0) { throw 'Android universal build failed.' }
        $uniName = "PiuLink-Android-$AndroidVersion-nonRoot-universal-release.apk"
        $uniSrc = Join-Path $androidRoot "app\build\outputs\apk\nonRoot\release\$uniName"
        $uniDst = Join-Path $StageDir $uniName
        Copy-Item -LiteralPath $uniSrc -Destination $uniDst -Force
        & (Join-Path $RepoRoot 'tools\Get-VerifiedAndroidRelease.ps1') -ApkPath $uniDst -Architecture universal
        if ($LASTEXITCODE -ne 0) { throw 'Android universal verification failed.' }
    } finally {
        Pop-Location
    }
}

function Build-WindowsRelease(
    [string]$OutBase,
    [string]$StageDir,
    [string]$HostVersion,
    [string]$ClientVersion,
    [string]$EngineDir,
    [string]$ShareDir
) {
    $hostOut = Join-Path $OutBase 'host-msi'
    $clientOut = Join-Path $OutBase 'client-msi'
    $suiteOut = Join-Path $OutBase 'suite-out'
    $suiteVerify = Join-Path $OutBase 'suite-verify'
    New-Item -ItemType Directory -Force -Path $hostOut, $clientOut, $suiteOut | Out-Null

    $staleDirect = Join-Path $RepoRoot 'work\direct-tunnel-build\piulink-direct.exe'
    Remove-Item -LiteralPath $staleDirect -Force -ErrorAction SilentlyContinue

    $pwshExe = (Get-Command pwsh.exe -ErrorAction SilentlyContinue).Source
    if (-not $pwshExe) { $pwshExe = 'pwsh.exe' }

    & dotnet build (Join-Path $RepoRoot 'apps\windows-host\installers\PiuLink.Host.Setup\PiuLink.Host.Setup.wixproj') `
        -c Release -o $hostOut `
        -p:PiuLinkPublicPreview=1 `
        "-p:PiuLinkRustEngineDirectory=$EngineDir" `
        "-p:PiuLinkPrebuiltShareDirectory=$ShareDir" `
        "-p:PiuLinkPowerShellExecutable=$pwshExe" `
        -p:NuGetAudit=false
    if ($LASTEXITCODE -ne 0) { throw 'Windows Host MSI build failed.' }

    & dotnet build (Join-Path $RepoRoot 'apps\windows-client\installers\PiuLink.Client.Setup\PiuLink.Client.Setup.wixproj') `
        -c Release -o $clientOut -p:NuGetAudit=false
    if ($LASTEXITCODE -ne 0) { throw 'Windows Client MSI build failed.' }

    $hostMsi = Join-Path $hostOut 'zh-CN\PiuLink.Host.Setup.msi'
    $clientMsi = Join-Path $clientOut "zh-CN\PiuLink-Client-$ClientVersion-win-x64.msi"
    & (Join-Path $RepoRoot 'apps\windows-suite\Build-WindowsSuite.ps1') `
        -HostMsi $hostMsi -ClientMsi $clientMsi -SuiteVersion $HostVersion -OutputDirectory $suiteOut
    if ($LASTEXITCODE -ne 0) { throw 'Windows Suite bundle build failed.' }

    $bundleName = "PiuLink-Windows-$HostVersion-win-x64.exe"
    $bundlePath = Join-Path $suiteOut $bundleName
    if (Test-Path -LiteralPath $suiteVerify) {
        Remove-Item -LiteralPath $suiteVerify -Recurse -Force
    }
    & (Join-Path $RepoRoot 'apps\windows-suite\Test-WindowsSuite.ps1') `
        -Bundle $bundlePath -HostMsi $hostMsi -ClientMsi $clientMsi -WorkDirectory $suiteVerify
    if ($LASTEXITCODE -ne 0) { throw 'Windows Suite verification failed.' }

    Copy-Item -LiteralPath $bundlePath -Destination (Join-Path $StageDir $bundleName) -Force
}

function Publish-GitHubRelease([string]$Tag, [string]$Title, [string[]]$Files, [string]$BodyFile) {
    $existing = & gh release view $Tag -R ATIpiu/PiuLink-Community --json tagName 2>$null
    if ($LASTEXITCODE -eq 0 -and $existing) {
        & gh release upload $Tag @Files -R ATIpiu/PiuLink-Community --clobber
    } elseif ($BodyFile -and (Test-Path -LiteralPath $BodyFile -PathType Leaf)) {
        & gh release create $Tag @Files -R ATIpiu/PiuLink-Community --target main --title $Title --notes-file $BodyFile
    } else {
        & gh release create $Tag @Files -R ATIpiu/PiuLink-Community --target main --title $Title --generate-notes
    }
    if ($LASTEXITCODE -ne 0) { throw "GitHub Release operation failed for $Tag." }
}

function Write-Sha256Sums([string]$Directory) {
    $files = Get-ChildItem -LiteralPath $Directory -File |
        Where-Object { $_.Name -notlike 'SHA256SUMS*' } |
        Sort-Object Name
    $lines = foreach ($file in $files) {
        "$((Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()) *$($file.Name)"
    }
    [IO.File]::WriteAllLines((Join-Path $Directory 'SHA256SUMS.txt'), $lines)
}

function Deploy-VpsDelta([string]$SiteDist, [string]$HostName, [string]$ReleaseSlug) {
    $indexHtml = Get-Content -LiteralPath (Join-Path $SiteDist 'index.html') -Raw
    if ($indexHtml -notmatch 'src="/piulink/assets/' -or $indexHtml -notmatch 'href="/piulink/assets/') {
        throw 'Refusing VPS deployment: dist/index.html does not use /piulink/assets/.'
    }
    $includeItems = @('index.html', 'assets')
    if (Test-Path -LiteralPath (Join-Path $SiteDist 'sitemap.xml') -PathType Leaf) {
        $includeItems += 'sitemap.xml'
    }
    $deltaTgz = Join-Path ([IO.Path]::GetTempPath()) "piulink-delta-$ReleaseSlug.tgz"
    $remoteTgz = "/tmp/piulink-delta-$ReleaseSlug.tgz"
    & tar -C $SiteDist -czf $deltaTgz @includeItems
    if ($LASTEXITCODE -ne 0) { throw 'Failed to create VPS delta archive.' }
    try {
        & scp $deltaTgz "${HostName}:$remoteTgz"
        if ($LASTEXITCODE -ne 0) { throw 'Failed to upload VPS delta archive.' }
        $remoteScript = @"
set -euo pipefail
suffix=`$(cut -d- -f1 /proc/sys/kernel/random/uuid)
rel="/var/www/atipiu-blog/releases/piulink-$ReleaseSlug-`$suffix"
mkdir -p "`$rel"
cp -al /var/www/atipiu-blog/current/. "`$rel/"
rm -rf "`$rel/piulink/assets" "`$rel/piulink/index.html"
tar -xzf "$remoteTgz" -C "`$rel/piulink"
chmod -R a+rX "`$rel/piulink/assets"
chmod 644 "`$rel/piulink/index.html"
[ -f "`$rel/piulink/sitemap.xml" ] && chmod 644 "`$rel/piulink/sitemap.xml"
ln -sfn "`$rel" /var/www/atipiu-blog/current_tmp
mv -Tf /var/www/atipiu-blog/current_tmp /var/www/atipiu-blog/current
rm -f "$remoteTgz"
readlink /var/www/atipiu-blog/current
"@
        & ssh $HostName ($remoteScript -replace "`r", '')
        if ($LASTEXITCODE -ne 0) { throw 'Remote atomic VPS deployment failed.' }
    } finally {
        Remove-Item -LiteralPath $deltaTgz -Force -ErrorAction SilentlyContinue
    }
}

Initialize-ToolchainEnvironment

$HostVersion = Resolve-HostVersion
$ClientVersion = Resolve-ClientVersion
$AndroidInfo = Resolve-AndroidVersion
$AndroidVersion = $AndroidInfo.Name

if (-not $OutputDir) {
    $OutputDir = Join-Path $RepoRoot "work\release-run-$HostVersion-$AndroidVersion"
}
$StageDir = Join-Path $OutputDir 'stage'

if (-not $RustEngineDir) {
    $RustEngineDir = Resolve-DefaultInputDir @(
        (Join-Path $ParentWork 'release-0240-0358\engine'),
        (Join-Path $ParentWork 'release-windows-0235-srgb\engine')
    ) 'pre-staged Rust engine runtime (RustEngineDir)'
}
if (-not $PrebuiltShareDir) {
    $PrebuiltShareDir = Resolve-DefaultInputDir @(
        (Join-Path $ParentWork 'release-windows-0235-srgb\host-payload')
    ) 'prebuilt ShareTarget payload (PrebuiltShareDir)'
}
if (-not $AndroidSigningDir) {
    $signingCandidates = @(
        (Join-Path $RepoRoot 'piulink-android'),
        (Join-Path $ParentWork 'android-0353-release-dec02\piulink-android'),
        (Join-Path $ParentWork '..\piulink-android')
    )
    foreach ($cand in $signingCandidates) {
        if ((Test-Path -LiteralPath (Join-Path $cand 'keystore.properties') -PathType Leaf)) {
            $AndroidSigningDir = (Resolve-Path -LiteralPath $cand).Path
            break
        }
    }
    if (-not $AndroidSigningDir) {
        $AndroidSigningDir = Resolve-DefaultInputDir $signingCandidates 'Android signing directory (AndroidSigningDir)'
    }
}
if (-not $QuarkCli) {
    $QuarkCli = Join-Path $env:USERPROFILE '.agents\skills\quarkclouddrive\scripts\quark-drive.cjs'
}
if (-not $QuarkArchiveScript) {
    $quarkCandidates = @(
        (Join-Path $RepoRoot 'tools\archive-quark-release.sh'),
        (Join-Path $ParentWork '..\tools\archive-quark-release.sh'),
        (Join-Path $ParentWork 'tools\archive-quark-release.sh')
    )
    foreach ($cand in $quarkCandidates) {
        if (Test-Path -LiteralPath $cand -PathType Leaf) {
            $QuarkArchiveScript = (Resolve-Path -LiteralPath $cand).Path
            break
        }
    }
    if (-not $QuarkArchiveScript) {
        $QuarkArchiveScript = [IO.Path]::GetFullPath($quarkCandidates[1])
    }
}

$winTag = "windows-$HostVersion"
$androidTag = "android-$AndroidVersion"
$selectedTags = @()
if ($Windows) { $selectedTags += $winTag }
if ($Android) { $selectedTags += $androidTag }

if ($DryRun) {
    Write-Phase 'DryRun Summary'
    Write-Host "RepoRoot          : $RepoRoot"
    Write-Host "PIULINK_RUST_CACHE: $env:PIULINK_RUST_CACHE_ROOT"
    Write-Host "Python            : $env:PYTHON"
    Write-Host "Targets           : $($selectedTags -join ', ') (Client $ClientVersion, Android code $($AndroidInfo.Code))"
    Write-Host "OutputDir         : $OutputDir"
    Write-Host "StageDir          : $StageDir"
    Write-Host "RustEngineDir     : $RustEngineDir"
    Write-Host "PrebuiltShareDir  : $PrebuiltShareDir"
    Write-Host "AndroidSigningDir : $AndroidSigningDir"
    Write-Host "QuarkArchive      : $QuarkArchiveScript"
    exit 0
}

New-Item -ItemType Directory -Force -Path $OutputDir, $StageDir | Out-Null

# 1. Parallel Windows & Android builds
if (-not $SkipBuild) {
    Write-Phase "Building ($($selectedTags -join ', '))"
    if ($Windows -and $Android) {
        $winJob = Start-Job -ScriptBlock {
            param($scriptPath, $repoRoot, $outDir, $stageDir, $hostVer, $clientVer, $engineDir, $shareDir, $cacheRoot, $pyExe)
            $ErrorActionPreference = 'Stop'
            $env:PIULINK_RUST_CACHE_ROOT = $cacheRoot
            if ($pyExe) { $env:PYTHON = $pyExe }
            Set-Location $repoRoot
            $pwshExe = (Get-Command pwsh.exe -ErrorAction SilentlyContinue).Source
            if (-not $pwshExe) { $pwshExe = 'pwsh.exe' }
            $hostOut = Join-Path $outDir 'host-msi'
            $clientOut = Join-Path $outDir 'client-msi'
            $suiteOut = Join-Path $outDir 'suite-out'
            $suiteVerify = Join-Path $outDir 'suite-verify'
            New-Item -ItemType Directory -Force -Path $hostOut, $clientOut, $suiteOut | Out-Null
            Remove-Item -LiteralPath (Join-Path $repoRoot 'work\direct-tunnel-build\piulink-direct.exe') -Force -ErrorAction SilentlyContinue
            & dotnet build (Join-Path $repoRoot 'apps\windows-host\installers\PiuLink.Host.Setup\PiuLink.Host.Setup.wixproj') `
                -c Release -o $hostOut -p:PiuLinkPublicPreview=1 "-p:PiuLinkRustEngineDirectory=$engineDir" `
                "-p:PiuLinkPrebuiltShareDirectory=$shareDir" "-p:PiuLinkPowerShellExecutable=$pwshExe" -p:NuGetAudit=false
            if ($LASTEXITCODE -ne 0) { throw 'Windows Host MSI build failed.' }
            & dotnet build (Join-Path $repoRoot 'apps\windows-client\installers\PiuLink.Client.Setup\PiuLink.Client.Setup.wixproj') `
                -c Release -o $clientOut -p:NuGetAudit=false
            if ($LASTEXITCODE -ne 0) { throw 'Windows Client MSI build failed.' }
            $hostMsi = Join-Path $hostOut 'zh-CN\PiuLink.Host.Setup.msi'
            $clientMsi = Join-Path $clientOut "zh-CN\PiuLink-Client-$clientVer-win-x64.msi"
            & (Join-Path $repoRoot 'apps\windows-suite\Build-WindowsSuite.ps1') -HostMsi $hostMsi -ClientMsi $clientMsi -SuiteVersion $hostVer -OutputDirectory $suiteOut
            if ($LASTEXITCODE -ne 0) { throw 'Windows Suite bundle build failed.' }
            $bundleName = "PiuLink-Windows-$hostVer-win-x64.exe"
            $bundlePath = Join-Path $suiteOut $bundleName
            Remove-Item -LiteralPath $suiteVerify -Recurse -Force -ErrorAction SilentlyContinue
            & (Join-Path $repoRoot 'apps\windows-suite\Test-WindowsSuite.ps1') -Bundle $bundlePath -HostMsi $hostMsi -ClientMsi $clientMsi -WorkDirectory $suiteVerify
            if ($LASTEXITCODE -ne 0) { throw 'Windows Suite verification failed.' }
            Copy-Item -LiteralPath $bundlePath -Destination (Join-Path $stageDir $bundleName) -Force
        } -ArgumentList $PSCommandPath, $RepoRoot, $OutputDir, $StageDir, $HostVersion, $ClientVersion, $RustEngineDir, $PrebuiltShareDir, $env:PIULINK_RUST_CACHE_ROOT, $env:PYTHON

        try {
            Build-AndroidRelease -StageDir $StageDir -AndroidVersion $AndroidVersion -SigningDir $AndroidSigningDir
        } finally {
            Wait-Job $winJob | Out-Null
            $winOutput = Receive-Job $winJob -ErrorAction Continue
            $winState = $winJob.State
            Remove-Job $winJob -Force
            if ($winOutput) { $winOutput | Write-Host }
            if ($winState -ne 'Completed') { throw "Windows parallel build job ended with state: $winState" }
        }
    } elseif ($Windows) {
        Build-WindowsRelease -OutBase $OutputDir -StageDir $StageDir -HostVersion $HostVersion -ClientVersion $ClientVersion -EngineDir $RustEngineDir -ShareDir $PrebuiltShareDir
    } elseif ($Android) {
        Build-AndroidRelease -StageDir $StageDir -AndroidVersion $AndroidVersion -SigningDir $AndroidSigningDir
    }
}

Write-Sha256Sums $StageDir

# 2. GitHub Releases
if (-not $SkipGitHub) {
    Write-Phase 'Publishing GitHub Releases'
    Push-Location $RepoRoot
    try {
        if ($Windows) {
            $exe = Join-Path $StageDir "PiuLink-Windows-$HostVersion-win-x64.exe"
            Publish-GitHubRelease -Tag $winTag -Title "PiuLink Windows $HostVersion" -Files @($exe) -BodyFile $NotesFile
        }
        if ($Android) {
            $uni = Join-Path $StageDir "PiuLink-Android-$AndroidVersion-nonRoot-universal-release.apk"
            $arm = Join-Path $StageDir "PiuLink-Android-$AndroidVersion-nonRoot-arm64-v8a-release.apk"
            Publish-GitHubRelease -Tag $androidTag -Title "PiuLink Android $AndroidVersion" -Files @($uni, $arm) -BodyFile $NotesFile
        }
    } finally {
        Pop-Location
    }
}

# 3. Update catalog, integrity, and build website
$siteDir = Join-Path $RepoRoot 'sites\downloads'
$siteDist = Join-Path $siteDir 'dist'
if (-not $SkipSite) {
    Write-Phase 'Updating Catalog, Integrity & Building Site'
    Push-Location $RepoRoot
    try {
        $pythonCmd = if ($env:PYTHON) { $env:PYTHON } else { 'python' }
        & $pythonCmd (Join-Path $RepoRoot 'tools\update-release-catalog.py') @selectedTags --local-dir $StageDir
        if ($LASTEXITCODE -ne 0) { throw 'update-release-catalog.py failed.' }

        & $pythonCmd (Join-Path $RepoRoot 'tools\sync-public-surfaces.py')
        if ($LASTEXITCODE -ne 0) { throw 'sync-public-surfaces.py failed.' }

        $integrityScript = Join-Path $siteDir 'tools\release-integrity.mjs'
        & node $integrityScript --check
        if ($LASTEXITCODE -ne 0) { throw 'release-integrity --check failed.' }

        if (-not (Test-Path -LiteralPath (Join-Path $siteDir 'node_modules') -PathType Container)) {
            & npm --prefix $siteDir ci --no-audit --no-fund
            if ($LASTEXITCODE -ne 0) { throw 'npm ci failed.' }
        }
        & npm --prefix $siteDir run build -- --base=/piulink/
        if ($LASTEXITCODE -ne 0) { throw 'Website build failed.' }
    } finally {
        Pop-Location
    }
}

# 4. Deploy VPS BEFORE pushing main so website.yml check-live-seo succeeds on first try; archive to Quark in parallel.
$quarkTask = $null
if (-not $SkipQuark) {
    Write-Phase 'Starting Quark Drive Archive'
    $installScript = Join-Path $env:USERPROFILE '.agents\skills\quarkclouddrive\scripts\install.sh'
    $quarkScript = $QuarkArchiveScript -replace '\\', '/'
    $stageUnix = $StageDir -replace '\\', '/'
    $quarkCliUnix = $QuarkCli -replace '\\', '/'
    $installUnix = $installScript -replace '\\', '/'
    if ($quarkScript -match '^([A-Za-z]):/(.*)$') { $quarkScript = "/$($Matches[1].ToLowerInvariant())/$($Matches[2])" }
    if ($stageUnix -match '^([A-Za-z]):/(.*)$') { $stageUnix = "/$($Matches[1].ToLowerInvariant())/$($Matches[2])" }
    if ($installUnix -match '^([A-Za-z]):/(.*)$') { $installUnix = "/$($Matches[1].ToLowerInvariant())/$($Matches[2])" }
    $quarkTask = Start-Job -ScriptBlock {
        param($inst, $cli, $arch, $stg)
        $ErrorActionPreference = 'Stop'
        & bash -lc "bash '$inst' && PIULINK_QUARK_CLI='$cli' bash '$arch' '$stg'"
        if ($LASTEXITCODE -ne 0) { throw "Quark archive exited with $LASTEXITCODE" }
    } -ArgumentList $installUnix, $quarkCliUnix, $quarkScript, $stageUnix
}

if (-not $SkipVps -and (Test-Path -LiteralPath $siteDist -PathType Container)) {
    Write-Phase "Deploying Delta Bundle Atomically to $VpsHost (Before Git Push)"
    $slug = ($selectedTags -join '-') -replace '[^A-Za-z0-9._-]', ''
    Deploy-VpsDelta -SiteDist $siteDist -HostName $VpsHost -ReleaseSlug $slug
}

if (-not $SkipPush) {
    Write-Phase 'Pushing Release Updates & Verifying Live Sites'
    Push-Location $RepoRoot
    try {
        & git add updates/channels.json updates/maps/ sites/downloads/src/catalog.js sites/downloads/src/device.js sites/downloads/src/Experience.jsx sites/downloads/src/release-integrity.json README.md
        $pending = & git diff --cached --name-only
        if ($pending) {
            & git commit -m "chore(release): publish $($selectedTags -join ' & ') catalog and website"
            if ($LASTEXITCODE -ne 0) { throw 'git commit failed.' }
        }
        & git push origin HEAD:main
        if ($LASTEXITCODE -ne 0) { throw 'git push failed.' }

        Start-Sleep -Seconds 3
        $runId = (& gh run list -R ATIpiu/PiuLink-Community --workflow=website.yml --branch main --limit 1 --json databaseId --jq '.[0].databaseId').Trim()
        if ($runId) {
            & gh run watch $runId -R ATIpiu/PiuLink-Community --exit-status
            if ($LASTEXITCODE -ne 0) { throw 'website.yml workflow failed.' }
        }
        & node (Join-Path $siteDir 'tools\check-live-seo.mjs')
        if ($LASTEXITCODE -ne 0) { throw 'check-live-seo.mjs failed.' }
    } finally {
        Pop-Location
    }
}

if ($quarkTask) {
    Wait-Job $quarkTask | Out-Null
    $qOut = Receive-Job $quarkTask -ErrorAction Continue
    $qState = $quarkTask.State
    Remove-Job $quarkTask -Force
    if ($qOut) { $qOut | Write-Host }
    if ($qState -ne 'Completed') { throw "Quark archive job ended with state: $qState" }
}

Write-Phase "Release Complete ($($selectedTags -join ', '))"
Get-Content -LiteralPath (Join-Path $StageDir 'SHA256SUMS.txt')
