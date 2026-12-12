[CmdletBinding()]
param(
    [string]$Remote = 'community',
    [string]$Branch = 'main',
    [string]$VpsHost = 'atipiu-vps',
    [string]$EditionDate = (Get-Date -Format 'yyyy-MM-dd'),
    [string]$ReleaseSlug = '',
    [switch]$SkipPull,
    [switch]$SkipVps,
    [switch]$SkipPush,
    [switch]$SkipWatch
)

$ErrorActionPreference = 'Stop'

$RepoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$SiteDir = Join-Path $RepoRoot 'sites\downloads'
$SiteDist = Join-Path $SiteDir 'dist'

function Write-Phase([string]$Message) {
    Write-Host "`n=== $Message ===" -ForegroundColor Cyan
}

function Resolve-PythonExecutable {
    $candidates = @(
        $env:PYTHON,
        'C:\Users\15227\.hub\runtimes\python\python.exe',
        (Join-Path $env:USERPROFILE 'miniforge3\python.exe'),
        (Join-Path $env:USERPROFILE 'miniconda3\python.exe')
    )
    foreach ($cand in $candidates) {
        if (-not [string]::IsNullOrWhiteSpace($cand) -and (Test-Path -LiteralPath $cand -PathType Leaf)) {
            return $cand
        }
    }
    $cmd = Get-Command python.exe -ErrorAction SilentlyContinue
    if ($cmd -and $cmd.Source -notmatch '\\Microsoft\\WindowsApps\\') {
        return $cmd.Source
    }
    throw 'Cannot locate a real Python executable (not WindowsApps alias).'
}

function Deploy-VpsDelta([string]$DistDir, [string]$HostName, [string]$Slug) {
    $indexHtml = Get-Content -LiteralPath (Join-Path $DistDir 'index.html') -Raw
    if ($indexHtml -notmatch 'src="/piulink/assets/' -or $indexHtml -notmatch 'href="/piulink/assets/') {
        throw 'Refusing VPS deployment: dist/index.html does not use /piulink/assets/.'
    }
    $includeItems = @('index.html', 'assets')
    if (Test-Path -LiteralPath (Join-Path $DistDir 'sitemap.xml') -PathType Leaf) {
        $includeItems += 'sitemap.xml'
    }
    $deltaTgz = Join-Path ([IO.Path]::GetTempPath()) "piulink-delta-$Slug.tgz"
    $remoteTgz = "/tmp/piulink-delta-$Slug.tgz"
    & tar -C $DistDir -czf $deltaTgz @includeItems
    if ($LASTEXITCODE -ne 0) { throw 'Failed to create VPS delta archive.' }
    try {
        & scp $deltaTgz "${HostName}:$remoteTgz"
        if ($LASTEXITCODE -ne 0) { throw 'Failed to upload VPS delta archive.' }
        $remoteScript = @"
set -euo pipefail
suffix=`$(cut -d- -f1 /proc/sys/kernel/random/uuid)
rel="/var/www/atipiu-blog/releases/piulink-$Slug-`$suffix"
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

$PythonExe = Resolve-PythonExecutable

Push-Location $RepoRoot
try {
    if (-not $SkipPull) {
        Write-Phase "Pulling Latest Catalog From $Remote/$Branch"
        & git pull --rebase --autostash $Remote $Branch
        if ($LASTEXITCODE -ne 0) { throw "git pull --rebase $Remote $Branch failed." }
    }

    Write-Phase 'Syncing Website Catalog, Integrity & GitHub README'
    & $PythonExe (Join-Path $RepoRoot 'tools\sync-public-surfaces.py') --date $EditionDate
    if ($LASTEXITCODE -ne 0) { throw 'sync-public-surfaces.py failed.' }

    & node (Join-Path $SiteDir 'tools\release-integrity.mjs')
    if ($LASTEXITCODE -ne 0) { throw 'release-integrity verification failed.' }

    Write-Phase 'Building & Verifying Website SEO'
    if (-not (Test-Path -LiteralPath (Join-Path $SiteDir 'node_modules') -PathType Container)) {
        & npm --prefix $SiteDir ci --no-audit --no-fund
        if ($LASTEXITCODE -ne 0) { throw 'npm ci failed.' }
    }
    & npm --prefix $SiteDir run build -- --base=/piulink/
    if ($LASTEXITCODE -ne 0) { throw 'Website build failed.' }
    & npm --prefix $SiteDir run check:seo
    if ($LASTEXITCODE -ne 0) { throw 'Website SEO check failed.' }

    $channels = Get-Content -LiteralPath (Join-Path $RepoRoot 'updates\channels.json') -Raw | ConvertFrom-Json
    if ([string]::IsNullOrWhiteSpace($ReleaseSlug)) {
        $ReleaseSlug = ("win-$($channels.'win-suite'.version)-and-$($channels.'android-client'.version)") -replace '[^A-Za-z0-9._-]', ''
    }

    if (-not $SkipVps) {
        Write-Phase "Deploying Delta Bundle Atomically to $VpsHost (Before Git Push)"
        Deploy-VpsDelta -DistDir $SiteDist -HostName $VpsHost -Slug $ReleaseSlug
    }

    if (-not $SkipPush) {
        Write-Phase "Committing, Pushing & Verifying Live Sites ($Remote/$Branch)"
        & git add -- sites/downloads/src/catalog.js sites/downloads/src/device.js sites/downloads/src/Experience.jsx sites/downloads/src/mirrors.jsx sites/downloads/src/release-integrity.json README.md
        $pending = & git diff --cached --name-only
        if ($pending) {
            & git commit -m "chore(release): sync website and README ($ReleaseSlug)"
            if ($LASTEXITCODE -ne 0) { throw 'git commit failed.' }
        }
        & git push $Remote "HEAD:$Branch"
        if ($LASTEXITCODE -ne 0) { throw "git push $Remote HEAD:$Branch failed." }

        if (-not $SkipWatch) {
            $headSha = (& git rev-parse HEAD).Trim()
            $runId = ''
            for ($attempt = 0; $attempt -lt 12; $attempt++) {
                Start-Sleep -Seconds 3
                $runs = (& gh run list -R ATIpiu/PiuLink-Community --workflow=website.yml --branch $Branch --limit 5 --json databaseId,headSha) | ConvertFrom-Json
                $matched = $runs | Where-Object { $_.headSha -eq $headSha } | Select-Object -First 1
                if ($matched) { $runId = [string]$matched.databaseId; break }
            }
            if ($runId) {
                & gh run watch $runId -R ATIpiu/PiuLink-Community --exit-status
                if ($LASTEXITCODE -ne 0) { throw 'website.yml workflow failed.' }
            }
            & node (Join-Path $SiteDir 'tools\check-live-seo.mjs')
            if ($LASTEXITCODE -ne 0) { throw 'check-live-seo.mjs failed.' }
        }
    }

    Write-Phase 'Public Surfaces Synced Successfully'
} finally {
    Pop-Location
}
