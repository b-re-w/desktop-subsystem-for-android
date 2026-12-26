# Checks the firewall's rules that the installer makes for the program of Android's processes
# (dsa-process.exe), at one point of the installer's test. The points come in this order:
#
#   made       a first installation made them, and with them Windows does not ask when the
#              program listens. The user then changes one and removes another.
#   kept       a repair or an upgrade left them as the user has them.
#   cancelled  an uninstall that fails at its end, and is rolled back, left them so too.
#   removed    uninstalling left none, and left another program's rule of the same name.
#
# An app's own program, which the service makes as Android lists the app, and its rule are made
# here before the uninstall that fails: they stay after it, and are gone after the one that works.
#
#   .github/scripts/installer/firewall-rules.ps1 made $env:PROGRAM_DIR <the program that listens>
#
# The program that listens is the test `reach` of dsx-process, built and not run. As itself it
# starts itself inside an app container, where Android's processes are, and listens there. With
# DSX_TEST_INSIDE_TO_LISTEN set it only listens.
#
# It turns this computer's firewall on while it checks, so it is for a computer made for tests.
param(
    [Parameter(Mandatory)] [ValidateSet('made', 'kept', 'cancelled', 'removed')] [string] $Point,
    [Parameter(Mandatory)] [string] $ProgramFolder,
    [string] $Listener
)
$ErrorActionPreference = 'Stop'

$program = Join-Path $ProgramFolder 'dsa-process.exe'
$private = 'Desktop Subsystem for Android apps (private networks)'
$public = 'Desktop Subsystem for Android apps (public networks)'
$domain = 'Desktop Subsystem for Android apps (domain networks)'
# Another program's rule, with the name of one of DSA's.
$another = "$env:WINDIR\notepad.exe"
$record = 'HKLM:\SOFTWARE\thisisthepy\DSA'
# An app of a user who is not this one, so the service that runs here leaves it alone.
$apps = Join-Path $ProgramFolder 'apps'
$app = Join-Path $apps 'S-1-5-21-1-2-3-1001\org.example.chat'
$appProgram = "$app\process\Chat.exe"
$appRule = 'DSA: Chat (private networks)'
# The firewall's own numbers.
$in = 1; $block = 0; $allow = 1; $anyProtocol = 256
$onDomain = 1; $onPrivate = 2; $onPublic = 4

$firewall = New-Object -ComObject HNetCfg.FwPolicy2

function Get-Rules([string] $Of) {
    @($firewall.Rules | Where-Object {
        $_.ApplicationName -and [Environment]::ExpandEnvironmentVariables($_.ApplicationName) -eq $Of
    })
}

function Show-Rules([object[]] $Rules) {
    ($Rules | Format-List Name, Description, ApplicationName, Enabled, Direction, Protocol, LocalPorts,
        LocalAddresses, RemoteAddresses, Profiles, Action, EdgeTraversal | Out-String).Trim() | Out-Host
}

function Assert-Rule([object[]] $Rules, [string] $Name, [int] $Networks, [int] $Action) {
    $rule = @($Rules | Where-Object Name -CEQ $Name)
    if ($rule.Count -ne 1) { throw "there are $($rule.Count) rules named '$Name'" }
    $rule = $rule[0]
    $wrong = @(
        if (-not $rule.Enabled) { 'it is off' }
        if ($rule.Direction -ne $in) { "its direction is $($rule.Direction)" }
        if ($rule.Profiles -ne $Networks) { "its networks are $($rule.Profiles)" }
        if ($rule.Action -ne $Action) { "its action is $($rule.Action)" }
        if ($rule.Protocol -ne $anyProtocol) { "its protocol is $($rule.Protocol)" }
        if ($rule.LocalPorts -notin $null, '', '*') { "its ports are $($rule.LocalPorts)" }
        if ($rule.LocalAddresses -ne '*' -or $rule.RemoteAddresses -ne '*') { 'it is for some addresses only' }
        if ($rule.EdgeTraversal) { 'it lets in what comes through a tunnel' }
    )
    if ($wrong) { throw "the rule '$Name' is not right: $($wrong -join ', ')" }
}

# Whether Windows asked about a program, or wanted to: as it asks it adds rules of its own that
# block the program until it has an answer, and where it has nobody to ask it writes event 2011.
function Test-Asked([string] $Of, [int] $Rules, [datetime] $Since) {
    if (@(Get-Rules $Of).Count -ne $Rules) { return $true }
    $name = Split-Path -Leaf $Of
    $events = Get-WinEvent -ErrorAction SilentlyContinue -FilterHashtable @{
        LogName = 'Microsoft-Windows-Windows Firewall With Advanced Security/Firewall'; Id = 2011; StartTime = $Since
    }
    [bool] ($events | Where-Object { $_.ToXml() -match [regex]::Escape($name) })
}

$listens = 'fr28_programs_of_the_host_reach_a_listener_in_the_container_over_loopback'
$arguments = '--exact', $listens, '--ignored', '--nocapture'

# Listens as the program $Path until Windows has asked or $Seconds have gone, and answers
# whether it asked.
function Test-Listening([string] $Path, [int] $Seconds) {
    $before = @(Get-Rules $Path).Count
    $since = Get-Date
    $said = Join-Path $env:RUNNER_TEMP 'listener.txt'
    $env:DSX_TEST_INSIDE_TO_LISTEN = '1'
    $env:DSX_TEST_ONLY_LISTEN = '1'
    try {
        $listening = Start-Process $Path -PassThru -NoNewWindow -RedirectStandardOutput $said -ArgumentList $arguments
    } finally {
        Remove-Item Env:DSX_TEST_INSIDE_TO_LISTEN, Env:DSX_TEST_ONLY_LISTEN
    }
    try {
        $deadline = (Get-Date).AddSeconds(30)
        while (-not (Select-String -Quiet -Path $said -Pattern 'ports \d+ \d+')) {
            if ($listening.HasExited -or (Get-Date) -gt $deadline) { Get-Content $said | Out-Host; throw "$Path did not listen" }
            Start-Sleep -Milliseconds 200
        }
        $deadline = (Get-Date).AddSeconds($Seconds)
        do {
            if (Test-Asked $Path $before $since) { return $true }
            Start-Sleep -Milliseconds 500
        } while ((Get-Date) -lt $deadline)
        $false
    } finally {
        if (-not $listening.HasExited) { $listening.Kill(); $listening.WaitForExit() }
    }
}

# With the firewall on and asking, a program without a rule is asked about, and dsa-process.exe
# is not.
function Assert-NotAsked {
    $settings = Get-NetFirewallProfile
    $kept = "$env:RUNNER_TEMP\dsa-process.exe"
    $unknown = "$env:RUNNER_TEMP\program-without-a-rule.exe"
    Copy-Item $program $kept
    try {
        Set-NetFirewallProfile -All -Enabled True -DefaultInboundAction Block -AllowInboundRules True -NotifyOnListen True
        Get-NetConnectionProfile | Format-Table Name, NetworkCategory | Out-Host

        Copy-Item $Listener $unknown
        if (-not (Test-Listening $unknown 30)) {
            throw "Windows did not ask about a program without a rule, so this computer cannot show that it does not ask about dsa-process.exe"
        }
        Write-Host 'Windows asks about a program that has no rule'

        Copy-Item -Force $Listener $program
        if (Test-Listening $program 30) {
            Show-Rules (Get-Rules $program)
            throw 'Windows asked about dsa-process.exe when it listened'
        }
        # Inside an app container, where Android's processes are. Programs of this computer
        # still reach what listens there, whatever the rules say of other computers.
        $since = Get-Date
        $rules = @(Get-Rules $program).Count
        & $program @arguments | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "listening in an app container failed ($LASTEXITCODE)" }
        if (Test-Asked $program $rules $since) {
            Show-Rules (Get-Rules $program)
            throw 'Windows asked about dsa-process.exe when it listened in an app container'
        }
        Write-Host 'Windows does not ask about dsa-process.exe'
    } finally {
        Copy-Item -Force $kept $program
        foreach ($old in $settings) {
            Set-NetFirewallProfile -Name $old.Name -Enabled $old.Enabled -DefaultInboundAction $old.DefaultInboundAction `
                -AllowInboundRules $old.AllowInboundRules -NotifyOnListen $old.NotifyOnListen
        }
        # The question itself, and the rules Windows made with it.
        Get-CimInstance Win32_Process -Filter "Name = 'rundll32.exe'" |
            Where-Object CommandLine -Match 'firewall' | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
        Get-NetFirewallApplicationFilter -PolicyStore PersistentStore | Where-Object Program -EQ $unknown |
            Get-NetFirewallRule | Remove-NetFirewallRule
    }
}

# Uninstalls, and fails as the last step: the rollback is the same as when the user cancels. The
# step that fails is added to Windows Installer's own copy of the package, and runs only with
# DSATESTFAIL set, so the uninstall after this one is the package's own.
function Invoke-FailingUninstall {
    $entry = @(Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*' |
        Where-Object { $_.DisplayName -eq 'Desktop Subsystem for Android (test package)' -and $_.PSChildName -like '{*}' -and $_.WindowsInstaller -eq 1 })
    if ($entry.Count -ne 1) { throw "$($entry.Count) packages of DSA are installed" }
    $product = $entry[0].PSChildName
    function Invoke-Com($Object, [string] $Member, [string] $Kind, [object[]] $Values) {
        $Object.GetType().InvokeMember($Member, $Kind, $null, $Object, $Values)
    }
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $package = Invoke-Com $installer 'ProductInfo' 'GetProperty' @($product, 'LocalPackage')
    $database = Invoke-Com $installer 'OpenDatabase' 'InvokeMethod' @($package, 1)
    $view = Invoke-Com $database 'OpenView' 'InvokeMethod' @("SELECT ``Sequence`` FROM ``InstallExecuteSequence`` WHERE ``Action`` = 'InstallFinalize'")
    Invoke-Com $view 'Execute' 'InvokeMethod' $null | Out-Null
    $last = [int] (Invoke-Com (Invoke-Com $view 'Fetch' 'InvokeMethod' $null) 'StringData' 'GetProperty' @(1)) - 1
    Invoke-Com $view 'Close' 'InvokeMethod' $null | Out-Null
    # 3106: a command line (34), run in the script (1024) as the system (2048), whose failure counts.
    foreach ($query in @(
        "INSERT INTO ``CustomAction`` (``Action``, ``Type``, ``Source``, ``Target``) VALUES ('DsaTestFail', 3106, 'TARGETDIR', '[SystemFolder]cmd.exe /c exit 1')"
        "INSERT INTO ``InstallExecuteSequence`` (``Action``, ``Condition``, ``Sequence``) VALUES ('DsaTestFail', 'DSATESTFAIL', $last)"
    )) {
        $view = Invoke-Com $database 'OpenView' 'InvokeMethod' @($query)
        Invoke-Com $view 'Execute' 'InvokeMethod' $null | Out-Null
        Invoke-Com $view 'Close' 'InvokeMethod' $null | Out-Null
    }
    Invoke-Com $database 'Commit' 'InvokeMethod' $null | Out-Null
    # The package's file stays open until the last of these objects is gone.
    foreach ($object in $view, $database, $installer) { [Runtime.InteropServices.Marshal]::FinalReleaseComObject($object) | Out-Null }
    [GC]::Collect(); [GC]::WaitForPendingFinalizers()

    $log = Join-Path $env:RUNNER_TEMP 'failing-uninstall.log'
    $run = Start-Process msiexec -Wait -PassThru -ArgumentList '/x', $product, '/qn', '/l*v', "`"$log`"", 'DSATESTFAIL=1'
    if ($run.ExitCode -ne 1603 -or -not (Select-String -Quiet -Path $log -Pattern 'DsaTestFail.*returned actual error code 1')) {
        Get-Content $log -Tail 80 | Out-Host
        throw "the uninstall did not fail where it was meant to ($($run.ExitCode))"
    }
    if (-not (Test-Path $program)) { throw 'the uninstall that failed did not put the program back' }
}

# What the service has Windows do before a process of the app is ended: start dsa-notice.exe.
$exits = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\SilentProcessExit\Chat (DSA).exe'
$options = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\Chat (DSA).exe'

if ($Point -eq 'cancelled') {
    New-Item -Force $exits, $options | Out-Null
    Set-ItemProperty $exits -Name MonitorProcess -Value "`"$(Join-Path $ProgramFolder 'dsa-notice.exe')`" %e"
    Set-ItemProperty $exits -Name ReportingMode -Value 1 -Type DWord
    Set-ItemProperty $options -Name GlobalFlag -Value 0x200 -Type DWord
    New-Item -ItemType Directory -Force "$app\process\en-US" | Out-Null
    New-Item -ItemType HardLink -Path $appProgram -Target $program | Out-Null
    Set-Content "$app\process\en-US\Chat.exe.mui" 'its name and icon'
    Set-Content "$app\made.json" '{"package":"org.example.chat","label":"Chat","name":"Chat","rules":true}'
    New-NetFirewallRule -DisplayName $appRule -Program $appProgram -Direction Inbound -Action Allow -Profile Private | Out-Null
    Invoke-FailingUninstall
    if (-not (Test-Path $exits) -or -not (Test-Path $options)) { throw 'the uninstall that failed took back what Windows does as an app is ended' }
    if (-not (Test-Path $appProgram)) { throw "the uninstall that failed removed the app's program $appProgram" }
    if (@(Get-Rules $appProgram).Count -ne 1) { throw "the uninstall that failed left $(@(Get-Rules $appProgram).Count) rules of the app's program, not 1" }
}
$rules = @(Get-Rules $program)
Show-Rules $rules
switch ($Point) {
    'made' {
        if ($rules.Count -ne 3) { throw "the installation made $($rules.Count) rules, not 3" }
        Assert-Rule $rules $private $onPrivate $allow
        Assert-Rule $rules $public $onPublic $block
        Assert-Rule $rules $domain $onDomain $block
        # Windows found the words for this rule in dsa-app-window.exe, in the user's language.
        if (-not $rules[0].Description -or $rules[0].Description.StartsWith('@')) {
            throw "Windows does not show the rule's description: '$($rules[0].Description)'"
        }
        # No other program of DSA's has a rule.
        $others = @($firewall.Rules | Where-Object {
            $_.ApplicationName -and $_.ApplicationName.StartsWith($ProgramFolder, 'OrdinalIgnoreCase') -and
            $_.ApplicationName -ne $program
        })
        if ($others) { Show-Rules $others; throw "other programs of DSA's have rules" }
        Assert-NotAsked
        if (@(Get-Rules $program).Count -ne 3) { throw 'the rules changed while the program listened' }

        # What the user does: lets others in on public networks, under a name of their own, and
        # removes the rule for domain networks.
        $rule = @($rules | Where-Object Name -CEQ $public)[0]
        $rule.Action = $allow
        $rule.Name = 'My public networks'
        $firewall.Rules.Remove($domain)
        New-NetFirewallRule -DisplayName $private -Program $another -Direction Inbound -Action Block | Out-Null
    }
    { $_ -in 'kept', 'cancelled' } {
        if ($rules.Count -ne 2) { throw "the user left 2 rules, and now there are $($rules.Count)" }
        Assert-Rule $rules $private $onPrivate $allow
        Assert-Rule $rules 'My public networks' $onPublic $allow
        # Without the record the next update would take the rules for the user's own answer.
        if (-not (Get-ItemProperty $record).FirewallRules) { throw "the record of the rules is gone from $record" }
    }
    'removed' {
        if ((Test-Path $exits) -or (Test-Path $options)) { throw 'Windows still has what it does before an app of DSA is ended' }
        if ($rules) { throw "uninstalling left $($rules.Count) rules" }
        $ofApps = @(Get-Rules $appProgram)
        if ($ofApps) { Show-Rules $ofApps; throw "uninstalling left the rule of an app's program" }
        if (Test-Path $apps) { throw "uninstalling left the apps' programs: $((Get-ChildItem -Recurse $apps).FullName -join ', ')" }
        $theirs = @(Get-Rules $another)
        if ($theirs.Count -ne 1 -or $theirs[0].Name -cne $private) { Show-Rules $theirs; throw "uninstalling changed another program's rule" }
        Get-NetFirewallApplicationFilter -PolicyStore PersistentStore | Where-Object Program -EQ $another |
            Get-NetFirewallRule | Remove-NetFirewallRule
        if ((Get-ItemProperty $record -ErrorAction SilentlyContinue).FirewallRules) { throw "uninstalling left the record of the rules in $record" }
    }
}
