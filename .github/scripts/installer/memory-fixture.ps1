# A stand-in for dsa.exe for the pictures of the settings app's Memory page. The installer
# test has no real Android image, so no kernel says what its memory holds; this answers
# `dsa memory --json` with a report that has every part (apps, Android's system, its kernel and
# DSA's programs), and hands every other command (the settings among them) to the real dsa.exe.
# Dot-source it, then:
#
#   $fake = New-MemoryFixture "$env:RUNNER_TEMP\memory" "$env:PROGRAM_DIR\dsa.exe"
#   $env:DSA_CLI = $fake

function New-MemoryFixture([string]$Dir, [string]$RealDsa) {
    New-Item -ItemType Directory -Force $Dir | Out-Null
    function Row($About, $Title, $Text, $Package, $Presence, $Pids, $Kb) {
        [ordered]@{ about = $About; title = $Title; text = $Text; package_name = $Package
            presence = $Presence; pids = @($Pids); size_kb = $Kb }
    }
    $report = [ordered]@{
        guest = $null
        host = @()
        breakdown = [ordered]@{
            total_kb = 716800; private_kb = 307200; shared_kb = 409600; files_kb = 51200; free_kb = 10240
            parts = @(
                [ordered]@{ part = 'apps'; size_kb = 153600; rows = @(
                    (Row '' 'Notes' '' 'com.example.notes' 'front' @(4120, 4128) 71680)
                    (Row 'google_play' 'Google Play services' 'What Google apps need: accounts, messages and updates' '' '' @(4200, 4204) 61440)
                    (Row '' 'Clock' '' 'com.example.clock' 'cached' @(4300) 12288)
                    (Row '' 'Files' '' 'com.example.files' 'background' @(4310) 8192)) }
                [ordered]@{ part = 'system'; size_kb = 163840; rows = @(
                    (Row 'system_server' 'Android system' 'Keeps apps, windows, notifications and permissions working' '' '' @(4400) 92160)
                    (Row 'zygote' 'App starter' 'Starts every app from a prepared copy, so it opens fast' '' '' @(4410) 40960)
                    (Row 'hardware' 'Hardware services' "Lets Android use this computer's screen, sensors, sound and other devices" '' '' @(4420, 4424, 4428) 20480)
                    (Row '' 'vendor.example.thing' '' '' '' @(4430) 10240)) }
                [ordered]@{ part = 'kernel'; size_kb = 337920; rows = @(
                    (Row 'shared_memory' 'Memory programs share' "Pictures and data that Android's programs hand to each other without copying" '' '' @() 204800)
                    (Row 'file_pages' 'Contents of files' "Parts of Android's files kept so they open at once" '' '' @() 81920)
                    (Row 'page_tables' 'Memory maps' 'Where the memory of each program is' '' '' @() 40960)
                    (Row 'held_free' 'Held, not in use' 'Free pieces that are too small to give back to this computer' '' '' @() 10240)) }
                [ordered]@{ part = 'programs'; size_kb = 61440; rows = @(
                    (Row 'window_manager' 'Window manager' 'Shows each Android app as a window of this computer' '' '' @(5312) 30720)
                    (Row 'renderer' 'Graphics renderer' "Draws the apps' pictures on the graphics card" '' '' @(5320) 20480)
                    (Row 'service' 'DSA service' 'Starts and stops Android for every user of this computer and answers the settings app' '' '' @(2200) 10240)) }
            )
        }
    }
    $report | ConvertTo-Json -Depth 8 -Compress | Set-Content -Encoding ascii "$Dir\memory.json"
    $cmd = @"
@echo off
if "%~1"=="memory" (
  type "%~dp0memory.json"
  exit /b 0
)
"$RealDsa" %*
"@
    Set-Content -Encoding ascii "$Dir\dsa.cmd" $cmd
    "$Dir\dsa.cmd"
}
