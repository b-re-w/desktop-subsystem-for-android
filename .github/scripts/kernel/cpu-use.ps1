# cpu-use.ps1 mark|report <file>: what used the Windows host's processors while a kernel ran.
# `mark` keeps each process's processor time so far in <file>. `report` says how many processors
# the host has and how busy they are now, then the processes that used the most processor time
# since the mark, those that started since included. A process that ended since is not listed.
#
# A check of the guest that needs every processor at once (the sixth check of tests/init.S) fails
# either because the guest's kernel did not run its threads at once, or because the host gave
# them fewer processors. The guest says which when it fails; this says what the host ran instead.
# Both are read once, at the mark and at the failure, so nothing runs in between.
param(
    [Parameter(Mandatory)] [ValidateSet('mark', 'report')] [string]$What,
    [Parameter(Mandatory)] [string]$File
)
$ErrorActionPreference = 'Stop'

# The processor time of a process so far, in milliseconds: 0 for one the runner may not look at.
function Get-Used($process) {
    try { [int64]$process.TotalProcessorTime.TotalMilliseconds } catch { 0 }
}

if ($What -eq 'mark') {
    Get-Process | ForEach-Object { '{0} {1}' -f $_.Id, (Get-Used $_) } |
        Set-Content -LiteralPath $File
    exit 0
}

$before = @{}
foreach ($line in Get-Content -LiteralPath $File) {
    $id, $ms = $line.Trim() -split ' '
    if ($ms) { $before[[int]$id] = [int64]$ms }
}
$load = (Get-CimInstance Win32_Processor | Measure-Object -Property LoadPercentage -Average).Average
'== what used the host''s processors since the kernel started'
"processors: $([Environment]::ProcessorCount), busy now: $load%"
Get-Process | ForEach-Object {
    $known = $before.ContainsKey($_.Id)
    [pscustomobject]@{
        Used = (Get-Used $_) - $(if ($known) { $before[$_.Id] } else { 0 })
        Id   = $_.Id
        Name = $_.ProcessName
        New  = -not $known
    }
} | Sort-Object Used -Descending | Select-Object -First 20 | ForEach-Object {
    '{0,8} ms  {1,6}  {2}{3}' -f $_.Used, $_.Id, $_.Name, $(if ($_.New) { ' (started since)' } else { '' })
}
