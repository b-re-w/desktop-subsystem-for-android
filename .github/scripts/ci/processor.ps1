# Says which processor this Windows computer has and which hypervisor, on the console and in the summary of
# the workflow's run: the runners of one name are not all alike, and what a compartment does as its code
# is taken out differs from one maker's processors to the other's.
$ErrorActionPreference = 'Stop'
$processor = Get-CimInstance Win32_Processor | Select-Object -First 1
$computer = Get-CimInstance Win32_ComputerSystem
$system = Get-CimInstance Win32_OperatingSystem
# Windows has one for each maker's processors, and starts the one that is this computer's.
$file = if ($processor.Manufacturer -eq 'AuthenticAMD') { 'hvax64.exe' } else { 'hvix64.exe' }
$path = Join-Path $env:SystemRoot "System32\$file"
$hypervisor = if (Test-Path $path) { "$file $((Get-Item $path).VersionInfo.ProductVersion)" } else { "no $file" }
$lines = @(
    "processor: $($processor.Name.Trim()), $($processor.Manufacturer), $($processor.Description), $($processor.NumberOfLogicalProcessors) logical, $($processor.MaxClockSpeed) MHz"
    "computer: $($computer.Manufacturer) $($computer.Model), Windows $($system.Version), a hypervisor below or its own: $($computer.HypervisorPresent), $hypervisor"
)
$lines | Write-Output
if ($env:GITHUB_STEP_SUMMARY) {
    $lines | ForEach-Object { "$_  " } | Add-Content -Encoding utf8 $env:GITHUB_STEP_SUMMARY
}
