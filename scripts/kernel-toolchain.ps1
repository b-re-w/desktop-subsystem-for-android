# Makes the build environment for the kernel's compile check (`compile-check.ps1 kernel-c`):
# a WSL distribution of its own, dsx-kernel-build, from Canonical's Ubuntu 24.04 image, with the
# packages the "Core kernel test" workflow installs and the ARM64 cross compiler, the kernel's
# source at the pinned revision, and its configuration and generated headers for each processor
# the kernel is built for (x86_64 and arm64). Everything is in the main checkout's
# .scratch/kernel-toolchain/; the distribution's disk is there too. The user's own WSL
# distributions and .wslconfig are not touched.
#
# Running it again does only what is missing, and configures the kernel again when the pinned
# revision or the architecture's configuration changed.
#
#   pwsh scripts/kernel-toolchain.ps1           set up, or bring up to date
#   pwsh scripts/kernel-toolchain.ps1 -Remove   unregister the distribution and delete the folder
param(
    [switch]$Remove
)
$ErrorActionPreference = 'Stop'

$distro = 'dsx-kernel-build'
$worktree = (git -C $PSScriptRoot rev-parse --show-toplevel).Trim()
$common = (git -C $PSScriptRoot rev-parse --path-format=absolute --git-common-dir).Trim()
$main = Split-Path $common
$scratch = Join-Path $main '.scratch'
$home_ = Join-Path $scratch 'kernel-toolchain'
$disk = Join-Path $home_ 'distro'
$download = Join-Path $home_ 'download'
$bare = Join-Path $scratch 'kernel-core/src.git'
# wsl.exe writes its own messages in UTF-16 unless told otherwise.
$env:WSL_UTF8 = '1'

function Test-Distro {
    $names = wsl.exe --list --quiet 2>$null
    return [bool]($names | Where-Object { $_.Trim() -eq $distro })
}

function ConvertTo-WslPath([string]$path) {
    $full = [System.IO.Path]::GetFullPath($path)
    return '/mnt/' + $full.Substring(0, 1).ToLowerInvariant() + ($full.Substring(2) -replace '\\', '/')
}

if ($Remove) {
    if (Test-Distro) {
        wsl.exe --unregister $distro | Out-Null
        Write-Host "unregistered the WSL distribution $distro"
    } else {
        Write-Host "no WSL distribution $distro is registered"
    }
    if (Test-Path -LiteralPath $home_) {
        Remove-Item -LiteralPath $home_ -Recurse -Force
        Write-Host "deleted $home_"
    }
    exit 0
}

New-Item -ItemType Directory -Force -Path $home_ | Out-Null

if (Test-Distro) {
    Write-Host "the WSL distribution $distro is registered"
} else {
    $arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64' } else { 'amd64' }
    $base = 'https://cloud-images.ubuntu.com/wsl/releases/24.04/current'
    $name = "ubuntu-noble-wsl-$arch-wsl.rootfs.tar.gz"
    New-Item -ItemType Directory -Force -Path $download | Out-Null
    $image = Join-Path $download $name

    # Canonical's published sums for the image, from the same server.
    $sumsFile = Join-Path $download 'SHA256SUMS'
    Invoke-WebRequest -Uri "$base/SHA256SUMS" -OutFile $sumsFile -UseBasicParsing
    $line = Get-Content -LiteralPath $sumsFile | Where-Object { $_ -match "^([0-9a-f]{64})\s+\*?$([regex]::Escape($name))\s*$" } | Select-Object -First 1
    if (-not $line) { throw "Canonical's SHA256SUMS does not list $name" }
    $expected = ($line -split '\s+')[0]

    if (-not (Test-Path -LiteralPath $image) -or (Get-FileHash -Algorithm SHA256 -LiteralPath $image).Hash -ne $expected) {
        Write-Host "downloading $base/$name"
        $ProgressPreference = 'SilentlyContinue'
        Invoke-WebRequest -Uri "$base/$name" -OutFile $image -UseBasicParsing
    }
    $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $image).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        Remove-Item -LiteralPath $image -Force
        throw "the download's SHA256 is $actual, Canonical publishes $expected; it was deleted"
    }
    Write-Host "the image's SHA256 matches Canonical's: $expected"

    New-Item -ItemType Directory -Force -Path $disk | Out-Null
    wsl.exe --import $distro $disk $image --version 2
    if ($LASTEXITCODE -ne 0) { throw "wsl --import failed with code $LASTEXITCODE" }
    Write-Host "imported $distro, its disk in $disk"
    Remove-Item -LiteralPath $download -Recurse -Force

    # No systemd and no Windows PATH: the distribution only runs the compiler, and starts in
    # a second. Root is its only user.
    $conf = "[boot]`nsystemd=false`n[interop]`nappendWindowsPath=false`n[automount]`nroot=/mnt/`n[user]`ndefault=root`n"
    $conf | wsl.exe -d $distro -u root -e sh -c 'tr -d "\r" > /etc/wsl.conf'
    wsl.exe --terminate $distro | Out-Null
    Write-Host 'wrote /etc/wsl.conf in the distribution'
}

# A sparse disk gives the host back the blocks its files no longer use. WSL makes a disk sparse
# only while it is not attached, and it stays attached for about a minute after the
# distribution last ran (right after the import, too), so a later run does it then.
$vhd = Join-Path $disk 'ext4.vhdx'
if ((Get-Item -LiteralPath $vhd).Attributes -band [System.IO.FileAttributes]::SparseFile) {
    Write-Host 'the disk is sparse'
} else {
    wsl.exe --manage $distro --set-sparse true *> $null
    if ($LASTEXITCODE -eq 0) {
        Write-Host 'made the disk sparse'
    } else {
        Write-Host 'the disk is not sparse yet: WSL still has it attached; the next run of this script makes it so'
    }
}

# The kernel's own work is done under the same lock as the kernel's compile check, and at the lowest
# priority, on four cores.
$lockPath = Join-Path $scratch 'compile-check.lock'
$lock = $null
$waited = $false
while (-not $lock) {
    try {
        $lock = [System.IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None')
    } catch [System.IO.IOException] {
        if (-not $waited) { Write-Host 'A compile check is running; waiting for it.'; $waited = $true }
        Start-Sleep -Seconds 5
    }
}
try {
    if (-not (Test-Path -LiteralPath (Join-Path $bare 'HEAD'))) {
        Write-Host "no clone at $bare; the revision is fetched from android.googlesource.com"
    }
    # The script goes in on standard input and runs from a file, so that nothing it starts can
    # read the rest of it. tr takes out the carriage returns Windows checks it out with, and the
    # one PowerShell ends its input with.
    $script = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'kernel-toolchain.sh')
    $script | wsl.exe -d $distro -u root -e sh -c 'tr -d "\r" > /root/kernel-toolchain.sh && exec bash /root/kernel-toolchain.sh "$@" < /dev/null' sh `
        setup (ConvertTo-WslPath $worktree) (ConvertTo-WslPath $bare)
    $code = $LASTEXITCODE
} finally {
    wsl.exe --terminate $distro | Out-Null
    $lock.Dispose()
}
if ($code -ne 0) { Write-Host "the setup failed with code $code"; exit $code }
$size = (Get-ChildItem -LiteralPath $home_ -Recurse -File | Measure-Object -Sum Length).Sum
Write-Host ("the build environment is ready; {0:N1} GB in {1}" -f ($size / 1GB), $home_)
