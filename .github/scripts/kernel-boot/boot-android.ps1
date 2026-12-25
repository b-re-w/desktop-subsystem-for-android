# boot-android.ps1: boots an Android image on the kernel process through the service, as an
# installed DSA does, and checks that the image and the kernel agree. The Image test's
# kernel-boot job runs it on a Windows runner, elevated.
#
#   boot-android.ps1 -Kernel <vmlinux> -KernelProgram <dsa-kernel.exe>
#                    -Programs <folder of dsa-hostd.exe, dsa.exe, dsa-wm.exe, dsa-gfx.exe>
#                    -Image <image folder> -Work <empty folder> [-Package <app>]
#                    -Addon <folder of an ARM translation package> -App <an app's APK>
#                    [-StartTimeout <seconds>]
#
# The service (dsa-hostd, registered as DsaHost and run as SYSTEM, as the installer registers it)
# boots the image's system disk from its own uncompressed copy, which it makes in the machine's
# kernel-disks folder, and a new user's disk. The window manager runs in this session, as the
# runner's user, with the Vulkan driver the job registered. The script waits for Android to be
# Active (boot completed and the agent connected) and for an app's window to present its first
# frame: the CLI waits on the service's events, and the timeouts are the only bound. Then it
# reads the kernel's console log and Android's log for what the image needs of the kernel.
#
# In developer mode, which adb needs, it has Android trim its file systems (`sm fstrim`, what
# Android does by itself once a day) and checks that both ext4s of the user's disk were trimmed.
#
# It also installs an add-on (an ARM translation package) and starts Android again: the user's
# add-on disk is then one of the kernel's disks, and Android mounts it and the image on it from
# their partitions.
#
# It says how many files ext4's journal had to have on the host's disk before its own (those that
# took the name of another file): in Android's first boot, for an app that is installed then, and in
# the second boot. That they can be read is checked, and what they are is printed.
#
# Everything the boot wrote is in <Work>\logs, which the job keeps when the boot fails.
param(
    [Parameter(Mandatory = $true)][string]$Kernel,
    [Parameter(Mandatory = $true)][string]$KernelProgram,
    [Parameter(Mandatory = $true)][string]$Programs,
    [Parameter(Mandatory = $true)][string]$Image,
    [Parameter(Mandatory = $true)][string]$Work,
    [Parameter(Mandatory = $true)][string]$Addon,
    [Parameter(Mandatory = $true)][string]$App,
    [string]$Package = 'com.android.settings',
    [int]$StartTimeout = 1200
)
$ErrorActionPreference = 'Stop'

foreach ($file in $Kernel, $KernelProgram, (Join-Path $Image 'system.vhdx'), (Join-Path $Image 'image.json'),
        (Join-Path $Addon 'arm-translation.json'), (Join-Path $Addon 'system.img'), $App) {
    if (-not (Test-Path -LiteralPath $file)) { throw "$file is missing" }
}
# The service starts dsa-process.exe beside the kernel program for each of Android's processes.
$hostProgram = Join-Path (Split-Path $KernelProgram) 'dsa-process.exe'
if (-not (Test-Path -LiteralPath $hostProgram)) { throw "$hostProgram, the program of Android's processes, is not beside the kernel program" }
$dsa = Join-Path $Programs 'dsa.exe'
$hostd = Join-Path $Programs 'dsa-hostd.exe'
$wm = Join-Path $Programs 'dsa-wm.exe'

$logs = Join-Path $Work 'logs'
New-Item -ItemType Directory -Force $Work, $logs, (Join-Path $Work 'data') | Out-Null
$configPath = Join-Path $Work 'dsa-hostd.json'
# The folder the configuration is in is the machine's DSA folder: its kernel-disks folder holds
# the copy of the system disk. The service's log and the kernel's console log are in logs.
[ordered]@{
    kernel              = $Kernel
    system_image        = (Join-Path $Image 'system.vhdx')
    data_dir            = (Join-Path $Work 'data')
    data_disk_size_gb   = 16
    log_file            = (Join-Path $logs 'dsa-hostd.log')
    # SYSTEM, signed-in users and administrators: the runner's user is the caller.
    pipe_sddl           = 'D:P(A;;GA;;;SY)(A;;GRGW;;;IU)(A;;GRGW;;;BA)'
    # The window manager is started below, in this session, with this job's environment.
    keep_window_manager = $false
    kernel_process      = @{ program = $KernelProgram }
} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $configPath -Encoding utf8NoBOM
Get-Content -LiteralPath $configPath

# A plain function, so the CLI's own options (--wait) pass through $args as they are.
function Invoke-Dsa {
    Write-Host "dsa $($args -join ' ')"
    & $dsa @args
    if ($LASTEXITCODE -ne 0) { throw "dsa $($args -join ' ') ended with $LASTEXITCODE" }
}

$problems = [System.Collections.Generic.List[string]]::new()
$wmProcess = $null
$logcatProcess = $null

# Android's log as it comes, from before the boot: the service asks each boot's daemon for it
# as soon as the daemon connects, so a boot that never completes (a service that aborts and
# takes zygote with it) still leaves its crash records and tombstone backtraces here. It is
# read until Android has stopped.
function Start-Logcat([string]$Name) {
    $script:logcatProcess = Start-Process -FilePath $dsa -ArgumentList 'logcat', '-b', 'all' -PassThru -NoNewWindow `
        -RedirectStandardOutput (Join-Path $logs "$Name.txt") `
        -RedirectStandardError (Join-Path $logs "$Name-errors.txt")
}

# The files that ext4's journal waited for since /data was mounted, as the kernel says to adb's
# shell, or -1. A connection to an earlier boot is let go of first.
function Get-Ordered {
    & $adb disconnect $address 2>&1 | Out-Null
    & $adb connect $address 2>&1 | Write-Host
    $to = Join-Path $logs 'mountstats.txt'
    $read = Start-Process -FilePath $adb -PassThru -NoNewWindow -RedirectStandardOutput $to `
        -ArgumentList '-s', $address, 'wait-for-device', 'shell', 'cat', '/proc/self/mountstats'
    if (-not $read.WaitForExit(120000)) {
        Stop-Process -Id $read.Id -Force
    } elseif ((Get-Content -Raw -LiteralPath $to) -match ' mounted on /data with fstype \S+ .*\bordered (\d+)') {
        return [long]$Matches[1]
    }
    $problems.Add('the kernel did not say how many files of /data its journal waited for')
    return -1
}

# Stops Android, and then the log it has nothing more to send to.
function Stop-Android {
    & $dsa stop --wait 2>&1 | Write-Host
    if ($script:logcatProcess) {
        if ($script:logcatProcess.HasExited) {
            $problems.Add("dsa logcat ended before Android stopped, with $($script:logcatProcess.ExitCode): see the logcat-stream errors")
        } else {
            Stop-Process -Id $script:logcatProcess.Id -Force
        }
        $script:logcatProcess = $null
    }
}
try {
    New-Service -Name DsaHost -BinaryPathName "`"$hostd`" service `"$configPath`"" -StartupType Manual | Out-Null
    # The service reports Running once its local API listens.
    Start-Service -Name DsaHost
    $wmProcess = Start-Process -FilePath $wm -PassThru
    Start-Logcat 'logcat-stream'

    # adb makes its key the first time it runs. The service gives Android the key it finds when
    # Android starts, so the key is made before that.
    $adb = Join-Path $env:ANDROID_HOME 'platform-tools\adb.exe'
    & $adb start-server
    if ($LASTEXITCODE -ne 0) { throw "adb start-server ended with $LASTEXITCODE" }
    Invoke-Dsa settings set developer-mode on

    $started = Get-Date
    Invoke-Dsa start --wait --timeout $StartTimeout
    Write-Host "Android was Active $([int]((Get-Date) - $started).TotalSeconds) s after the start"
    Invoke-Dsa status
    $address = '127.0.0.1:58526'
    $booted = Get-Ordered
    Write-Host "files of /data that ext4's journal waited for in Android's first boot: $booted"
    Invoke-Dsa install $App
    Write-Host "files of /data that ext4's journal waited for as an app was installed: $((Get-Ordered) - $booted)"
    Invoke-Dsa launch $Package --wait-first-frame
    # nfr9_androids_own_trim_reaches_both_disks: `sm fstrim` ends once vold has trimmed them all.
    $trim = Start-Process -FilePath $adb -ArgumentList '-s', $address, 'wait-for-device', 'shell', 'sm', 'fstrim' -PassThru -NoNewWindow
    if (-not $trim.WaitForExit(120000)) {
        Stop-Process -Id $trim.Id -Force
        $problems.Add('Android did not end the trim it was asked for within two minutes')
    } elseif ($trim.ExitCode -ne 0) {
        $problems.Add("adb shell sm fstrim ended with $($trim.ExitCode)")
    }
    & $dsa logcat -d -b all > (Join-Path $logs 'logcat.txt')
    if ($LASTEXITCODE -ne 0) { $problems.Add("dsa logcat ended with $LASTEXITCODE") }

    # The add-on goes on the user's add-on disk, which the next start attaches.
    Invoke-Dsa arm-translation install $Addon
    Stop-Android
    Start-Logcat 'logcat-stream-addon'
    Invoke-Dsa start --wait --timeout $StartTimeout
    Write-Host "files of /data that ext4's journal waited for in Android's second boot: $(Get-Ordered)"
    Invoke-Dsa arm-translation status
    Invoke-Dsa launch $Package --wait-first-frame
}
catch {
    $problems.Add("$_")
}
finally {
    Stop-Android
    Stop-Service -Name DsaHost -ErrorAction SilentlyContinue
    & sc.exe delete DsaHost | Out-Null
    if ($wmProcess -and -not $wmProcess.HasExited) { Stop-Process -Id $wmProcess.Id -Force }
}

# What the image's mount table, init scripts and cgroups need of the kernel, read from what the
# boot printed. The kernel's console log carries first stage init's and init's own lines.
$console = Get-ChildItem -LiteralPath $logs -Filter 'android-*.log' | Select-Object -First 1
if (-not $console) {
    $problems.Add('the kernel wrote no console log')
} else {
    $text = Get-Content -Raw -LiteralPath $console.FullName
    $logcatPath = Join-Path $logs 'logcat.txt'
    $logcat = (@($logcatPath, (Join-Path $logs 'logcat-stream.txt'), (Join-Path $logs 'logcat-stream-addon.txt')) |
        Where-Object { Test-Path -LiteralPath $_ } |
        ForEach-Object { Get-Content -Raw -LiteralPath $_ }) -join "`n"
    $required = [ordered]@{
        'androidboot.fstab_suffix=dsa_hosted' = 'the boot did not name the mount table without swap (fstab.dsa_hosted)'
        'dsa_su: su guard ready' = 'the kernel started without the su guard, so every app finds su'
        'Returning avb_handle with status: Success' = 'first stage init did not open verified boot with the host''s vbmeta digest'
    }
    foreach ($line in $required.Keys) {
        if (-not $text.Contains($line)) { $problems.Add($required[$line]) }
    }
    $forbidden = [ordered]@{
        'Failed to read vbmeta partitions'      = 'first stage init found no vbmeta to verify'
        'Failed to open AvbHandle'              = 'verified boot did not open'
        "Failed to setup verity for '/odm'"     = 'odm was not mounted with dm-verity'
        'Failed to create bow device'           = 'the kernel has no dm-bow, so /data cannot keep a checkpoint'
        'Failed to add bow target'              = 'the kernel has no dm-bow, so /data cannot keep a checkpoint'
        'failed to create temporary tombstone'  = 'a program that hung or crashed left no trace, as /data refused the file'
        "Unable to write to file '/sys/kernel/security/dsa_su/control'" = 'the su guard was not told where su is, so every app finds it'
        'controller cpuset is not found'        = 'the cpuset controller Android mounts is missing'
        'swapon_all'                            = 'init started a swap on the kernel process'
        'zram0'                                 = 'init touched zram on the kernel process'
        # A first boot waits for each of these, and the image leaves it nothing of the kind to do.
        'cppreopts took'                        = 'the first boot copied compiled apps to /data'
        '--compilation-reason=first-boot'       = 'the first boot compiled an app of the image'
        'is kOatContextOutOfDate'               = 'an app of the image is compiled for other shared libraries than Android loads it with'
    }
    foreach ($line in $forbidden.Keys) {
        foreach ($where in @(@{ name = $console.Name; text = $text }, @{ name = 'logcat'; text = $logcat })) {
            if ($where.text.Contains($line)) {
                $problems.Add("$($forbidden[$line]): $($where.name) says '$line'")
            }
        }
    }
    foreach ($disk in '/metadata', '/mnt/vendor/dsa-data') {
        if ($logcat -notmatch "Trimmed [1-9][0-9]* bytes on $([regex]::Escape($disk)) ") {
            $problems.Add("Android's trim gave back nothing of $disk, so what is free there keeps its room on the host's disk")
        }
    }
    # Android's APEXes are file systems in files of the image, whose pages are the host's already.
    # The kernel says which one it keeps a second copy of all the same, and why.
    $twice = @(Select-String -LiteralPath $console.FullName -SimpleMatch -Pattern 'is in memory twice')
    $twice | ForEach-Object { Write-Host $_.Line }
    foreach ($line in ($twice | Where-Object { $_.Line.Contains(', on erofs,') } | Select-Object -First 5)) {
        $problems.Add("a file of the image is in memory twice: $($line.Line)")
    }
    # The same of the files in an APEX that are compressed, or that no host's pages are used for.
    $kept = @(Select-String -LiteralPath $console.FullName -Pattern 'the kernel keeps a copy of what is read of .* of /\S+/apex/\S+:')
    foreach ($line in ($kept | Select-Object -First 5)) {
        $problems.Add("what is read of an APEX is in memory twice: $($line.Line)")
    }
    Select-String -LiteralPath $console.FullName -SimpleMatch -Pattern 'avb', 'verity', 'cpuset', 'bow', '/data' |
        Select-Object -First 80 | ForEach-Object { Write-Host $_.Line }
    # The add-on disk's own partition and the one over the add-on's image are each a mount.
    $mounted = @(Select-String -Path (Join-Path $logs 'android-*.log*') -Pattern 'erofs:? \(device (addons\d+)\): mounted' |
        ForEach-Object { $_.Matches[0].Groups[1].Value } | Sort-Object -Unique)
    Write-Host "mounted from the add-on disk: $($mounted -join ', ')"
    if ($mounted.Count -ne 2) {
        $problems.Add("Android was started with an add-on, and the kernel mounted $($mounted.Count) partitions of the add-on disk, not the disk's own and the add-on's image")
    }
    # The test kernel's walks of PermissionController.apk, read and mapped, in two programs.
    $walks = @(Select-String -LiteralPath $console.FullName -SimpleMatch -Pattern 'hosted mapped apk:')
    $walks | ForEach-Object { Write-Host $_.Line }
    if ($walks.Count -eq 0) { Write-Host 'the kernel said nothing of PermissionController.apk read and mapped' }
}

if ($problems.Count -gt 0) {
    foreach ($problem in $problems) { Write-Host "::error::$problem" }
    exit 1
}
Write-Host 'Android booted on the kernel process with its own mount table, verified, and opened a window'
