[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutputDirectory,
    [string]$ToolchainDirectory = $env:PIULINK_USB_TOOLCHAIN,
    [string]$BuildDirectory
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..\..')).Path
if (-not $ToolchainDirectory) {
    $candidates = @((Join-Path $repo 'work/sunshine-toolchain/msys64/ucrt64'))
    $worktreeLine = git -C $repo worktree list --porcelain | Where-Object { $_ -like 'worktree *' } | Select-Object -First 1
    if ($worktreeLine) { $candidates += Join-Path $worktreeLine.Substring(9) 'work/sunshine-toolchain/msys64/ucrt64' }
    $candidates += 'C:\msys64\ucrt64'
    $ToolchainDirectory = $candidates | Where-Object { Test-Path -LiteralPath (Join-Path $_ 'bin/g++.exe') } | Select-Object -First 1
}
if (-not $ToolchainDirectory) { throw 'Set -ToolchainDirectory to an x64 MSYS2 UCRT64 GCC and Boost 1.92 installation.' }
$prefix = (Resolve-Path -LiteralPath $ToolchainDirectory).Path
if (-not (Select-String -LiteralPath (Join-Path $prefix 'include/boost/version.hpp') -Pattern '^#define BOOST_VERSION 109200$' -Quiet)) {
    throw 'This build requires MSYS2 UCRT64 Boost 1.92.0.'
}
if (-not $BuildDirectory) { $BuildDirectory = Join-Path $repo 'work/usb-devices-build' }
$output = [IO.Path]::GetFullPath($OutputDirectory)
$build = [IO.Path]::GetFullPath($BuildDirectory)
$oldPath = $env:PATH
try {
    $env:PATH = (Join-Path $prefix 'bin') + ';' + $oldPath
    $gcc = Join-Path $prefix 'bin/gcc.exe'
    $gxx = Join-Path $prefix 'bin/g++.exe'
    & cmake -S $PSScriptRoot -B $build -G Ninja "-DCMAKE_C_COMPILER=$gcc" "-DCMAKE_CXX_COMPILER=$gxx" -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=ON
    if ($LASTEXITCODE) { throw 'USB device CMake configuration failed.' }
    & cmake --build $build --parallel 6
    if ($LASTEXITCODE) { throw 'USB device native build failed.' }
    & ctest --test-dir $build --output-on-failure --timeout 30
    if ($LASTEXITCODE) { throw 'USB device native tests failed.' }
    $notices = Join-Path $output 'licenses/piulink-usb-devices'
    New-Item -ItemType Directory -Force -Path $notices | Out-Null
    $sources = @{
        'NOTICE.md' = (Join-Path $PSScriptRoot 'NOTICE.md')
        'Foundation-GPL-3.0.txt' = (Join-Path $PSScriptRoot 'foundation/LICENSE')
        'DS5-Apache-2.0.txt' = (Join-Path $PSScriptRoot 'foundation/third-party/alkaidlab-ds5-core/ds5-core/LICENSE')
        'DS5-NOTICE.txt' = (Join-Path $PSScriptRoot 'foundation/third-party/alkaidlab-ds5-core/ds5-core/NOTICE')
        'USBIP-Apache-2.0.txt' = (Join-Path $PSScriptRoot 'foundation/third-party/alkaidlab-ds5-core/usbip-core/LICENSE')
        'USBIP-NOTICE.txt' = (Join-Path $PSScriptRoot 'foundation/third-party/alkaidlab-ds5-core/usbip-core/NOTICE')
        'Boost-License.txt' = (Join-Path $prefix 'share/licenses/boost/LICENSE')
        'GCC-GPL-3.0.txt' = (Join-Path $prefix 'share/licenses/gcc/COPYING3')
        'GCC-Runtime-Exception.txt' = (Join-Path $prefix 'share/licenses/gcc/COPYING.RUNTIME')
        'Winpthreads-COPYING.txt' = (Join-Path $prefix 'share/licenses/winpthreads/COPYING')
    }
    foreach ($name in $sources.Keys) {
        Copy-Item -LiteralPath $sources[$name] -Destination (Join-Path $notices $name) -Force
    }
    Copy-Item -LiteralPath (Join-Path $build 'piulink_usb_devices.dll') -Destination $output -Force
} finally {
    $env:PATH = $oldPath
}
