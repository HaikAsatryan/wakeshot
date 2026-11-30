#Requires -Version 7

<#
.SYNOPSIS
Installs the Microsoft Store build of Wakeshot from a locally signed package and checks it for real on this PC, with
real power writes on an active throwaway copy of the power plan: it holds and puts the values back; removal and a reset
during a hold put them back; after a removal that ends a frozen tray, the guard restores and starts no tray; a newer
version waits while the tray runs; the wakeshot command works through its alias, and `wakeshot run` runs its command
outside the package. One line per check; exit 0 when all pass, 1 when any fails, 2 when it refuses to run.

.DESCRIPTION
The script builds nothing: it takes a signed .msixbundle or .msix of version 1.0.0.0, signed with a throwaway
certificate whose subject is the manifest's Publisher (CN=FB1CFE2F-1735-4355-ACAD-29AD439EAEE3) and which is in
Cert:\CurrentUser\My with its private key. It puts that certificate in Cert:\LocalMachine\TrustedPeople and packs a
1.0.1.0 package of the same exes with pack-msix.ps1 for the update step.

Run it elevated: the certificate store and the process checks need it. Every install, removal, reset and `wakeshot`
call still runs at Medium, as a user runs them: through a shortcut opened with explorer.exe, which starts Windows
PowerShell 5.1 at Medium (research.md, "Medium launches through Explorer and console stop events"). The tray starts
from shell:AppsFolder through Explorer, as Start and the install command start it. The script keeps the PC from
sleeping while it runs with a system request of its own (SetThreadExecutionState), which writes no setting.

The steps:

1. Install at Medium. `wakeshot automatic off` through the alias before the first start: agents that run during the
   test (this script is often run by one) would hold too. Start from shell:AppsFolder: a tray and no guard, the data in
   LocalState, a start header that names the Store build and the package. One screen capture of the corner where
   notices show, when the screen is not locked. The startup task's state before and after the first start (step 10).
2. `wakeshot keep-awake 30m`: the copy's lid action and battery sleep change, the journal is in %USERPROFILE%\.wakeshot,
   no RunOnce value in the real HKCU, a guard runs, and its command line names both folders and the Store build.
3. `wakeshot keep-awake off`: values back, the journal and its folder gone, the guard gone.
4. `wakeshot run` of a probe (a small C# exe, compiled here with the .NET Framework's csc) that writes an HKCU value and
   a new folder under %LOCALAPPDATA%, prints its package identity and exits 300: no identity, real writes, output
   through, exit code 300, the hold seen while it ran (Automatic on for this step). Exit codes 70000, -2, 127 and 126,
   the hidden helper refused, output in a real console, Ctrl+C to the console, and one run from this elevated shell.
5. Hold, then removal at Medium: values back before the tray ends, the journal, its folder and LocalState gone, no
   package process left.
6. Install again, hold, freeze the tray (NtSuspendProcess), removal at Medium: Windows ends the tray at about 30 to
   34 s, the guard restores and exits (whether before or after LocalState goes is logged), and no tray starts in the
   next 2.5 minutes. LocalState must be gone at the end.
   6b (unless -SkipGiveUp). The same, with Local\Wakeshot.Journal held by a Medium helper so every restore fails: after
   about 2 minutes the guard reads its package twice, 5 s apart, finds it gone, gives up and exits 1, no
   wakeshot-tray.exe starts at all (a process start trace), and the journal stays. The log opens its file for each
   line and makes no folder, so the script makes LocalState\logs again once the removal has deleted it, to read what
   the guard decided. 6c. Install again: the first start restores that journal.
7. Covered by unit tests (the give-up rule needs a fault hook); 6b runs it live.
8. Hold, then Add-AppxPackage of 1.0.1.0 (a bundle when the input is one): plain, -ForceApplicationShutdown and
   -DeferRegistrationWhenPackagesAreInUse. The tray keeps running and holding; after `keep-awake off` and Quit (a plain
   taskkill), the next start runs 1.0.1.0.
9. Hold, then Reset-AppxPackage at Medium: what the tray logged, LocalState emptied, where the journal is, values back
   at once or at the next start. 9b (unless -SkipGiveUp). Reset with a frozen tray and the journal lock held: Windows
   starts the tray again after a reset; the guard gives up, asks Explorer to open the package's app and exits 1; the
   tray that this starts finds the other one and exits; the first one restores once the lock is free. 9c. The same, but
   the script ends the tray that Windows started, so the guard's ask has to bring the app: one tray, with the package
   identity and no arguments, which restores once the lock is free. Every tray start and every explorer.exe start is
   listed.

The end, whatever stops the run: Quit or end every process of the package, remove the package at Medium, put back the
active plan and its values if they differ, delete the copy, delete the probe's value and folders, remove the
certificate from its stores by thumbprint (TrustedPeople, My, and the copy without the key that
New-SelfSignedCertificate puts in Cert:\CurrentUser\CA), then compare every value with BEFORE. Windows' own records of
the package (its notification settings key and its notify icon entry) are not ours and stay.

It refuses (exit 2, nothing changed) unless it runs elevated, and while a wakeshot-tray.exe runs, a known keep-awake
app runs, a Haik.Wakeshot package is installed, a GitHub or Store journal exists, the active plan is a copy from a cut
run, or the certificate is not the throwaway one. Quit the installed Wakeshot first, from its menu.

.EXAMPLE
./packaging/store-e2e.ps1 -Package <folder>\Wakeshot_1.0.0.0_x64_arm64.msixbundle -Thumbprint <sha1> -WorkDir <new folder>

.EXAMPLE
pwsh -NoProfile -File packaging\store-e2e.ps1 -Package <bundle> -Thumbprint <sha1> -WorkDir <new folder> -SkipGiveUp *> <log>
#>
[CmdletBinding()]
param(
    # The signed .msixbundle or .msix, version 1.0.0.0.
    [Parameter(Mandatory)]
    [string] $Package,

    # The SHA-1 thumbprint of the throwaway signing certificate in Cert:\CurrentUser\My. The end removes it.
    [Parameter(Mandatory)]
    [string] $Thumbprint,

    # Jobs, logs, the 1.0.1.0 package, the probe and BEFORE go here. It must be empty or not exist yet.
    [Parameter(Mandatory)]
    [string] $WorkDir,

    # Leaves out 6b, 6c, 9b and 9c, about 11 minutes of waits for the guard's 2 minute give-up.
    [switch] $SkipGiveUp
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

$Name = 'Haik.Wakeshot'
$Family = 'Haik.Wakeshot_ys8fx5e73rvh0'
$Subject = 'CN=FB1CFE2F-1735-4355-ACAD-29AD439EAEE3'
$OldVersion = '1.0.0.0'
$NewVersion = '1.0.1.0'
$CopyName = 'Wakeshot test store-e2e'
$LocalAppData = [Environment]::GetFolderPath('LocalApplicationData')
$UserProfile = [Environment]::GetFolderPath('UserProfile')
$PackageData = Join-Path $LocalAppData "Packages\$Family"
$LocalState = Join-Path $PackageData 'LocalState'
$StoreLog = Join-Path $LocalState 'logs\wakeshot.log'
$StateFile = Join-Path $LocalState 'state.json'
$Holds = Join-Path $LocalState 'holds'
# The Store build's journal folder (store.rs, DataDir): only while settings are overridden.
$JournalDir = Join-Path $UserProfile '.wakeshot'
$Journal = Join-Path $JournalDir 'journal.json'
$GithubJournal = Join-Path $LocalAppData 'Wakeshot\journal.json'
$GithubLog = Join-Path $LocalAppData 'Wakeshot\logs\wakeshot.log'
$Alias = Join-Path $LocalAppData 'Microsoft\WindowsApps\wakeshot.exe'
$AppsFolder = "shell:AppsFolder\$Family!App"
# Where Windows keeps the startup task's state, State 2 for on (research.md, "MSIX: startup task, alias, deferred
# updates, restart, bundle and tray icon"; undocumented).
$StartupSub = "Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData\$Family\WakeshotStartup"
$RunOnceSub = 'Software\Microsoft\Windows\CurrentVersion\RunOnce'
$ProbeSub = 'Software\WakeshotStoreE2e'
$WinPs = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
$Explorer = Join-Path $env:SystemRoot 'explorer.exe'
$GuidPattern = '[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}'
$SubButtons = [guid]'4f971e89-eebd-4455-a8de-9e59040e7347'
$LidAction = [guid]'5ca83367-6e45-459f-a27b-476b1d01c936'
$SubSleep = [guid]'238c9fa8-0aad-41ed-83f4-97be242c8f20'
$StandbyIdle = [guid]'29f6c1db-86da-48c5-9fdb-f2b67b1f44da'
# Other keep-awake apps change the same settings or hold the PC awake beside the test (CLAUDE.md, "Rules").
$KeepAwakeApps = 'PowerToys.Awake', 'Caffeine', 'caffeine32', 'caffeine64', 'DontSleep', 'DontSleep_x64', 'Amphetamine',
'Insomnia', 'NoSleep', 'KeepAwake', 'Espresso', 'MouseJiggler', 'Move Mouse'

if (-not ('StoreE2e.Native' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

namespace StoreE2e {
    public static class Native {
        internal const uint QueryLimited = 0x1000;
        internal const uint Synchronize = 0x00100000;
        const uint SuspendResume = 0x0800;
        const uint TokenQuery = 0x0008;

        [DllImport("kernel32.dll", SetLastError = true)] internal static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
        [DllImport("kernel32.dll")] internal static extern bool CloseHandle(IntPtr handle);
        [DllImport("kernel32.dll")] internal static extern uint WaitForSingleObject(IntPtr handle, uint ms);
        [DllImport("kernel32.dll")] internal static extern bool GetExitCodeProcess(IntPtr process, out uint code);
        [DllImport("kernel32.dll")] internal static extern bool GetProcessTimes(IntPtr process, out long creation, out long exit, out long kernel, out long user);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern int GetPackageFullName(IntPtr process, ref uint length, StringBuilder name);
        [DllImport("advapi32.dll", SetLastError = true)] static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
        [DllImport("advapi32.dll", SetLastError = true)] static extern bool GetTokenInformation(IntPtr token, int cls, IntPtr info, uint length, out uint needed);
        [DllImport("advapi32.dll")] static extern IntPtr GetSidSubAuthority(IntPtr sid, uint index);
        [DllImport("advapi32.dll")] static extern IntPtr GetSidSubAuthorityCount(IntPtr sid);
        [DllImport("ntdll.dll")] static extern int NtSuspendProcess(IntPtr process);
        [DllImport("powrprof.dll")] static extern uint PowerReadACValueIndex(IntPtr root, ref Guid scheme, ref Guid sub, ref Guid setting, out uint value);
        [DllImport("powrprof.dll")] static extern uint PowerReadDCValueIndex(IntPtr root, ref Guid scheme, ref Guid sub, ref Guid setting, out uint value);
        [DllImport("kernel32.dll")] static extern uint SetThreadExecutionState(uint flags);
        [DllImport("user32.dll")] static extern IntPtr GetShellWindow();
        [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out int pid);
        [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
        [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);

        public static string PackageOf(int pid) {
            IntPtr process = OpenProcess(QueryLimited, false, pid);
            if (process == IntPtr.Zero) return "not opened (" + Marshal.GetLastWin32Error() + ")";
            try {
                uint length = 0;
                int rc = GetPackageFullName(process, ref length, null);
                if (rc == 15700) return "none";
                if (rc != 122) return "error " + rc;
                StringBuilder name = new StringBuilder((int)length);
                rc = GetPackageFullName(process, ref length, name);
                return rc == 0 ? name.ToString() : "error " + rc;
            } finally {
                CloseHandle(process);
            }
        }

        // The token's mandatory label: 0x2000 is Medium, 0x3000 High.
        public static string Integrity(int pid) {
            IntPtr process = OpenProcess(QueryLimited, false, pid);
            if (process == IntPtr.Zero) return "not opened (" + Marshal.GetLastWin32Error() + ")";
            IntPtr token = IntPtr.Zero;
            try {
                if (!OpenProcessToken(process, TokenQuery, out token)) return "no token (" + Marshal.GetLastWin32Error() + ")";
                uint needed;
                GetTokenInformation(token, 25, IntPtr.Zero, 0, out needed);
                IntPtr buffer = Marshal.AllocHGlobal((int)needed);
                try {
                    if (!GetTokenInformation(token, 25, buffer, needed, out needed)) return "not read (" + Marshal.GetLastWin32Error() + ")";
                    IntPtr sid = Marshal.ReadIntPtr(buffer);
                    int count = Marshal.ReadByte(GetSidSubAuthorityCount(sid));
                    uint rid = (uint)Marshal.ReadInt32(GetSidSubAuthority(sid, (uint)(count - 1)));
                    string level = rid >= 0x4000 ? "System" : rid >= 0x3000 ? "High" : rid >= 0x2000 ? "Medium" : rid >= 0x1000 ? "Low" : "Untrusted";
                    return level + " (0x" + rid.ToString("X4") + ")";
                } finally {
                    Marshal.FreeHGlobal(buffer);
                }
            } finally {
                if (token != IntPtr.Zero) CloseHandle(token);
                CloseHandle(process);
            }
        }

        // Test only: freezes every thread of the process, so its windows answer nothing, as a hung tray.
        public static int Suspend(int pid) {
            IntPtr process = OpenProcess(SuspendResume, false, pid);
            if (process == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
            try { return NtSuspendProcess(process); } finally { CloseHandle(process); }
        }

        public static uint Read(bool ac, Guid scheme, Guid sub, Guid setting) {
            uint value;
            uint rc = ac ? PowerReadACValueIndex(IntPtr.Zero, ref scheme, ref sub, ref setting, out value)
                         : PowerReadDCValueIndex(IntPtr.Zero, ref scheme, ref sub, ref setting, out value);
            if (rc != 0) throw new Win32Exception((int)rc);
            return value;
        }

        // ES_CONTINUOUS | ES_SYSTEM_REQUIRED on this thread while on; ES_CONTINUOUS alone ends it.
        public static uint KeepSystemOn(bool on) {
            return SetThreadExecutionState(on ? 0x80000001u : 0x80000000u);
        }

        public static int ShellPid() {
            int pid;
            GetWindowThreadProcessId(GetShellWindow(), out pid);
            return pid;
        }
    }

    // Opened at once, so the exit code and the exit time still read after the process ends.
    public sealed class Watch : IDisposable {
        readonly IntPtr process;
        public readonly int Pid;

        public Watch(int pid) {
            Pid = pid;
            process = Native.OpenProcess(Native.Synchronize | Native.QueryLimited, false, pid);
            if (process == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
        }

        public bool Ended { get { return Native.WaitForSingleObject(process, 0) == 0; } }

        public bool WaitEnd(int ms) { return Native.WaitForSingleObject(process, (uint)ms) == 0; }

        public uint ExitCode { get { uint code; Native.GetExitCodeProcess(process, out code); return code; } }

        public DateTime ExitUtc {
            get {
                long creation, exit, kernel, user;
                Native.GetProcessTimes(process, out creation, out exit, out kernel, out user);
                return exit == 0 ? DateTime.MinValue : DateTime.FromFileTimeUtc(exit);
            }
        }

        public void Dispose() { Native.CloseHandle(process); }
    }
}
'@
}

# ---- Report.

$script:Failed = 0
$script:Times = [ordered]@{}

function Say([string] $Text) { Write-Host $Text }
function Pass([string] $Check) { Say "PASS  $Check" }
function Fail([string] $Check, [string] $Why) {
    Say "FAIL  $Check`: $Why"
    $script:Failed++
}
function Test-Check([string] $Check, [bool] $Ok, [string] $Why) { if ($Ok) { Pass $Check } else { Fail $Check $Why } }
function Info([string] $Text) { Say "INFO  $Text" }
function Step([string] $Text) { Say "==== $((Get-Date).ToString('HH:mm:ss')) $Text" }
function Get-Hash([string] $Text) {
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($Text))).Substring(0, 16)
}
function Stamp([datetime] $Utc) { $Utc.ToLocalTime().ToString('HH:mm:ss.fff') }
function Seconds([datetime] $From, [datetime] $To) { [math]::Round(($To - $From).TotalSeconds, 2) }

# ---- Power plans (as e2e.ps1).

function Invoke-Powercfg([string[]] $Arguments) {
    $out = & powercfg @Arguments 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) { throw "powercfg $($Arguments -join ' ') exited with $LASTEXITCODE`: $($out.Trim())" }
    $out
}

function Get-ActivePlan {
    $out = Invoke-Powercfg @('/getactivescheme')
    if ($out -notmatch "GUID:\s*($GuidPattern)") { throw "powercfg /getactivescheme gave no plan: $out" }
    $Matches[1].ToLowerInvariant()
}

function Get-Plans {
    $out = Invoke-Powercfg @('/list')
    @(foreach ($line in $out -split "`r?`n") {
            if ($line -match "GUID:\s*($GuidPattern)\s+\((.*)\)") {
                [pscustomobject]@{ Id = $Matches[1].ToLowerInvariant(); Name = $Matches[2] }
            }
        })
}

# /qh, not /q: the test laptop hides the lid action from /q.
function Get-PlanValue([string] $Plan, [string] $Sub, [string] $Setting) {
    $out = Invoke-Powercfg @('/qh', $Plan, $Sub, $Setting)
    $ac = [regex]::Match($out, 'Current AC Power Setting Index:\s*0x([0-9a-fA-F]+)')
    $dc = [regex]::Match($out, 'Current DC Power Setting Index:\s*0x([0-9a-fA-F]+)')
    if (-not ($ac.Success -and $dc.Success)) { throw "powercfg /qh $Plan $Sub $Setting gave no values" }
    [pscustomobject]@{ Ac = [Convert]::ToUInt32($ac.Groups[1].Value, 16); Dc = [Convert]::ToUInt32($dc.Groups[1].Value, 16) }
}

function Get-PlanState([string] $Plan) {
    $lid = Get-PlanValue $Plan 'SUB_BUTTONS' 'LIDACTION'
    $sleep = Get-PlanValue $Plan 'SUB_SLEEP' 'STANDBYIDLE'
    $all = Invoke-Powercfg @('/qh', $Plan)
    [ordered]@{ LidAc = $lid.Ac; LidDc = $lid.Dc; SleepAc = $sleep.Ac; SleepDc = $sleep.Dc; All = $all; AllHash = Get-Hash $all }
}

function Format-PlanState($State) {
    "lid AC $($State.LidAc) DC $($State.LidDc), sleep AC $($State.SleepAc) DC $($State.SleepDc), all settings $($State.AllHash)"
}

function Compare-PlanState($Want, $Got) {
    $diff = @(foreach ($k in 'LidAc', 'LidDc', 'SleepAc', 'SleepDc') { if ($Want[$k] -ne $Got[$k]) { "$k $($Want[$k]) -> $($Got[$k])" } })
    if ($Want.AllHash -ne $Got.AllHash) {
        $lines = @(Compare-Object ($Want.All -split "`r?`n") ($Got.All -split "`r?`n") | Select-Object -First 10 |
                ForEach-Object { "$($_.SideIndicator) $($_.InputObject.Trim())" })
        $diff += "all settings $($Want.AllHash) -> $($Got.AllHash): $($lines -join ' | ')"
    }
    $diff
}

# The three values a hold writes (settings.rs, SettingKey::HOLD), read straight from the power API: fast enough to
# sample every 50 ms while a removal runs.
function Get-CopyValues {
    $plan = [guid]$script:Copy
    [pscustomobject]@{
        LidAc = [StoreE2e.Native]::Read($true, $plan, $SubButtons, $LidAction)
        LidDc = [StoreE2e.Native]::Read($false, $plan, $SubButtons, $LidAction)
        SleepDc = [StoreE2e.Native]::Read($false, $plan, $SubSleep, $StandbyIdle)
    }
}
function Format-Values($V) { "lid AC $($V.LidAc) DC $($V.LidDc), battery sleep $($V.SleepDc)" }
function Test-Held($V) { $V.LidAc -eq 0 -and $V.LidDc -eq 0 -and $V.SleepDc -eq 0 }
function Test-Start($V) {
    $V.LidAc -eq $script:CopyStart.LidAc -and $V.LidDc -eq $script:CopyStart.LidDc -and $V.SleepDc -eq $script:CopyStart.SleepDc
}

function Test-CopyBack([string] $Check) {
    $now = Get-PlanState $script:Copy
    $diff = @(Compare-PlanState $script:CopyStart $now)
    Test-Check "$Check`: the copy's values are back (all of powercfg /qh)" ($diff.Count -eq 0) ($diff -join '; ')
}

function Test-RealPlan([string] $Check) {
    $diff = @(Compare-PlanState $Before.Plan (Get-PlanState $Before.Active))
    Test-Check "$Check`: your own plan's values unchanged" ($diff.Count -eq 0) ($diff -join '; ')
}

# ---- Files, registry, processes.

function Wait-Until([double] $Seconds, [scriptblock] $Condition, [int] $EveryMs = 200) {
    $until = (Get-Date).AddSeconds($Seconds)
    while ($true) {
        if (& $Condition) { return $true }
        if ((Get-Date) -gt $until) { return $false }
        Start-Sleep -Milliseconds $EveryMs
    }
}

function Get-FileLength([string] $Path) {
    if (Test-Path -LiteralPath $Path -PathType Leaf) { (Get-Item -LiteralPath $Path).Length } else { 0 }
}

# Delete sharing, as every Wakeshot process opens the log.
function Read-Text([string] $Path, [long] $From = 0) {
    try {
        $stream = [IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite, Delete')
    } catch {
        return ''
    }
    try {
        if ($From -gt $stream.Length) { $From = 0 }
        $stream.Position = $From
        [IO.StreamReader]::new($stream).ReadToEnd()
    } finally {
        $stream.Dispose()
    }
}

function Show-Lines([string] $Title, [string] $Text) {
    $lines = @($Text -split "`r?`n" | Where-Object { $_ })
    Say "---- $Title ($($lines.Count) lines)"
    $lines | ForEach-Object { Say "  $_" }
}

function Get-RegValue([string] $Sub, [string] $ValueName) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($Sub)
    if ($null -eq $key) { return $null }
    try { $key.GetValue($ValueName, $null, 'DoNotExpandEnvironmentNames') } finally { $key.Dispose() }
}

function Get-KeyText([string] $Sub) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($Sub)
    if ($null -eq $key) { return 'no key' }
    try {
        (@($key.GetValueNames() | Sort-Object) | ForEach-Object { "$_=$($key.GetValue($_))" }) -join ', '
    } finally {
        $key.Dispose()
    }
}

function Get-StartupTask {
    $state = Get-RegValue $StartupSub 'State'
    if ($null -eq $state) { 'no key or no State value' } else { "State $state" }
}

function Get-Installed {
    @(Get-AppxPackage -Name $Name | ForEach-Object { [pscustomobject]@{ FullName = $_.PackageFullName; Version = "$($_.Version)"; Signature = "$($_.SignatureKind)" } })
}

function Get-JournalFile {
    if (-not (Test-Path -LiteralPath $Journal -PathType Leaf)) { return $null }
    Get-Content -LiteralPath $Journal -Raw | ConvertFrom-Json
}

# Every process of the package: by its path, or by its identity once removal has moved its exe.
function Get-StoreProcesses {
    @(Get-CimInstance Win32_Process -Filter "Name='wakeshot-tray.exe' or Name='wakeshot.exe'" | Where-Object {
            ($_.ExecutablePath -and $_.ExecutablePath -match '\\WindowsApps\\(Deleted\\)?Haik\.Wakeshot_') -or
            ([StoreE2e.Native]::PackageOf([int]$_.ProcessId) -like "$Name`_*")
        })
}
# A tray this run froze is left out: it is ended by Windows or by the end, never started anew.
function Get-StoreTrays {
    @(Get-StoreProcesses | Where-Object { $_.Name -eq 'wakeshot-tray.exe' -and $_.CommandLine -notmatch '--guard' -and $script:Frozen -notcontains [int]$_.ProcessId })
}
function Get-StoreGuards { @(Get-StoreProcesses | Where-Object { $_.CommandLine -match '--guard' }) }

function Format-Process($P) {
    $id = [int]$P.ProcessId
    "pid $id, parent $($P.ParentProcessId), $([StoreE2e.Native]::Integrity($id)), package $([StoreE2e.Native]::PackageOf($id)), command line: $($P.CommandLine)"
}

# The tray's command line with nothing after the exe: any argument makes it exit 2 (mode.rs).
function Test-NoArguments($P) { $P.CommandLine -match '^\s*("[^"]+"|\S+)\s*$' }

function Wait-Tray([double] $Seconds) {
    $script:found = @()
    $null = Wait-Until $Seconds { $script:found = @(Get-StoreTrays); $script:found.Count -gt 0 } 250
    if ($script:found -and $script:found.Count -gt 0) { $script:found[0] } else { $null }
}

function Start-Tray([string] $Check) {
    Start-Process -FilePath $Explorer -ArgumentList $AppsFolder
    $tray = Wait-Tray 30
    Test-Check "$Check`: a tray runs after the start from $AppsFolder" ($null -ne $tray) 'no tray within 30 s'
    if ($tray) {
        # After a removal or a reset Windows may have started the tray already, and then this start only found it.
        $by = if ($tray.CommandLine -match '\s--restarted\s*$') { 'started by Windows before this start' } else { 'started by this start' }
        Info "$Check`: tray $by`: $(Format-Process $tray)"
        # Its start header and first state file come within a second or two.
        $null = Wait-Until 10 { Test-Path -LiteralPath $StateFile }
    }
    $tray
}

function Stop-Tray([string] $Check, $Tray) {
    $watch = [StoreE2e.Watch]::new([int]$Tray.ProcessId)
    try {
        # Plain taskkill posts WM_CLOSE, which the tray takes as Quit (research.md, "Plain taskkill and the tray's
        # windows").
        $out = & taskkill.exe /PID $Tray.ProcessId 2>&1 | Out-String
        $ended = $watch.WaitEnd(20000)
        Test-Check "$Check`: the tray quits on a plain taskkill" $ended "still running 20 s later; taskkill said $($out.Trim())"
        if ($ended) { Info "$Check`: tray pid $($Tray.ProcessId) ended with code $($watch.ExitCode)" }
    } finally {
        $watch.Dispose()
    }
}

# ---- Medium jobs: Windows PowerShell 5.1 started at Medium through a shortcut that explorer.exe opens.

$MediumScript = @'
param([string] $JobPath)
$ErrorActionPreference = 'Stop'
function Now { [DateTime]::UtcNow.ToString('o') }
# Not $Job: PowerShell names ignore case, so $job would overwrite the path.
$job = Get-Content -LiteralPath $JobPath -Raw -Encoding UTF8 | ConvertFrom-Json
$resultPath = [IO.Path]::ChangeExtension($JobPath, '.result.json')
$pidPath = [IO.Path]::ChangeExtension($JobPath, '.pid')
$result = [ordered]@{
    Kind = $job.Kind; Level = 'unknown'; Ok = $false; Error = $null; HResult = $null; Started = $null; Ended = $null
    ExitCode = $null; Output = $null; Calls = @(); Screen = @(); ShowExit = $null; MarkerSeen = $false
    CtrlCSent = $false; CtrlCAt = $null; CtrlCEnded = $false; CtrlCExit = $null; CtrlCEndAt = $null; CtrlCPid = $null
}
$groups = (whoami /groups) -join "`n"
if ($groups -match 'Mandatory Label\\(\w+) Mandatory Level') { $result.Level = $Matches[1] }

function Run-Exe([string] $Exe, [string] $ArgLine, [int] $TimeoutMs, [bool] $Redirect) {
    $psi = New-Object Diagnostics.ProcessStartInfo $Exe
    $psi.Arguments = $ArgLine
    $psi.UseShellExecute = $false
    if ($Redirect) {
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        $psi.StandardOutputEncoding = [Text.Encoding]::UTF8
        $psi.StandardErrorEncoding = [Text.Encoding]::UTF8
    }
    $started = Now
    $p = [Diagnostics.Process]::Start($psi)
    $null = $p.Handle
    Set-Content -LiteralPath $pidPath -Value $p.Id
    if ($Redirect) {
        $out = $p.StandardOutput.ReadToEndAsync()
        $err = $p.StandardError.ReadToEndAsync()
    }
    if (-not $p.WaitForExit($TimeoutMs)) {
        $p.Kill()
        return [ordered]@{ ArgLine = $ArgLine; Started = $started; Ended = Now; ExitCode = $null; Output = "timed out after $TimeoutMs ms"; Pid = $p.Id }
    }
    $p.WaitForExit()
    $text = if ($Redirect) { $out.Result + $err.Result } else { '' }
    [ordered]@{ ArgLine = $ArgLine; Started = $started; Ended = Now; ExitCode = $p.ExitCode; Output = $text; Pid = $p.Id }
}

try {
    switch ($job.Kind) {
        'appx' {
            $result.Started = Now
            switch ($job.Command) {
                'Add' {
                    $p = @{ Path = $job.Target }
                    foreach ($flag in @($job.Flags)) { if ($flag) { $p[$flag] = $true } }
                    Add-AppxPackage @p
                }
                'Remove' { Remove-AppxPackage -Package $job.Target }
                'Reset' { Reset-AppxPackage -Package $job.Target }
            }
            $result.Ok = $true
        }
        'cli' {
            $result.Started = Now
            $result.Calls = @(foreach ($call in @($job.Calls)) { Run-Exe $job.Exe $call.ArgLine $call.TimeoutMs $true })
            $result.Ok = $true
        }
        'console' {
            Add-Type -Namespace StoreE2eRunner -Name Con -MemberDefinition @"
[DllImport("kernel32.dll")] public static extern bool SetConsoleCtrlHandler(IntPtr handler, bool add);
[DllImport("kernel32.dll")] public static extern bool GenerateConsoleCtrlEvent(uint ctrlEvent, uint group);
"@
            $result.Started = Now
            # Part 1: the command writes to this console, not to a pipe; the lines are read back from its buffer.
            Clear-Host
            $show = Run-Exe $job.Exe $job.ShowArgs 30000 $false
            $result.ShowExit = $show.ExitCode
            try {
                $raw = $Host.UI.RawUI
                $cursor = $raw.CursorPosition
                $width = $raw.BufferSize.Width
                $rect = New-Object Management.Automation.Host.Rectangle 0, 0, ($width - 1), $cursor.Y
                $cells = $raw.GetBufferContents($rect)
                $result.Screen = @(for ($y = 0; $y -le $cursor.Y; $y++) {
                        $line = New-Object Text.StringBuilder
                        # Two steps: Windows PowerShell 5.1 does not parse an index with a comma inside a method call.
                        for ($x = 0; $x -lt $width; $x++) { $cell = $cells[$y, $x]; [void]$line.Append($cell.Character) }
                        $line.ToString().TrimEnd()
                    })
            } catch {
                $result.Screen = @("buffer not read: $($_.Exception.Message)")
            }
            # Part 2: Ctrl+C to every process of this console while the command waits, as a key press sends it. This
            # process ignores it, set only after the start, since children inherit the setting.
            $psi = New-Object Diagnostics.ProcessStartInfo $job.Exe
            $psi.Arguments = $job.CtrlCArgs
            $psi.UseShellExecute = $false
            $p = [Diagnostics.Process]::Start($psi)
            $null = $p.Handle
            $result.CtrlCPid = $p.Id
            $until = (Get-Date).AddSeconds(20)
            while (-not (Test-Path -LiteralPath $job.Marker) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 100 }
            $result.MarkerSeen = [bool](Test-Path -LiteralPath $job.Marker)
            Start-Sleep -Milliseconds 1500
            [void][StoreE2eRunner.Con]::SetConsoleCtrlHandler([IntPtr]::Zero, $true)
            $result.CtrlCAt = Now
            $result.CtrlCSent = [StoreE2eRunner.Con]::GenerateConsoleCtrlEvent(0, 0)
            $result.CtrlCEnded = $p.WaitForExit(20000)
            $result.CtrlCEndAt = Now
            if ($result.CtrlCEnded) { $result.CtrlCExit = $p.ExitCode } else { $p.Kill() }
            Start-Sleep -Milliseconds 500
            [void][StoreE2eRunner.Con]::SetConsoleCtrlHandler([IntPtr]::Zero, $false)
            $result.Ok = $true
        }
        'lock' {
            $created = $false
            $mutex = New-Object Threading.Mutex($false, $job.MutexName, [ref]$created)
            try { $got = $mutex.WaitOne(30000) } catch [Threading.AbandonedMutexException] { $got = $true }
            if (-not $got) { throw 'the mutex was not free within 30 s' }
            $result.Started = Now
            Set-Content -LiteralPath $job.HeldFile -Value (Now)
            $until = (Get-Date).AddMinutes(20)
            while (-not (Test-Path -LiteralPath $job.StopFile) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
            $mutex.ReleaseMutex()
            $mutex.Dispose()
            $result.Ok = $true
        }
    }
} catch {
    $result.Error = $_.Exception.Message
    $result.HResult = '0x{0:X8}' -f $_.Exception.HResult
}
$result.Ended = Now
# Written whole and then moved, so the caller never reads half a file.
$result | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath "$resultPath.tmp" -Encoding UTF8
Move-Item -LiteralPath "$resultPath.tmp" -Destination $resultPath -Force
'@

$script:JobN = 0
function Start-Medium([hashtable] $Job) {
    $script:JobN++
    $base = Join-Path $script:JobDir ('{0:D2}-{1}' -f $script:JobN, $Job.Kind)
    $Job | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath "$base.json" -Encoding utf8NoBOM
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut("$base.lnk")
    $link.TargetPath = $WinPs
    $link.Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$($script:MediumPath)`" -JobPath `"$base.json`""
    # Minimized: a window still opens for each job.
    $link.WindowStyle = 7
    $link.Save()
    Start-Process -FilePath $Explorer -ArgumentList "`"$base.lnk`""
    [pscustomobject]@{ Base = $base; Result = "$base.result.json"; PidFile = "$base.pid" }
}

function Wait-Medium($Handle, [double] $Seconds, [scriptblock] $Tick) {
    $until = (Get-Date).AddSeconds($Seconds)
    while (-not (Test-Path -LiteralPath $Handle.Result)) {
        if ((Get-Date) -gt $until) { return $null }
        if ($Tick) { & $Tick } else { Start-Sleep -Milliseconds 100 }
    }
    Get-Content -LiteralPath $Handle.Result -Raw | ConvertFrom-Json
}

function Test-Medium([string] $Check, $Result) {
    if ($null -eq $Result) {
        Fail "$Check`: the Medium job wrote a result" 'none within the wait'
        return $false
    }
    Test-Check "$Check`: ran at Medium" ($Result.Level -eq 'Medium') "level $($Result.Level)"
    $true
}

function Invoke-Appx([string] $Check, [string] $Command, [string] $Target, [string[]] $Flags = @(), [scriptblock] $Tick, [double] $Seconds = 120) {
    $handle = Start-Medium @{ Kind = 'appx'; Command = $Command; Target = $Target; Flags = $Flags }
    $result = Wait-Medium $handle $Seconds $Tick
    if (Test-Medium $Check $result) {
        $from = ([datetime]$result.Started).ToUniversalTime()
        $to = ([datetime]$result.Ended).ToUniversalTime()
        $took = Seconds $from $to
        $how = if ($result.Ok) { 'OK' } else { "failed: $($result.HResult) $($result.Error)" }
        Info "$Check`: $Command-AppxPackage $(($Flags | ForEach-Object { "-$_" }) -join ' ') returned after $took s, $how"
    }
    $result
}

function Join-Args([string[]] $Items) {
    ($Items | ForEach-Object { if ($_ -match '[\s"]' -or $_ -eq '') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ } }) -join ' '
}

# One or more `wakeshot` calls through the alias, one after another in one Medium job.
function Invoke-Cli([string] $Check, [object[]] $Calls, [double] $Seconds = 60) {
    $list = @(foreach ($c in $Calls) { @{ ArgLine = (Join-Args $c); TimeoutMs = 30000 } })
    $result = Wait-Medium (Start-Medium @{ Kind = 'cli'; Exe = $Alias; Calls = $list }) $Seconds
    if (-not (Test-Medium $Check $result)) { return @() }
    if (-not $result.Ok) { Fail "$Check`: the Medium job ran" "$($result.HResult) $($result.Error)" }
    foreach ($call in @($result.Calls)) {
        Info "$Check`: wakeshot $($call.ArgLine) -> exit $($call.ExitCode): $(($call.Output -split "`r?`n" | Where-Object { $_ }) -join ' / ')"
    }
    @($result.Calls)
}

function Invoke-OneCli([string] $Check, [string[]] $Arguments, [string] $Want) {
    $call = @(Invoke-Cli $Check @(, $Arguments))
    $ok = $call.Count -eq 1 -and $call[0].ExitCode -eq 0 -and (-not $Want -or $call[0].Output -match [regex]::Escape($Want))
    $got = if ($call.Count -eq 1) { "exit $($call[0].ExitCode), '$($call[0].Output.Trim())'" } else { 'no result' }
    Test-Check "$Check`: wakeshot $($Arguments -join ' ') exits 0$(if ($Want) { " and says '$Want'" })" $ok $got
}

# Keep awake through the alias, then the hold on the copy, the journal and a guard.
function Start-Hold([string] $Check) {
    Invoke-OneCli $Check @('keep-awake', '30m')
    $held = Wait-Until 20 { (Test-Held (Get-CopyValues)) -and (Test-Path -LiteralPath $Journal) -and @(Get-StoreGuards).Count -gt 0 } 250
    $v = Get-CopyValues
    Test-Check "$Check`: the copy is held (lid action Do nothing, battery sleep Never), the journal and a guard are there" $held "$(Format-Values $v); journal $(Test-Path -LiteralPath $Journal); guards $(@(Get-StoreGuards).Count)"
    $guard = @(Get-StoreGuards) | Select-Object -First 1
    if ($guard) { Info "$Check`: guard $(Format-Process $guard)" }
    $guard
}

function Stop-Hold([string] $Check) {
    Invoke-OneCli $Check @('keep-awake', 'off')
    $back = Wait-Until 20 { (Test-Start (Get-CopyValues)) -and -not (Test-Path -LiteralPath $JournalDir) -and @(Get-StoreGuards).Count -eq 0 } 250
    Test-Check "$Check`: values back, journal folder and guard gone" $back "$(Format-Values (Get-CopyValues)); journal folder $(Test-Path -LiteralPath $JournalDir); guards $(@(Get-StoreGuards).Count)"
}

function Install-Old([string] $Check) {
    $r = Invoke-Appx $Check 'Add' $script:PackagePath
    Test-Check "$Check`: install of $OldVersion" ($null -ne $r -and $r.Ok) "$(if ($r) { "$($r.HResult) $($r.Error)" })"
    $installed = @(Get-Installed)
    Test-Check "$Check`: $Name $OldVersion is installed" ($installed.Count -eq 1 -and $installed[0].Version -eq $OldVersion) "$($installed | ForEach-Object FullName)"
    Invoke-OneCli $Check @('automatic', 'off') 'Automatic is off.'
}

function Save-Log([string] $File, [string] $Text) {
    Set-Content -LiteralPath (Join-Path $script:LogDir $File) -Value $Text -Encoding utf8NoBOM
}

function Freeze([string] $Check, $Tray) {
    $status = [StoreE2e.Native]::Suspend([int]$Tray.ProcessId)
    $script:Frozen.Add([int]$Tray.ProcessId)
    Test-Check "$Check`: tray pid $($Tray.ProcessId) frozen (NtSuspendProcess)" ($status -eq 0) ('status 0x{0:X8}' -f $status)
}

function Start-Lock([string] $Check) {
    $held = Join-Path $script:JobDir "lock-held-$($script:JobN + 1).txt"
    $stop = Join-Path $script:JobDir "lock-stop-$($script:JobN + 1).txt"
    $handle = Start-Medium @{ Kind = 'lock'; MutexName = 'Local\Wakeshot.Journal'; HeldFile = $held; StopFile = $stop }
    $ok = Wait-Until 40 { Test-Path -LiteralPath $held } 200
    Test-Check "$Check`: a Medium helper holds Local\Wakeshot.Journal" $ok 'not held within 40 s'
    $script:Locks.Add($stop)
    [pscustomobject]@{ Handle = $handle; Stop = $stop }
}

function Stop-Lock([string] $Check, $Lock) {
    Set-Content -LiteralPath $Lock.Stop -Value 'stop'
    $r = Wait-Medium $Lock.Handle 20
    Test-Check "$Check`: the helper let Local\Wakeshot.Journal go" ($null -ne $r -and $r.Ok) "$(if ($r) { $r.Error } else { 'no result' })"
    (Get-Date).ToUniversalTime()
}

# Packaged processes left after a step: none is expected; any is ended by its pid (every one is this run's).
function Test-NoStoreProcess([string] $Check) {
    $left = @(Get-StoreProcesses)
    foreach ($p in $left) {
        Info "$Check`: ending pid $($p.ProcessId): $($p.CommandLine)"
        Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
    }
    Test-Check "$Check`: no process of the package left" ($left.Count -eq 0) "found and ended $(($left | ForEach-Object { "pid $($_.ProcessId)" }) -join ', ')"
}

function Watch-NoTray([string] $Check, [double] $Seconds) {
    $seen = @()
    $null = Wait-Until $Seconds {
        $script:seenTrays = @(Get-StoreTrays)
        $script:seenTrays.Count -gt 0
    } 1000
    $seen = @($script:seenTrays)
    Test-Check "$Check`: no tray started within $Seconds s" ($seen.Count -eq 0) "$(($seen | ForEach-Object { Format-Process $_ }) -join '; ')"
}

# Every start of wakeshot-tray.exe, also one that ends at once, which a poll of the process list can miss.
function Start-TrayTrace([string] $Id) {
    $null = Register-CimIndicationEvent -Query "SELECT * FROM Win32_ProcessStartTrace WHERE ProcessName='wakeshot-tray.exe'" -SourceIdentifier $Id
}

function Stop-TrayTrace([string] $Id) {
    $events = @(Get-Event -SourceIdentifier $Id -ErrorAction SilentlyContinue)
    Unregister-Event -SourceIdentifier $Id -ErrorAction SilentlyContinue
    $starts = @(foreach ($e in $events) {
            $new = $e.SourceEventArgs.NewEvent
            $parent = Get-Process -Id ([int]$new.ParentProcessID) -ErrorAction SilentlyContinue
            "pid $($new.ProcessID) at $(Stamp $e.TimeGenerated.ToUniversalTime()), parent $($new.ParentProcessID) $(if ($parent) { $parent.ProcessName } else { '(gone)' })"
        })
    $events | Remove-Event -ErrorAction SilentlyContinue
    $starts
}

# Every start of explorer.exe with its command line, which the process start trace does not carry. Polled by WMI each
# 0.1 s, so one that ends sooner is missed; the guard's log line is the proof, this is a second sight of it.
function Start-ExplorerWatch([string] $Id) {
    $null = Register-CimIndicationEvent -Query "SELECT * FROM __InstanceCreationEvent WITHIN 0.1 WHERE TargetInstance ISA 'Win32_Process' AND TargetInstance.Name='explorer.exe'" -SourceIdentifier $Id
}

function Stop-ExplorerWatch([string] $Id) {
    $events = @(Get-Event -SourceIdentifier $Id -ErrorAction SilentlyContinue)
    Unregister-Event -SourceIdentifier $Id -ErrorAction SilentlyContinue
    $starts = @(foreach ($e in $events) {
            $new = $e.SourceEventArgs.NewEvent.TargetInstance
            "pid $($new.ProcessId) at $(Stamp $new.CreationDate.ToUniversalTime()), parent $($new.ParentProcessId), command line: $($new.CommandLine)"
        })
    $events | Remove-Event -ErrorAction SilentlyContinue
    $starts
}

# The time at the start of the one log line that matches, or $null.
function Get-LineTime([string] $Text, [string] $Pattern) {
    $line = @($Text -split "`r?`n" | Where-Object { $_ -match $Pattern })
    if ($line.Count -ne 1 -or $line[0] -notmatch '^(\S+)\s') { return $null }
    [datetimeoffset]::Parse($Matches[1], [Globalization.CultureInfo]::InvariantCulture).UtcDateTime
}

# A locked screen holds the notices back, so the two are shown together.
function Show-Notices([string] $Check, [string] $Text) {
    $shown = @([regex]::Matches($Text, 'notice shown: (\w+)') | ForEach-Object { $_.Groups[1].Value })
    Info "$Check`: screen locked now (LogonUI runs) $([bool](Get-Process -Name LogonUI -ErrorAction SilentlyContinue)); notices shown: $(if ($shown) { $shown -join ', ' } else { 'none' })"
}

# Steps 9b and 9c: a reset with a frozen tray and the journal lock held. Windows starts the tray again after the reset;
# -EndRestarted ends that tray, so only the guard's own ask to Explorer can bring the app. Gives back the tray that runs
# in the end.
function Invoke-ResetGiveUp([string] $Check, $Tray, [string] $Target, [switch] $EndRestarted) {
    $guard = Start-Hold $Check
    if (-not $guard) { throw "no guard, so $Check cannot go on" }
    $trayWatch = [StoreE2e.Watch]::new([int]$Tray.ProcessId)
    $guardWatch = [StoreE2e.Watch]::new([int]$guard.ProcessId)
    $lock = Start-Lock $Check
    Freeze $Check $Tray
    # Every tray that comes, once each: Windows' restart after the reset, the guard's start, a start that hands over.
    $script:traysSeen = [ordered]@{}
    $record = {
        foreach ($t in @(Get-StoreTrays)) {
            # A string key: an int on an ordered dictionary is a position, not a key.
            if (-not $script:traysSeen.Contains("$($t.ProcessId)")) {
                $script:traysSeen["$($t.ProcessId)"] = "seen $(Stamp (Get-Date).ToUniversalTime()): $(Format-Process $t)"
            }
        }
    }
    $githubFrom = Get-FileLength $GithubLog
    $trace = "trace-$($Check -replace '\W')"
    Start-TrayTrace $trace
    Start-ExplorerWatch "$trace-explorer"
    $r = Invoke-Appx $Check 'Reset' $Target
    Test-Check "$Check`: reset" ($null -ne $r -and $r.Ok) "$(if ($r) { "$($r.HResult) $($r.Error)" })"
    # The reset emptied LocalState, so a tray started now would copy Automatic from the GitHub build and hold for the
    # agents that run this test.
    Invoke-OneCli $Check @('automatic', 'off') 'Automatic is off.'
    $restarted = Wait-Tray 30
    Test-Check "$Check`: Windows started the tray again after the reset" ($restarted -and $restarted.CommandLine -match '\s--restarted\s*$') "$(if ($restarted) { Format-Process $restarted } else { 'no tray within 30 s' })"
    & $record
    $early = ''
    if ($EndRestarted -and $restarted) {
        # Its startup restore has met the held lock by now.
        Start-Sleep -Seconds 5
        $early = Read-Text $StoreLog
        Info "$Check`: guards before the restarted tray is ended: $((@(Get-StoreGuards) | ForEach-Object { "pid $($_.ProcessId) $($_.CommandLine)" }) -join '; ')"
        Stop-Process -Id ([int]$restarted.ProcessId) -Force
        $null = Wait-Until 10 { -not (Get-Process -Id ([int]$restarted.ProcessId) -ErrorAction SilentlyContinue) } 100
        Info "$Check`: ended the restarted tray pid $($restarted.ProcessId) by $(Stamp (Get-Date).ToUniversalTime()); trays left: $(@(Get-StoreTrays).Count)"
    }
    $null = Wait-Until 220 { & $record; $guardWatch.Ended } 1000
    Info "$Check`: tray ended $(Stamp $trayWatch.ExitUtc) code $($trayWatch.ExitCode), guard ended $(Stamp $guardWatch.ExitUtc) code $($guardWatch.ExitCode)"
    $script:Times["give-up after reset ($Check): guard end after the tray end (s)"] = Seconds $trayWatch.ExitUtc $guardWatch.ExitUtc
    Test-Check "$Check`: the guard gave up and ended with code 1" ($guardWatch.Ended -and $guardWatch.ExitCode -eq 1) "ended $($guardWatch.Ended), code $($guardWatch.ExitCode)"
    $null = Wait-Until 40 { & $record; $false } 1000
    foreach ($k in $script:traysSeen.Keys) { Info "$Check`: tray $($script:traysSeen[$k])" }
    $starts = @(Stop-TrayTrace $trace)
    Info "$Check`: wakeshot-tray.exe starts seen from the reset on: $(if ($starts) { $starts -join '; ' } else { 'none' })"
    $explorers = @(Stop-ExplorerWatch "$trace-explorer")
    Info "$Check`: explorer.exe starts seen from the reset on: $(if ($explorers) { $explorers -join '; ' } else { 'none' })"
    $text = Read-Text $StoreLog
    Show-Lines "$Check`: the guard's last lines" ($text -split "`r?`n" | Where-Object { $_ -match '\sguard\s.*(failed, the last|still fails|gave up)' } | Out-String)
    $asked = 'restore still fails after \d+ s: asked Explorer to open Wakeshot''s package to keep trying and warn'
    Test-Check "$Check`: the guard asked Explorer to open the package's app" ($text -match $asked -and $text -match 'gave up after \d+ s and asked Explorer to open Wakeshot''s package') 'no such lines'
    Test-Check "$Check`: the guard started no exe by its path" ($text -notmatch 'started the tray \(pid') 'such a line is there'
    Test-Check "$Check`: two tray starts in all: Windows' restart and the guard's ask" ($starts.Count -eq 2) ($starts -join '; ')
    $askedAt = Get-LineTime $text $asked
    Info "$Check`: the guard asked Explorer at $(if ($askedAt) { Stamp $askedAt } else { 'no line' })"
    # Windows starts the tray again after a reset that closed it (RegisterApplicationRestart), so --restarted is a right
    # start here too; it is the one argument the tray takes alone (mode.rs).
    $withId = @(Get-StoreTrays | Where-Object { [StoreE2e.Native]::PackageOf([int]$_.ProcessId) -eq $Target })
    $new = if ($withId.Count -eq 1) { $withId[0] } else { $null }
    $seenNow = "$((@(Get-StoreTrays) | ForEach-Object { Format-Process $_ }) -join '; ')"
    if ($EndRestarted) {
        $fresh = $new -and $restarted -and [int]$new.ProcessId -ne [int]$restarted.ProcessId -and (Test-NoArguments $new)
        Test-Check "$Check`: the ask brought one tray, with the package identity and no arguments" $fresh $seenNow
        if ($new) {
            $bornAt = $new.CreationDate.ToUniversalTime()
            Info "$Check`: the tray the ask brought: $(Format-Process $new), started $(Stamp $bornAt), Explorer is pid $([StoreE2e.Native]::ShellPid())"
            Test-Check "$Check`: it runs at Medium" ([StoreE2e.Native]::Integrity([int]$new.ProcessId) -like 'Medium*') ([StoreE2e.Native]::Integrity([int]$new.ProcessId))
            Test-Check "$Check`: it started within 10 s of the ask" ($askedAt -and [math]::Abs(($bornAt - $askedAt).TotalSeconds) -le 10) "started $(Stamp $bornAt)"
            $from = $text.IndexOf("starts: tray, pid $($new.ProcessId)")
            Test-Check "$Check`: its start header names the package and the Store build" ($from -ge 0 -and $text.Substring($from) -match "start: Package: $([regex]::Escape($Target)) \(Store build\)") 'no such line'
        }
    } else {
        $rightLine = $new -and ((Test-NoArguments $new) -or $new.CommandLine -match '^\s*"[^"]+"\s+--restarted\s*$')
        Test-Check "$Check`: one tray with the package identity runs after the give-up" $rightLine $seenNow
        # Only a tray that counts itself as the Store build looks for another tray's package and logs this.
        $exits = $restarted -and $text -match "another Store tray runs \(pid $($restarted.ProcessId), package $([regex]::Escape($Family))\); this one exits"
        Test-Check "$Check`: the tray the ask brought counts as the Store build, saw the running one and exited" $exits 'no such line'
    }
    Show-Lines "$Check`: lines added to the GitHub build's log" (Read-Text $GithubLog $githubFrom)
    Test-Check "$Check`: the copy is still held while the lock is held" (Test-Held (Get-CopyValues)) (Format-Values (Get-CopyValues))
    $freed = Stop-Lock $Check $lock
    $back = Wait-Until 120 { (Test-Start (Get-CopyValues)) -and -not (Test-Path -LiteralPath $JournalDir) } 500
    $backSeen = (Get-Date).ToUniversalTime()
    Info "$Check`: values back by $(Seconds $freed $backSeen) s after the lock was free: $back"
    Test-Check "$Check`: the running tray restores once the lock is free" $back "$(Format-Values (Get-CopyValues)); journal folder $(Test-Path -LiteralPath $JournalDir)"
    Test-CopyBack $Check
    $text = Read-Text $StoreLog
    Show-Notices $Check $text
    Save-Log "$($Check -replace '\W')-tray.log" $text
    if ($early) { Save-Log "$($Check -replace '\W')-tray-early.log" $early }
    $trayWatch.Dispose()
    $guardWatch.Dispose()
    if ($new) { $new } else { $Tray }
}

# ---- Refusals: nothing has changed yet.

$principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
$elevated = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
Say "store-e2e: user $env:USERNAME, elevated $elevated, pid $PID, Windows $([Environment]::OSVersion.Version), $((Get-Date).ToString('yyyy-MM-dd HH:mm:ss'))"
if (-not $elevated) {
    Say 'store-e2e: refused: run it elevated; it runs every install, removal and wakeshot call at Medium itself.'
    exit 2
}
$trays = @(Get-CimInstance Win32_Process -Filter "Name='wakeshot-tray.exe'")
if ($trays) {
    Say "store-e2e: refused: a Wakeshot tray runs (pid $(($trays | ForEach-Object ProcessId) -join ', ')). Quit it first."
    exit 2
}
$others = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $KeepAwakeApps -contains $_.ProcessName })
if ($others) {
    Say "store-e2e: refused: another keep-awake app runs ($(($others | ForEach-Object { "$($_.ProcessName) pid $($_.Id)" }) -join ', ')). Quit it first."
    exit 2
}
if (@(Get-AppxPackage -AllUsers -Name $Name)) {
    Say "store-e2e: refused: a $Name package is installed. Remove it first."
    exit 2
}
if (Test-Path -LiteralPath $GithubJournal) {
    Say "store-e2e: refused: $GithubJournal exists, so the GitHub build may own power settings now."
    exit 2
}
if ((Test-Path -LiteralPath $JournalDir) -and @(Get-ChildItem -LiteralPath $JournalDir -Force)) {
    Say "store-e2e: refused: $JournalDir holds files, so a Store build may own power settings now."
    exit 2
}
if ($null -ne [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($ProbeSub)) {
    Say "store-e2e: refused: HKCU\$ProbeSub exists, from a cut run. Delete it first."
    exit 2
}
$active = Get-ActivePlan
$leftovers = @(Get-Plans | Where-Object Name -ceq $CopyName)
if ($leftovers | Where-Object Id -eq $active) {
    Say "store-e2e: refused: the active plan is a '$CopyName' copy from a cut run. Switch to your own plan first."
    exit 2
}
if (-not (Test-Path -LiteralPath $Package -PathType Leaf)) {
    Say "store-e2e: refused: $Package not found"
    exit 2
}
$cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$Thumbprint" -ErrorAction SilentlyContinue
if (-not $cert -or $cert.Subject -cne $Subject -or -not $cert.HasPrivateKey) {
    Say "store-e2e: refused: Cert:\CurrentUser\My\$Thumbprint is not there, has no private key, or its subject is not $Subject"
    exit 2
}
if ((Test-Path -LiteralPath $WorkDir) -and (Get-ChildItem -LiteralPath $WorkDir -Force | Select-Object -First 1)) {
    Say "store-e2e: refused: $WorkDir is not empty; give a new or empty folder"
    exit 2
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::OpenRead((Resolve-Path -LiteralPath $Package).Path)
try {
    $entry = $zip.Entries | Where-Object { $_.FullName -eq 'AppxMetadata/AppxBundleManifest.xml' -or $_.FullName -eq 'AppxManifest.xml' } | Select-Object -First 1
    $manifest = if ($entry) { [IO.StreamReader]::new($entry.Open()).ReadToEnd() } else { '' }
} finally {
    $zip.Dispose()
}
if ($manifest -notmatch "<Identity[^>]*Name=`"$([regex]::Escape($Name))`"[^>]*Version=`"$([regex]::Escape($OldVersion))`"" -and
    $manifest -notmatch "<Identity[^>]*Version=`"$([regex]::Escape($OldVersion))`"[^>]*Name=`"$([regex]::Escape($Name))`"") {
    Say "store-e2e: refused: $Package is not $Name $OldVersion"
    exit 2
}
$requests = Invoke-Powercfg @('/requests')
Info "powercfg /requests: $(($requests -split "`r?`n" | Where-Object { $_ -match '^\[|^[A-Z]+:$' }) -join ' ')"

New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
$WorkDir = (Resolve-Path -LiteralPath $WorkDir).Path
$script:PackagePath = (Resolve-Path -LiteralPath $Package).Path
$script:JobDir = Join-Path $WorkDir 'jobs'
$script:LogDir = Join-Path $WorkDir 'logs'
New-Item -ItemType Directory -Force -Path $script:JobDir, $script:LogDir | Out-Null
$script:MediumPath = Join-Path $WorkDir 'medium.ps1'
# Windows PowerShell 5.1 reads a BOM-less file as ANSI; the runner is ASCII, so either way it reads the same.
Set-Content -LiteralPath $script:MediumPath -Value $MediumScript -Encoding utf8BOM

# ---- BEFORE.

Step 'BEFORE'
$Before = [ordered]@{
    Active = $active
    Plans = @(Get-Plans | Where-Object Name -cne $CopyName | ForEach-Object { "$($_.Id) $($_.Name)" })
    Plan = Get-PlanState $active
    RunOnce = Get-KeyText $RunOnceSub
    GithubLog = Get-FileLength $GithubLog
    Startup = Get-StartupTask
}
Info "plans: $($Before.Plans -join '; '); active $active"
Info "active plan: $(Format-PlanState $Before.Plan)"
Info "RunOnce key: $(Get-Hash $Before.RunOnce); GitHub log $($Before.GithubLog) bytes; startup task: $($Before.Startup)"
# Kept in the work folder: the values themselves, for a restore by hand if this script is killed.
$Before | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $WorkDir 'before.json') -Encoding utf8NoBOM
Info "BEFORE saved to $(Join-Path $WorkDir 'before.json')"
Info "wakeshot.exe on this shell's PATH, in order: $((@(Get-Command wakeshot.exe -All -ErrorAction SilentlyContinue) | ForEach-Object Source) -join '; ')"

$script:Copy = $null
$script:CopyStart = $null
$script:Frozen = [Collections.Generic.List[int]]::new()
$script:Locks = [Collections.Generic.List[string]]::new()
$script:CertAdded = $false
$script:MadeData = $false
$null = [StoreE2e.Native]::KeepSystemOn($true)

try {
    # ---- Setup: the active plan copy, the certificate, the 1.0.1.0 package, the probe.

    Step "setup: plan copy '$CopyName', made active"
    foreach ($old in $leftovers) {
        $null = Invoke-Powercfg @('/delete', $old.Id)
        Info "deleted a leftover '$CopyName' copy $($old.Id) from a cut run"
    }
    $out = Invoke-Powercfg @('/duplicatescheme', $active)
    if ($out -notmatch "GUID:\s*($GuidPattern)") { throw "powercfg /duplicatescheme gave no plan: $out" }
    $script:Copy = $Matches[1].ToLowerInvariant()
    $null = Invoke-Powercfg @('/changename', $script:Copy, $CopyName)
    $null = Invoke-Powercfg @('/setactive', $script:Copy)
    $script:CopyStart = Get-PlanState $script:Copy
    Info "copy $($script:Copy): $(Format-PlanState $script:CopyStart)"
    Test-Check 'setup: the copy is the active plan' ((Get-ActivePlan) -eq $script:Copy) "active is $(Get-ActivePlan)"
    Test-Check 'setup: the copy is not held already' (-not (Test-Held (Get-CopyValues))) 'its lid action and battery sleep are 0, so a restore could not be told apart'
    Test-Check 'setup: the copy reads the same through the power API' (Test-Start (Get-CopyValues)) (Format-Values (Get-CopyValues))

    Step 'setup: certificate, 1.0.1.0 package, probe'
    $machine = [Security.Cryptography.X509Certificates.X509Store]::new('TrustedPeople', 'LocalMachine')
    $machine.Open('ReadWrite')
    try {
        if (-not ($machine.Certificates | Where-Object Thumbprint -eq $Thumbprint)) {
            $machine.Add([Security.Cryptography.X509Certificates.X509Certificate2]::new($cert.RawData))
            Info "certificate $Thumbprint added to Cert:\LocalMachine\TrustedPeople"
        }
        $script:CertAdded = $true
    } finally {
        $machine.Close()
    }
    $sdk = Get-ChildItem -Directory "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*" | Sort-Object { [version]$_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName 'x64' } | Where-Object { Test-Path -LiteralPath (Join-Path $_ 'makeappx.exe') } | Select-Object -First 1
    if (-not $sdk) { throw 'no Windows SDK with makeappx.exe' }
    $makeappx = Join-Path $sdk 'makeappx.exe'
    # The update has the shape of the install: Windows refused a plain .msix over a package installed from a bundle
    # (0x80073CF3, "Failure in the Resolved state handler", seen in a run of this script on 2026-11-27).
    $pack = Join-Path $PSScriptRoot 'msix\pack-msix.ps1'
    $packages = @{ x64 = $script:PackagePath }
    $isBundle = $script:PackagePath -like '*.msixbundle'
    if ($isBundle) {
        $unbundled = Join-Path $WorkDir 'unbundled'
        $null = & $makeappx unbundle /p $script:PackagePath /d $unbundled /o 2>&1
        if ($LASTEXITCODE -ne 0) { throw "makeappx unbundle exited with $LASTEXITCODE" }
        foreach ($cpu in 'x64', 'arm64') {
            $packages[$cpu] = (Get-ChildItem -LiteralPath $unbundled -Filter "*_$cpu.msix" | Select-Object -First 1).FullName
        }
    }
    $packText = ''
    $newPackages = @()
    foreach ($cpu in @($packages.Keys | Sort-Object -Descending)) {
        $unpacked = Join-Path $WorkDir "unpacked-$cpu"
        $null = & $makeappx unpack /p $packages[$cpu] /d $unpacked /o 2>&1
        if ($LASTEXITCODE -ne 0) { throw "makeappx unpack of $($packages[$cpu]) exited with $LASTEXITCODE" }
        $packArgs = @{ Version = '1.0.1'; Cpu = $cpu; ExeDir = $unpacked; OutDir = (Join-Path $WorkDir "package-1.0.1-$cpu") }
        if (-not $isBundle) { $packArgs.Sign = $Thumbprint }
        $packText += & $pack @packArgs *>&1 | Out-String
        $newPackages += Join-Path $packArgs.OutDir "Wakeshot_$($NewVersion)_$cpu.msix"
    }
    if ($isBundle) {
        $bundleDir = Join-Path $WorkDir 'package-1.0.1-bundle'
        $packText += & $pack -Version 1.0.1 -Bundle $newPackages -OutDir $bundleDir -Sign $Thumbprint *>&1 | Out-String
        $script:NewPackage = Join-Path $bundleDir "Wakeshot_$($NewVersion)_x64_arm64.msixbundle"
    } else {
        $script:NewPackage = $newPackages[0]
    }
    Save-Log 'pack-1.0.1.log' $packText
    if (-not (Test-Path -LiteralPath $script:NewPackage)) { throw "pack-msix.ps1 made no $script:NewPackage (logs\pack-1.0.1.log)" }
    Info "1.0.1.0 package: $script:NewPackage, the exes of $($script:PackagePath)"

    $probeDir = Join-Path $WorkDir 'probe'
    New-Item -ItemType Directory -Force -Path $probeDir | Out-Null
    Set-Content -LiteralPath (Join-Path $probeDir 'probe.cs') -Encoding utf8NoBOM -Value @'
using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using Microsoft.Win32;

// probe.exe <tag> <seconds> <exit code>: an HKCU value and a new folder under %LOCALAPPDATA%, both named by the tag,
// one line out, a wait, then the exit code. A packaged process would write both into its package's private copies.
static class Probe {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    static extern int GetCurrentPackageFullName(ref uint length, StringBuilder name);

    static int Main(string[] args) {
        string tag = args[0];
        int seconds = int.Parse(args[1]);
        int code = int.Parse(args[2]);
        uint length = 0;
        int rc = GetCurrentPackageFullName(ref length, null);
        string package = rc == 15700 ? "none" : "error " + rc;
        if (rc == 122) {
            StringBuilder name = new StringBuilder((int)length);
            rc = GetCurrentPackageFullName(ref length, name);
            package = rc == 0 ? name.ToString() : "error " + rc;
        }
        string line = "probe " + tag + ": pid " + Process.GetCurrentProcess().Id + ", package " + package;
        using (RegistryKey key = Registry.CurrentUser.CreateSubKey(@"Software\WakeshotStoreE2e")) {
            key.SetValue(tag, line);
        }
        string folder = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "WakeshotStoreE2e-" + tag);
        Directory.CreateDirectory(folder);
        File.WriteAllText(Path.Combine(folder, "probe.txt"), line);
        Console.WriteLine(line);
        Console.Out.Flush();
        Thread.Sleep(seconds * 1000);
        return code;
    }
}
'@
    $csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    $script:Probe = Join-Path $probeDir 'probe.exe'
    $cscText = & $csc /nologo /target:exe "/out:$script:Probe" (Join-Path $probeDir 'probe.cs') 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) { throw "csc exited with $LASTEXITCODE`: $cscText" }
    $script:Ps1 = Join-Path $probeDir 'x.ps1'
    Set-Content -LiteralPath $script:Ps1 -Value 'exit 0'
    $script:ProbeTags = [Collections.Generic.List[string]]::new()

    # ---- Step 1 and step 10.

    Step "step 1: install $OldVersion at Medium, start from Start"
    $r = Invoke-Appx 'step 1' 'Add' $script:PackagePath
    Test-Check 'step 1: install' ($null -ne $r -and $r.Ok) "$(if ($r) { "$($r.HResult) $($r.Error)" })"
    $installed = @(Get-Installed)
    Test-Check "step 1: $Name $OldVersion installed" ($installed.Count -eq 1 -and $installed[0].Version -eq $OldVersion) "$($installed | ForEach-Object FullName)"
    $script:OldFull = if ($installed) { $installed[0].FullName } else { "$($Name)_$($OldVersion)_x64__ys8fx5e73rvh0" }
    Info "step 1: installed $(($installed | ForEach-Object { "$($_.FullName), signature $($_.Signature)" }) -join '; ')"
    $startup = @{ Installed = Get-StartupTask }
    Invoke-OneCli 'step 1' @('automatic', 'off') 'Automatic is off.'
    $startup.AfterCli = Get-StartupTask
    $config = if (Test-Path -LiteralPath (Join-Path $LocalState 'config.json')) { Get-Content -LiteralPath (Join-Path $LocalState 'config.json') -Raw } else { 'missing' }
    Test-Check 'step 1: the alias wrote config.json in LocalState' ($config -match '"automatic":false') $config

    $locked = [bool](Get-Process -Name LogonUI -ErrorAction SilentlyContinue)
    $captures = @()
    $logFrom = Get-FileLength $StoreLog
    Start-Process -FilePath $Explorer -ArgumentList $AppsFolder
    $launched = (Get-Date).ToUniversalTime()
    if ($locked) {
        Info 'step 11: the screen is locked (LogonUI runs), so no capture of a notice'
    } else {
        # Step 11: the corner where notices show, a few times while the first notices come.
        Add-Type -AssemblyName System.Drawing
        $null = [StoreE2e.Native]::SetProcessDPIAware()
        $w = [StoreE2e.Native]::GetSystemMetrics(0)
        $h = [StoreE2e.Native]::GetSystemMetrics(1)
        $cw = [math]::Min(1000, $w)
        $ch = [math]::Min(800, $h)
        foreach ($at in 2, 4, 6, 9) {
            $wait = $at - ((Get-Date).ToUniversalTime() - $launched).TotalSeconds
            if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]($wait * 1000)) }
            $bitmap = [Drawing.Bitmap]::new($cw, $ch)
            $g = [Drawing.Graphics]::FromImage($bitmap)
            try {
                $g.CopyFromScreen($w - $cw, $h - $ch, 0, 0, $bitmap.Size)
                $file = Join-Path $script:LogDir "notice-$at-s.png"
                $bitmap.Save($file, [Drawing.Imaging.ImageFormat]::Png)
                $captures += $file
            } finally {
                $g.Dispose()
                $bitmap.Dispose()
            }
        }
        Info "step 11: captures of the primary screen's bottom right ($cw x $ch of $w x $h px): $($captures -join ', ')"
    }
    $tray = Wait-Tray 30
    Test-Check "step 1: the tray starts from $AppsFolder" ($null -ne $tray) 'no tray within 30 s'
    if (-not $tray) { throw 'no tray, so the steps cannot go on' }
    $null = Wait-Until 10 { Test-Path -LiteralPath $StateFile }
    Start-Sleep -Seconds 2
    Info "step 1: tray $(Format-Process $tray)"
    $id = [int]$tray.ProcessId
    Test-Check 'step 1: the tray runs with the package identity' ([StoreE2e.Native]::PackageOf($id) -eq $script:OldFull) ([StoreE2e.Native]::PackageOf($id))
    Test-Check 'step 1: the tray runs at Medium' ([StoreE2e.Native]::Integrity($id) -like 'Medium*') ([StoreE2e.Native]::Integrity($id))
    Test-Check 'step 1: the tray has no arguments' (Test-NoArguments $tray) $tray.CommandLine
    Test-Check 'step 1: no guard while nothing holds' (@(Get-StoreGuards).Count -eq 0) "$((Get-StoreGuards | ForEach-Object { Format-Process $_ }) -join '; ')"
    foreach ($f in 'logs\wakeshot.log', 'config.json', 'state.json') {
        Test-Check "step 1: LocalState\$f" (Test-Path -LiteralPath (Join-Path $LocalState $f)) 'missing'
    }
    Test-Check 'step 1: no journal folder' (-not (Test-Path -LiteralPath $JournalDir)) "$JournalDir exists"
    $text = Read-Text $StoreLog $logFrom
    Show-Lines 'step 1: the tray log lines of the first start' $text
    Save-Log 'step1-tray.log' $text
    Test-Check 'step 1: the start header names the package and the Store build' ($text -match "start: Package: $([regex]::Escape($script:OldFull)) \(Store build\)") 'no such line'
    Test-Check 'step 1: the log says the Store updates Wakeshot' ($text -match 'the Microsoft Store updates Wakeshot') 'no such line'
    Info "step 1: notices shown: $((([regex]::Matches($text, 'notice shown: (\w+)')) | ForEach-Object { $_.Groups[1].Value }) -join ', ')"
    $startup.AfterStart = Get-StartupTask
    Info "step 10: startup task: after install $($startup.Installed); after the alias $($startup.AfterCli); after the first start $($startup.AfterStart)"
    Test-Check 'step 10: no startup task state before the first start' ($startup.Installed -like 'no key*' -and $startup.AfterCli -like 'no key*') "after install $($startup.Installed), after the alias $($startup.AfterCli)"
    Test-Check 'step 10: the startup task is on (State 2) after the first start' ($startup.AfterStart -eq 'State 2') $startup.AfterStart
    Test-RealPlan 'step 1'

    # ---- Step 2.

    Step 'step 2: wakeshot keep-awake 30m through the alias'
    $logFrom = Get-FileLength $StoreLog
    $githubFrom = Get-FileLength $GithubLog
    $guard = Start-Hold 'step 2'
    $j = Get-JournalFile
    Info "step 2: journal $Journal`: $(if ($j) { $j | ConvertTo-Json -Depth 5 -Compress })"
    Test-Check 'step 2: every journal entry names the copy' ($j -and @($j.entries).Count -gt 0 -and -not (@($j.entries) | Where-Object plan -ne $script:Copy)) 'it names another plan or none'
    Test-Check 'step 2: no WakeshotRestore RunOnce value in the real HKCU' ($null -eq (Get-RegValue $RunOnceSub 'WakeshotRestore')) 'the value is there'
    if ($guard) {
        $gid = [int]$guard.ProcessId
        # A fact to record, not a rule: the guard follows the build on its command line, never its own identity.
        Info "step 2: the guard's package, read from outside: $([StoreE2e.Native]::PackageOf($gid))"
        Test-Check 'step 2: the guard runs at Medium' ([StoreE2e.Native]::Integrity($gid) -like 'Medium*') ([StoreE2e.Native]::Integrity($gid))
        $line = $guard.CommandLine
        $named = $line.IndexOf($LocalState, [StringComparison]::OrdinalIgnoreCase) -ge 0 -and $line.IndexOf($JournalDir, [StringComparison]::OrdinalIgnoreCase) -ge 0
        Test-Check 'step 2: the guard names LocalState and the journal folder' $named $line
        Test-Check 'step 2: the guard names the Store build' ($line -match "\sbuild=store:$([regex]::Escape($script:OldFull))\s*$") $line
        Test-Check "step 2: the guard's parent is Explorer" ([int]$guard.ParentProcessId -eq [StoreE2e.Native]::ShellPid()) "parent $($guard.ParentProcessId), Explorer $([StoreE2e.Native]::ShellPid())"
    }
    Test-Check 'step 2: LocalState\holds\keep-awake.json' (Test-Path -LiteralPath (Join-Path $Holds 'keep-awake.json')) 'missing'
    Start-Sleep -Seconds 1
    $text = Read-Text $StoreLog $logFrom
    Show-Lines 'step 2: log lines' $text
    Test-Check "step 2: the guard's lines are in LocalState's log" ($text -match "guard\s+INFO\s+recovery: guard started for tray pid $id ") 'no guard start line there'
    Test-Check 'step 2: the guard took the Store build from its line' ($text -match "recovery: guard started for tray pid $id .*, build store:$([regex]::Escape($script:OldFull))\s") 'its start line names another build'
    Test-Check "step 2: nothing new in the GitHub build's log" ((Get-FileLength $GithubLog) -eq $githubFrom) "$GithubLog grew"
    Test-RealPlan 'step 2'

    # ---- Step 3.

    Step 'step 3: wakeshot keep-awake off'
    $guardWatch = if ($guard) { [StoreE2e.Watch]::new([int]$guard.ProcessId) }
    Stop-Hold 'step 3'
    Test-CopyBack 'step 3'
    if ($guardWatch) {
        $null = $guardWatch.WaitEnd(5000)
        Test-Check 'step 3: the guard ended with code 0' ($guardWatch.Ended -and $guardWatch.ExitCode -eq 0) "ended $($guardWatch.Ended), code $($guardWatch.ExitCode)"
        $guardWatch.Dispose()
    }

    # ---- Step 4.

    Step 'step 4: wakeshot run through the alias'
    Invoke-OneCli 'step 4' @('automatic', 'on') 'Automatic is on.'
    $null = Wait-Until 10 { (Test-Path -LiteralPath $StateFile) -and ((Get-Content -LiteralPath $StateFile -Raw) -match '"automatic":true') }
    $logFrom = Get-FileLength $StoreLog
    $tag = 'r300'
    $script:ProbeTags.Add($tag)
    $handle = Start-Medium @{ Kind = 'cli'; Exe = $Alias; Calls = @(@{ ArgLine = (Join-Args @('run', '--', $script:Probe, $tag, '8', '300')); TimeoutMs = 60000 }) }
    $seen = [ordered]@{ HoldFiles = [Collections.Generic.HashSet[string]]::new(); Holding = [Collections.Generic.HashSet[string]]::new(); Tree = $null }
    $result = Wait-Medium $handle 90 {
        foreach ($f in @(Get-ChildItem -LiteralPath $Holds -Filter 'run-*.json' -ErrorAction SilentlyContinue)) { $null = $seen.HoldFiles.Add($f.Name) }
        $state = Read-Text $StateFile
        if ($state -match '"holding"\s*:\s*\[([^\]]*)\]') { foreach ($h in $Matches[1] -split ',') { $h = $h.Trim().Trim('"'); if ($h) { $null = $seen.Holding.Add($h) } } }
        if (-not $seen.Tree -and (Test-Path -LiteralPath $handle.PidFile)) {
            $outer = [int](Get-Content -LiteralPath $handle.PidFile -Raw)
            $all = @(Get-CimInstance Win32_Process)
            $helper = $all | Where-Object { [int]$_.ParentProcessId -eq $outer -and $_.Name -eq 'wakeshot.exe' } | Select-Object -First 1
            $child = if ($helper) { $all | Where-Object { [int]$_.ParentProcessId -eq [int]$helper.ProcessId -and $_.Name -eq 'probe.exe' } | Select-Object -First 1 }
            if ($child) {
                $seen.Tree = @(
                    "outer pid $outer, package $([StoreE2e.Native]::PackageOf($outer))"
                    "helper $(Format-Process $helper)"
                    "command $(Format-Process $child)"
                )
                $seen.ChildPid = [int]$child.ProcessId
                $seen.ChildPackage = [StoreE2e.Native]::PackageOf([int]$child.ProcessId)
            }
        }
        Start-Sleep -Milliseconds 100
    }
    $call = if ($result -and $result.Ok) { @($result.Calls)[0] } else { $null }
    Test-Medium 'step 4' $result | Out-Null
    Test-Check 'step 4: run exits with the command''s code 300' ($call -and $call.ExitCode -eq 300) "$(if ($call) { "exit $($call.ExitCode)" } else { 'no result' })"
    Test-Check 'step 4: the command''s line came through the pipe' ($call -and $call.Output -match "probe $tag`: pid \d+, package none") "$(if ($call) { $call.Output })"
    if ($seen.Tree) { $seen.Tree | ForEach-Object { Info "step 4: $_" } }
    Test-Check 'step 4: the command runs without package identity' ($seen.Tree -and $seen.ChildPackage -eq 'none') "$(if ($seen.Tree) { $seen.ChildPackage } else { 'the process tree was not seen' })"
    $value = Get-RegValue $ProbeSub $tag
    Test-Check 'step 4: its HKCU value is real' ($value -match 'package none') "HKCU\$ProbeSub $tag = '$value'"
    $file = Join-Path $LocalAppData "WakeshotStoreE2e-$tag\probe.txt"
    Test-Check 'step 4: its new %LOCALAPPDATA% folder and file are real' (Test-Path -LiteralPath $file) "$file missing"
    Info "step 4: hold files seen: $(@($seen.HoldFiles) -join ', '); state.json holding seen: $(@($seen.Holding) -join ', ')"
    $want = if ($value -match 'pid (\d+)') { "run-$($Matches[1]).json" } else { 'run-<command pid>.json' }
    Test-Check "step 4: the hold file named the command ($want)" ($seen.HoldFiles.Contains($want)) "seen: $(@($seen.HoldFiles) -join ', ')"
    Test-Check 'step 4: the tray held for the run while it ran' (@($seen.Holding | Where-Object { $_ -match 'probe' }).Count -gt 0) "state.json holding: $(@($seen.Holding) -join ', ')"
    $gone = Wait-Until 10 { @(Get-ChildItem -LiteralPath $Holds -Filter 'run-*.json' -ErrorAction SilentlyContinue).Count -eq 0 }
    Test-Check 'step 4: the hold file goes when the command ends' $gone "left: $((Get-ChildItem -LiteralPath $Holds -Filter 'run-*.json' -ErrorAction SilentlyContinue | ForEach-Object Name) -join ', ')"
    $text = Read-Text $StoreLog $logFrom
    Show-Lines 'step 4: log lines of the run' ($text -split "`r?`n" | Where-Object { $_ -match '\bcli\b|run:|run-' } | Out-String)
    Test-Check 'step 4: log: helper started' ($text -match 'run: helper started, pid \d+') 'no such line'
    Test-Check 'step 4: log: the command started and exited with 300' ($text -match 'run: probe(\.exe)? started' -and $text -match 'run: probe(\.exe)? exited with 300') 'no such lines'
    Test-Check 'step 4: log: no line that the command runs inside the package' ($text -notmatch 'runs inside package|package of .* not read') 'such a line is there'

    $calls = @(foreach ($c in @(@('x70000', '70000'), @('xm2', '-2'))) { $script:ProbeTags.Add($c[0]); , @('run', '--', $script:Probe, $c[0], '0', $c[1]) })
    $calls += , @('run', '--', (Join-Path $WorkDir 'no-such.exe'))
    $calls += , @('run', '--', $script:Ps1)
    $calls += , @('--run-helper', '1:2', $WorkDir, $WorkDir, '--', $script:Probe)
    $results = @(Invoke-Cli 'step 4' $calls 120)
    $want = @(70000, -2, 127, 126, 2)
    for ($i = 0; $i -lt $want.Count; $i++) {
        $got = if ($i -lt $results.Count) { $results[$i].ExitCode } else { 'no result' }
        Test-Check "step 4: wakeshot $($calls[$i][0..1] -join ' ') ... exits $($want[$i])" ("$got" -eq "$($want[$i])") "exit $got"
    }
    if ($results.Count -ge 5) {
        Test-Check 'step 4: the hidden helper typed by hand is an unknown option' ($results[4].Output -match 'unknown option') $results[4].Output
    }

    $script:ProbeTags.Add('c300')
    $script:ProbeTags.Add('cc')
    $marker = Join-Path $LocalAppData 'WakeshotStoreE2e-cc\probe.txt'
    $handle = Start-Medium @{
        Kind = 'console'; Exe = $Alias; Marker = $marker
        ShowArgs = (Join-Args @('run', '--', $script:Probe, 'c300', '1', '300'))
        CtrlCArgs = (Join-Args @('run', '--', $script:Probe, 'cc', '60', '0'))
    }
    $ccPid = $null
    $result = Wait-Medium $handle 90 {
        if (-not $script:ccPid -and (Test-Path -LiteralPath $marker)) {
            if ((Get-Content -LiteralPath $marker -Raw) -match 'pid (\d+)') { $script:ccPid = [int]$Matches[1] }
        }
        Start-Sleep -Milliseconds 100
    }
    if (Test-Medium 'step 4 console' $result) {
        Info "step 4: the console read back: $(@($result.Screen) -join ' / ')"
        Test-Check 'step 4: run exits 300 with the command in a console' ($result.ShowExit -eq 300) "exit $($result.ShowExit)"
        Test-Check 'step 4: the command''s line shows in the console' ((@($result.Screen) -join "`n") -match 'probe c300: pid \d+, package none') 'not in the console buffer'
        Test-Check 'step 4: Ctrl+C was sent to the console' ([bool]$result.CtrlCSent -and [bool]$result.MarkerSeen) "sent $($result.CtrlCSent), the command had started $($result.MarkerSeen)"
        $code = if ($null -ne $result.CtrlCExit) { [uint32]([int64]$result.CtrlCExit -band 0xFFFFFFFFL) } else { $null }
        $took = $null
        if ($result.CtrlCEndAt -and $result.CtrlCAt) {
            $from = ([datetime]$result.CtrlCAt).ToUniversalTime()
            $to = ([datetime]$result.CtrlCEndAt).ToUniversalTime()
            $took = Seconds $from $to
        }
        Test-Check 'step 4: after Ctrl+C, run exits with 0xC000013A (the command ended by Ctrl+C)' ($code -eq 0xC000013AL) "ended $($result.CtrlCEnded), code $(if ($null -ne $code) { '0x{0:X8}' -f $code }) after $took s"
        $probeLeft = if ($script:ccPid) { Get-Process -Id $script:ccPid -ErrorAction SilentlyContinue | Where-Object ProcessName -eq 'probe' }
        Test-Check 'step 4: the command is gone after Ctrl+C' (-not $probeLeft) "probe pid $script:ccPid still runs"
        if ($probeLeft) { Stop-Process -Id $script:ccPid -Force }
    }

    $script:ProbeTags.Add('e300')
    # As values, so PowerShell passes the -- on to the exe.
    $elevatedRun = @('run', '--', $script:Probe, 'e300', '1', '300')
    $out = & $Alias @elevatedRun 2>&1 | Out-String
    $code = $LASTEXITCODE
    Test-Check 'step 4: from this elevated shell, run exits 300 and the command has no identity' ($code -eq 300 -and $out -match 'probe e300: pid \d+, package none') "exit $code, '$($out.Trim())'"

    Invoke-OneCli 'step 4' @('automatic', 'off') 'Automatic is off.'
    $back = Wait-Until 20 { (Test-Start (Get-CopyValues)) -and -not (Test-Path -LiteralPath $JournalDir) -and @(Get-StoreGuards).Count -eq 0 } 250
    Test-Check 'step 4: with Automatic off again, nothing holds' $back "$(Format-Values (Get-CopyValues)); journal folder $(Test-Path -LiteralPath $JournalDir); guards $(@(Get-StoreGuards).Count)"

    # ---- Step 5.

    Step 'step 5: hold, then removal at Medium'
    $guard = Start-Hold 'step 5'
    $trayWatch = [StoreE2e.Watch]::new($id)
    $guardWatch = if ($guard) { [StoreE2e.Watch]::new([int]$guard.ProcessId) }
    $script:snap = ''
    $script:backAt = $null
    $script:dataGoneAt = $null
    $tick = {
        $now = (Get-Date).ToUniversalTime()
        if (-not $script:backAt -and (Test-Start (Get-CopyValues))) { $script:backAt = $now }
        if (-not $script:dataGoneAt -and -not (Test-Path -LiteralPath $LocalState)) { $script:dataGoneAt = $now }
        $t = Read-Text $StoreLog
        if ($t.Length -gt $script:snap.Length) { $script:snap = $t }
        Start-Sleep -Milliseconds 50
    }
    $logFrom = Get-FileLength $StoreLog
    $r = Invoke-Appx 'step 5' 'Remove' $script:OldFull @() $tick
    $null = if ($guardWatch) { $guardWatch.WaitEnd(10000) }
    $started = if ($r) { ([datetime]$r.Started).ToUniversalTime() } else { (Get-Date).ToUniversalTime() }
    Test-Check 'step 5: removal' ($null -ne $r -and $r.Ok) "$(if ($r) { "$($r.HResult) $($r.Error)" })"
    $text = if ($script:snap.Length -gt $logFrom) { $script:snap.Substring([int]$logFrom) } else { '' }
    Show-Lines 'step 5: what the tray logged during the removal (read until the file went)' $text
    Save-Log 'step5-tray.log' $script:snap
    $trayEnd = $trayWatch.ExitUtc
    Info "step 5: removal call $(Stamp $started), values back $(if ($script:backAt) { Stamp $script:backAt } else { 'never' }), tray ended $(Stamp $trayEnd) with code $($trayWatch.ExitCode), LocalState gone $(if ($script:dataGoneAt) { Stamp $script:dataGoneAt } else { 'not seen' })"
    $script:Times['removal: tray end after the call (s)'] = Seconds $started $trayEnd
    Test-Check 'step 5: the tray ended' $trayWatch.Ended 'still running'
    Test-Check 'step 5: the values were back before the tray ended' ($script:backAt -and $script:backAt -le $trayEnd) "back $(if ($script:backAt) { Stamp $script:backAt } else { 'never' }), tray ended $(Stamp $trayEnd)"
    Test-CopyBack 'step 5'
    if ($guardWatch) {
        Test-Check 'step 5: the guard ended with code 0 (stopped by the Quit)' ($guardWatch.Ended -and $guardWatch.ExitCode -eq 0) "ended $($guardWatch.Ended), code $($guardWatch.ExitCode)"
    }
    Test-Check 'step 5: journal and its folder gone' (-not (Test-Path -LiteralPath $JournalDir)) "$JournalDir exists"
    Test-Check 'step 5: the package data folder gone (LocalState with it)' (-not (Test-Path -LiteralPath $PackageData)) "$PackageData exists"
    Test-Check 'step 5: no package installed' (@(Get-Installed).Count -eq 0) "$(Get-Installed | ForEach-Object FullName)"
    Test-NoStoreProcess 'step 5'
    $trayWatch.Dispose()
    if ($guardWatch) { $guardWatch.Dispose() }

    # ---- Step 6.

    Step 'step 6: install again, hold, freeze the tray, removal at Medium'
    Install-Old 'step 6'
    $tray = Start-Tray 'step 6'
    if (-not $tray) { throw 'no tray, so the steps cannot go on' }
    $guard = Start-Hold 'step 6'
    if (-not $guard) { throw 'no guard, so step 6 cannot go on' }
    $trayWatch = [StoreE2e.Watch]::new([int]$tray.ProcessId)
    $guardWatch = [StoreE2e.Watch]::new([int]$guard.ProcessId)
    Freeze 'step 6' $tray
    Start-Sleep -Seconds 1
    $script:backAt = $null
    $script:dataGoneAt = $null
    $script:guardPackageAfter = $null
    $tick = {
        $now = (Get-Date).ToUniversalTime()
        if (-not $script:backAt -and (Test-Start (Get-CopyValues))) { $script:backAt = $now }
        if (-not $script:dataGoneAt -and -not (Test-Path -LiteralPath $LocalState)) { $script:dataGoneAt = $now }
        Start-Sleep -Milliseconds 100
    }
    $r = Invoke-Appx 'step 6' 'Remove' $script:OldFull @() $tick
    $returned = if ($r) { ([datetime]$r.Ended).ToUniversalTime() } else { (Get-Date).ToUniversalTime() }
    if (-not $guardWatch.Ended) { $script:guardPackageAfter = [StoreE2e.Native]::PackageOf($guardWatch.Pid) }
    $null = Wait-Until 60 { & $tick; $guardWatch.Ended } 0
    & $tick
    $started = if ($r) { ([datetime]$r.Started).ToUniversalTime() } else { $returned }
    Test-Check 'step 6: removal' ($null -ne $r -and $r.Ok) "$(if ($r) { "$($r.HResult) $($r.Error)" })"
    $trayEnd = $trayWatch.ExitUtc
    $guardEnd = $guardWatch.ExitUtc
    Info "step 6: removal call $(Stamp $started), tray ended $(Stamp $trayEnd) code $($trayWatch.ExitCode), removal returned $(Stamp $returned), LocalState gone $(if ($script:dataGoneAt) { Stamp $script:dataGoneAt } else { 'not seen' }), values back $(if ($script:backAt) { Stamp $script:backAt } else { 'never' }), guard ended $(Stamp $guardEnd) code $($guardWatch.ExitCode)"
    Info "step 6: the guard's package right after the removal returned: $script:guardPackageAfter"
    $after = Seconds $started $trayEnd
    $script:Times['frozen tray: end after the removal call (s)'] = $after
    Test-Check 'step 6: Windows ended the frozen tray 28 to 36 s after the removal call' ($trayWatch.Ended -and $after -ge 28 -and $after -le 36) "after $after s, ended $($trayWatch.Ended)"
    Test-Check 'step 6: the guard restored the copy' ($null -ne $script:backAt) (Format-Values (Get-CopyValues))
    # The order is a fact to record, not a rule: the journal is in the profile, so the guard needs nothing in LocalState.
    $order = if ($script:backAt -and $script:dataGoneAt) { if ($script:dataGoneAt -le $script:backAt) { 'after' } else { 'before' } } else { 'unknown' }
    Info "step 6: the guard restored $order LocalState went"
    $script:Times['frozen tray: LocalState gone after the tray end (s)'] = if ($script:dataGoneAt) { Seconds $trayEnd $script:dataGoneAt } else { $null }
    Test-Check 'step 6: the guard ended with code 0' ($guardWatch.Ended -and $guardWatch.ExitCode -eq 0) "ended $($guardWatch.Ended), code $($guardWatch.ExitCode)"
    Test-CopyBack 'step 6'
    Test-Check 'step 6: journal and its folder gone' (-not (Test-Path -LiteralPath $JournalDir)) "$JournalDir exists"
    Test-Check 'step 6: LocalState gone' (-not (Test-Path -LiteralPath $LocalState)) "$LocalState exists: $((Get-ChildItem -LiteralPath $LocalState -Recurse -Force -ErrorAction SilentlyContinue | ForEach-Object FullName) -join ', ')"
    $script:Times['frozen tray: guard restore after the tray end (s)'] = if ($script:backAt) { Seconds $trayEnd $script:backAt } else { $null }
    Watch-NoTray 'step 6' 150
    Test-NoStoreProcess 'step 6'
    $trayWatch.Dispose()
    $guardWatch.Dispose()

    if (-not $SkipGiveUp) {
        # ---- Step 6b and 6c.

        Step 'step 6b: the same with the journal lock held: the guard gives up and starts no tray'
        Install-Old 'step 6b'
        $tray = Start-Tray 'step 6b'
        if (-not $tray) { throw 'no tray, so the steps cannot go on' }
        $guard = Start-Hold 'step 6b'
        if (-not $guard) { throw 'no guard, so step 6b cannot go on' }
        $trayWatch = [StoreE2e.Watch]::new([int]$tray.ProcessId)
        $guardWatch = [StoreE2e.Watch]::new([int]$guard.ProcessId)
        $lock = Start-Lock 'step 6b'
        Freeze 'step 6b' $tray
        Start-TrayTrace 'trace-6b'
        $r = Invoke-Appx 'step 6b' 'Remove' $script:OldFull
        Test-Check 'step 6b: removal' ($null -ne $r -and $r.Ok) "$(if ($r) { "$($r.HResult) $($r.Error)" })"
        $started = if ($r) { ([datetime]$r.Started).ToUniversalTime() } else { (Get-Date).ToUniversalTime() }
        $goneAfter = Wait-Until 10 { -not (Test-Path -LiteralPath $PackageData) } 100
        Test-Check 'step 6b: the package data folder gone while the guard runs' ($goneAfter -and -not $guardWatch.Ended) "folder gone $goneAfter, guard ended $($guardWatch.Ended)"
        if ($goneAfter) {
            $script:MadeData = $true
            New-Item -ItemType Directory -Force -Path (Split-Path -Parent $StoreLog) | Out-Null
            Info "step 6b: made $(Split-Path -Parent $StoreLog) again, for the guard's lines only, at $(Stamp (Get-Date).ToUniversalTime())"
        }
        $script:trayDuring = @()
        # Get-StoreTrays leaves out the frozen tray, so any tray seen here is a new one.
        $null = Wait-Until 220 { if (-not $script:trayDuring) { $script:trayDuring = @(Get-StoreTrays) }; $guardWatch.Ended } 1000
        $guardEnd = $guardWatch.ExitUtc
        Info "step 6b: removal call $(Stamp $started), tray ended $(Stamp $trayWatch.ExitUtc) code $($trayWatch.ExitCode), guard ended $(Stamp $guardEnd) code $($guardWatch.ExitCode)"
        $script:Times['give-up after removal: guard end after the tray end (s)'] = Seconds $trayWatch.ExitUtc $guardEnd
        Test-Check 'step 6b: the guard gave up and ended with code 1' ($guardWatch.Ended -and $guardWatch.ExitCode -eq 1) "ended $($guardWatch.Ended), code $($guardWatch.ExitCode)"
        Test-Check 'step 6b: no tray started while the guard tried' (@($script:trayDuring).Count -eq 0) "$((@($script:trayDuring) | ForEach-Object { Format-Process $_ }) -join '; ')"
        Watch-NoTray 'step 6b' 20
        $starts = @(Stop-TrayTrace 'trace-6b')
        Info "step 6b: wakeshot-tray.exe starts seen from the removal on: $(if ($starts) { $starts -join '; ' } else { 'none' })"
        Test-Check 'step 6b: no wakeshot-tray.exe started at all' ($starts.Count -eq 0) ($starts -join '; ')
        Test-Check 'step 6b: the copy is still held' (Test-Held (Get-CopyValues)) (Format-Values (Get-CopyValues))
        $j = Get-JournalFile
        Test-Check 'step 6b: the journal stays in the profile folder and names the copy' ($j -and -not (@($j.entries) | Where-Object plan -ne $script:Copy)) "journal $(Test-Path -LiteralPath $Journal)"
        $text = Read-Text $StoreLog
        Show-Lines 'step 6b: what the guard logged into the folder made again' $text
        Save-Log 'step6b-guard.log' $text
        $lastTry = Get-LineTime $text 'recovery: try \d+ failed, the last: '
        $ruled = Get-LineTime $text 'restore still fails after \d+ s, and Wakeshot''s package is no longer installed: no tray started; journal\.json stays for a reinstall to restore'
        Test-Check 'step 6b: the guard ruled that its package is gone' ($ruled -and $text -match 'gave up after \d+ s; the package is removed, so no tray was started') 'no such lines'
        $between = if ($lastTry -and $ruled) { Seconds $lastTry $ruled } else { $null }
        $script:Times['give-up after removal: from the last try to the rule (s)'] = $between
        Test-Check 'step 6b: two package reads 5 s apart before the rule' ($null -ne $between -and $between -ge 4.9 -and $between -le 6) "$between s from the last try to the rule"
        Test-Check 'step 6b: the guard asked for no tray start' ($text -notmatch 'asked Explorer|started the tray|the tray did not start') 'such a line is there'
        $others = @(Get-ChildItem -LiteralPath $PackageData -Recurse -Force -File -ErrorAction SilentlyContinue | Where-Object FullName -ne $StoreLog)
        Test-Check 'step 6b: nothing else in the folder made again' ($others.Count -eq 0) (($others | ForEach-Object FullName) -join ', ')
        if ($script:MadeData) {
            Remove-Item -LiteralPath $PackageData -Recurse -Force
            $script:MadeData = $false
        }
        $null = Stop-Lock 'step 6b' $lock
        Test-NoStoreProcess 'step 6b'
        $trayWatch.Dispose()
        $guardWatch.Dispose()

        Step 'step 6c: install again: the first start restores the journal the guard left'
        Install-Old 'step 6c'
        $logFrom = 0
        $tray = Start-Tray 'step 6c'
        if (-not $tray) { throw 'no tray, so the steps cannot go on' }
        $back = Wait-Until 20 { (Test-Start (Get-CopyValues)) -and -not (Test-Path -LiteralPath $JournalDir) } 250
        Test-Check 'step 6c: the copy is back and the journal folder gone' $back "$(Format-Values (Get-CopyValues)); journal folder $(Test-Path -LiteralPath $JournalDir)"
        Test-CopyBack 'step 6c'
        $text = Read-Text $StoreLog
        Show-Lines 'step 6c: restore lines of the first start' ($text -split "`r?`n" | Where-Object { $_ -match 'restore|journal' } | Out-String)
        Show-Notices 'step 6c' $text
        Save-Log 'step6c-tray.log' $text
    } else {
        Step 'step 6c: install again (6b and 6c skipped)'
        Install-Old 'step 6c'
        $tray = Start-Tray 'step 6c'
        if (-not $tray) { throw 'no tray, so the steps cannot go on' }
    }

    # ---- Step 8.

    Step "step 8: hold, then $NewVersion while the tray runs"
    $guard = Start-Hold 'step 8'
    $trayPid = [int]$tray.ProcessId
    foreach ($flags in @(@(), @('ForceApplicationShutdown'), @('DeferRegistrationWhenPackagesAreInUse'))) {
        $label = if ($flags) { "-$($flags[0])" } else { 'plain' }
        $r = Invoke-Appx "step 8 $label" 'Add' $script:NewPackage $flags
        $alive = [bool](Get-Process -Id $trayPid -ErrorAction SilentlyContinue)
        if ($flags -contains 'DeferRegistrationWhenPackagesAreInUse') {
            Test-Check "step 8 $label`: Add-AppxPackage returns OK" ($null -ne $r -and $r.Ok) "$(if ($r) { "$($r.HResult) $($r.Error)" })"
        } else {
            Test-Check "step 8 $label`: Add-AppxPackage fails with 0x80073D02 (apps in use)" ($null -ne $r -and -not $r.Ok -and "$($r.HResult) $($r.Error)" -match '80073D02') "$(if ($r) { "ok $($r.Ok), $($r.HResult) $($r.Error)" })"
        }
        Test-Check "step 8 $label`: the same tray runs and holds" ($alive -and (Test-Held (Get-CopyValues)) -and (Test-Path -LiteralPath $Journal)) "tray alive $alive; $(Format-Values (Get-CopyValues)); journal $(Test-Path -LiteralPath $Journal)"
        Info "step 8 $label`: installed: $((Get-Installed | ForEach-Object FullName) -join ', ')"
    }
    Stop-Hold 'step 8'
    Stop-Tray 'step 8' $tray
    $logFrom = Get-FileLength $StoreLog
    $tray = Start-Tray 'step 8'
    if (-not $tray) { throw 'no tray, so the steps cannot go on' }
    $script:NewFull = "$($Name)_$($NewVersion)_x64__ys8fx5e73rvh0"
    Test-Check "step 8: the next start runs $NewVersion" ([StoreE2e.Native]::PackageOf([int]$tray.ProcessId) -eq $script:NewFull) ([StoreE2e.Native]::PackageOf([int]$tray.ProcessId))
    $installed = @(Get-Installed)
    Test-Check "step 8: only $NewVersion is installed" ($installed.Count -eq 1 -and $installed[0].Version -eq $NewVersion) "$($installed | ForEach-Object FullName)"
    $text = Read-Text $StoreLog $logFrom
    Test-Check "step 8: its start header names $NewVersion" ($text -match "start: Package: $([regex]::Escape($script:NewFull)) \(Store build\)") 'no such line'
    Info "step 10: startup task after the update: $(Get-StartupTask)"
    Test-Check 'step 10: the startup task stays on through the update' ((Get-StartupTask) -eq 'State 2') (Get-StartupTask)

    # ---- Step 9.

    Step 'step 9: hold, then Reset-AppxPackage at Medium'
    $guard = Start-Hold 'step 9'
    $trayWatch = [StoreE2e.Watch]::new([int]$tray.ProcessId)
    $guardWatch = if ($guard) { [StoreE2e.Watch]::new([int]$guard.ProcessId) }
    $script:snap = ''
    $script:backAt = $null
    $script:journalGoneAt = $null
    $script:emptyAt = $null
    $tick = {
        $now = (Get-Date).ToUniversalTime()
        if (-not $script:backAt -and (Test-Start (Get-CopyValues))) { $script:backAt = $now }
        if (-not $script:journalGoneAt -and -not (Test-Path -LiteralPath $Journal)) { $script:journalGoneAt = $now }
        if (-not $script:emptyAt -and (Test-Path -LiteralPath $LocalState) -and
            @(Get-ChildItem -LiteralPath $LocalState -Recurse -Force -File -ErrorAction SilentlyContinue).Count -eq 0) { $script:emptyAt = $now }
        $t = Read-Text $StoreLog
        if ($t.Length -gt $script:snap.Length) { $script:snap = $t }
        Start-Sleep -Milliseconds 50
    }
    $logFrom = Get-FileLength $StoreLog
    # The package that is installed now, so a failed update above does not make this step reset nothing.
    $resetTarget = (@(Get-Installed) | Select-Object -First 1).FullName
    $r = Invoke-Appx 'step 9' 'Reset' $resetTarget @() $tick
    $null = Wait-Until 40 { & $tick; $trayWatch.Ended -and (-not $guardWatch -or $guardWatch.Ended) } 0
    $started = if ($r) { ([datetime]$r.Started).ToUniversalTime() } else { (Get-Date).ToUniversalTime() }
    Test-Check 'step 9: reset' ($null -ne $r -and $r.Ok) "$(if ($r) { "$($r.HResult) $($r.Error)" })"
    $text = if ($script:snap.Length -gt $logFrom) { $script:snap.Substring([int]$logFrom) } else { '' }
    Show-Lines 'step 9: what the tray logged during the reset (read until the file went)' $text
    Save-Log 'step9-tray.log' $script:snap
    Info "step 9: reset call $(Stamp $started), values back $(if ($script:backAt) { Stamp $script:backAt } else { 'not yet' }), journal gone $(if ($script:journalGoneAt) { Stamp $script:journalGoneAt } else { 'not yet' }), tray ended $(Stamp $trayWatch.ExitUtc) code $($trayWatch.ExitCode)$(if ($guardWatch) { ", guard ended $(Stamp $guardWatch.ExitUtc) code $($guardWatch.ExitCode)" })"
    # Right after a reset the package can read as not installed for a moment (research.md, "MSIX: children, named
    # objects, LocalState and reset"; seen here too), so this waits.
    $emptyFrom = Get-Date
    $installedAgain = Wait-Until 10 { @(Get-Installed).Count -eq 1 } 100
    Info "step 9: the package read as installed again $([math]::Round(((Get-Date) - $emptyFrom).TotalSeconds, 2)) s after the tray ended"
    Test-Check 'step 9: the package stays installed' $installedAgain 'not installed 10 s after the reset'
    # Windows starts the tray again at once after the reset (sihost, --restarted), and that tray writes new files, so
    # an empty folder may last only a moment: either a sample saw it empty, or the log no longer has the old tray's
    # start line.
    $files = @(Get-ChildItem -LiteralPath $LocalState -Recurse -Force -File -ErrorAction SilentlyContinue)
    $oldLine = (Read-Text $StoreLog) -match "starts: tray, pid $($trayWatch.Pid)\b"
    Info "step 9: LocalState seen empty at $(if ($script:emptyAt) { Stamp $script:emptyAt } else { 'no sample' }); now: $(($files | ForEach-Object Name) -join ', ')"
    Test-Check 'step 9: LocalState emptied' ($script:emptyAt -or -not $oldLine) "never seen empty, and the log still has the start line of tray pid $($trayWatch.Pid)"
    $atClose = $script:backAt -and $trayWatch.Ended -and $script:backAt -le $trayWatch.ExitUtc
    Info "step 9: values back at the tray's close: $atClose; journal in the profile folder now: $(Test-Path -LiteralPath $Journal)"
    Invoke-OneCli 'step 9' @('automatic', 'off') 'Automatic is off.'
    $tray = Start-Tray 'step 9'
    if (-not $tray) { throw 'no tray, so the steps cannot go on' }
    $back = Wait-Until 20 { (Test-Start (Get-CopyValues)) -and -not (Test-Path -LiteralPath $JournalDir) } 250
    Test-Check 'step 9: values back and the journal folder gone, at close or at the next start' $back "$(Format-Values (Get-CopyValues)); journal folder $(Test-Path -LiteralPath $JournalDir)"
    Test-CopyBack 'step 9'
    $text = Read-Text $StoreLog
    # The check above also passes when the log could not be read at that moment; this one needs the new tray's line.
    Test-Check 'step 9: the log is a new one' ($text -match "starts: tray, pid $($tray.ProcessId)\b" -and $text -notmatch "\bpid $($trayWatch.Pid)\b") "no start line of tray pid $($tray.ProcessId), or it still names tray pid $($trayWatch.Pid)"
    Show-Notices 'step 9' $text
    Save-Log 'step9-tray-after.log' $text
    $trayWatch.Dispose()
    if ($guardWatch) { $guardWatch.Dispose() }

    if (-not $SkipGiveUp) {
        Step 'step 9b: reset with a frozen tray and the journal lock held: the guard asks Explorer for the app, while a tray runs'
        $tray = Invoke-ResetGiveUp 'step 9b' $tray $resetTarget
        Step 'step 9c: the same, with no other tray: the guard''s ask brings the app'
        $tray = Invoke-ResetGiveUp 'step 9c' $tray $resetTarget -EndRestarted
    }
} catch {
    Fail 'steps' "line $($_.InvocationInfo.ScriptLineNumber): $($_.Exception.Message)"
} finally {
    # ---- The end.

    Step 'end: remove the package, put the plan back, remove the certificate'
    $tidy = @(
        {
            Get-EventSubscriber | Where-Object SourceIdentifier -like 'trace-*' | ForEach-Object { Unregister-Event -SourceIdentifier $_.SourceIdentifier }
        },
        {
            foreach ($stop in $script:Locks) { Set-Content -LiteralPath $stop -Value 'stop' -ErrorAction SilentlyContinue }
            Start-Sleep -Milliseconds 500
        },
        {
            # A frozen tray that Windows did not end would hang forever.
            foreach ($frozen in $script:Frozen) {
                if (Get-Process -Id $frozen -ErrorAction SilentlyContinue | Where-Object ProcessName -eq 'wakeshot-tray') {
                    Stop-Process -Id $frozen -Force
                    Info "end: ended frozen tray pid $frozen"
                }
            }
        },
        {
            foreach ($t in @(Get-StoreTrays)) { Stop-Tray 'end' $t }
        },
        {
            if (@(Get-Installed).Count -gt 0) {
                foreach ($p in @(Get-Installed)) {
                    $r = Invoke-Appx 'end' 'Remove' $p.FullName
                    if (-not $r -or -not $r.Ok) { Remove-AppxPackage -Package $p.FullName }
                }
            }
        },
        {
            foreach ($p in @(Get-StoreProcesses)) {
                Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
                Fail 'end: a process of the package was left' "ended pid $($p.ProcessId) $($p.CommandLine)"
            }
        },
        {
            if (Test-Path -LiteralPath $JournalDir) {
                $j = Get-JournalFile
                $others = if ($j) { @(@($j.entries) | Where-Object plan -ne $script:Copy) } else { @() }
                if ($others.Count -eq 0) {
                    Copy-Item -LiteralPath $JournalDir -Destination (Join-Path $WorkDir 'journal-left') -Recurse
                    Remove-Item -LiteralPath $JournalDir -Recurse -Force
                    Fail 'end: the journal folder was left' "it named only the copy, which goes now; kept in $(Join-Path $WorkDir 'journal-left')"
                } else {
                    Fail 'end: the journal folder was left and names another plan' "$Journal kept: restore it with the Store build"
                }
            }
        },
        {
            # A run that stops inside step 6b leaves the folder it made for the guard's lines.
            if ($script:MadeData -and @(Get-Installed).Count -eq 0 -and (Test-Path -LiteralPath $PackageData)) {
                Remove-Item -LiteralPath $PackageData -Recurse -Force
                Info "end: deleted $PackageData, made in step 6b"
            }
        },
        {
            $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($ProbeSub)
            if ($key) {
                $key.Dispose()
                [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree($ProbeSub)
            }
            foreach ($tag in @($script:ProbeTags)) {
                $folder = Join-Path $LocalAppData "WakeshotStoreE2e-$tag"
                if (Test-Path -LiteralPath $folder) { Remove-Item -LiteralPath $folder -Recurse -Force }
            }
        },
        {
            if ((Get-ActivePlan) -ne $Before.Active) { $null = Invoke-Powercfg @('/setactive', $Before.Active) }
        },
        {
            $now = Get-PlanState $Before.Active
            $writes = @()
            foreach ($k in @(@('LidAc', 'SUB_BUTTONS', 'LIDACTION', '/setacvalueindex'), @('LidDc', 'SUB_BUTTONS', 'LIDACTION', '/setdcvalueindex'),
                    @('SleepAc', 'SUB_SLEEP', 'STANDBYIDLE', '/setacvalueindex'), @('SleepDc', 'SUB_SLEEP', 'STANDBYIDLE', '/setdcvalueindex'))) {
                if ($now[$k[0]] -ne $Before.Plan[$k[0]]) {
                    $null = Invoke-Powercfg @($k[3], $Before.Active, $k[1], $k[2], "$($Before.Plan[$k[0]])")
                    $writes += "$($k[0]) $($now[$k[0]]) -> $($Before.Plan[$k[0]])"
                }
            }
            if ($writes) {
                # A stored value is in force only after the plan is set active again.
                $null = Invoke-Powercfg @('/setactive', $Before.Active)
                Fail "end: your plan's values differed from BEFORE" "written back: $($writes -join '; ')"
            }
        },
        {
            foreach ($p in @(Get-Plans | Where-Object { $_.Id -eq $script:Copy -or $_.Name -ceq $CopyName })) {
                $null = Invoke-Powercfg @('/delete', $p.Id)
                Info "end: deleted plan copy $($p.Id)"
            }
        },
        {
            # By thumbprint, and only the throwaway certificate. -DeleteKey works only with -Path (research.md, "MSIX
            # package logos, listing images and the pack script").
            Get-ChildItem Cert:\LocalMachine\TrustedPeople | Where-Object { $_.Thumbprint -eq $Thumbprint -and $_.Subject -ceq $Subject } | Remove-Item
            $mine = Get-Item -LiteralPath "Cert:\CurrentUser\My\$Thumbprint" -ErrorAction SilentlyContinue
            if ($mine -and $mine.Subject -ceq $Subject) { Remove-Item -Path "Cert:\CurrentUser\My\$Thumbprint" -DeleteKey }
            # New-SelfSignedCertificate also puts a copy without the key in CurrentUser\CA, and the removal above leaves it
            # there (research.md, "Two builds on one PC: the handover live").
            $noKey = Get-Item -LiteralPath "Cert:\CurrentUser\CA\$Thumbprint" -ErrorAction SilentlyContinue
            if ($noKey -and $noKey.Subject -ceq $Subject) { Remove-Item -LiteralPath "Cert:\CurrentUser\CA\$Thumbprint" }
        },
        {
            $null = [StoreE2e.Native]::KeepSystemOn($false)
        }
    )
    foreach ($part in $tidy) {
        try { & $part } catch { Fail 'end: tidy part' "line $($_.InvocationInfo.ScriptLineNumber): $($_.Exception.Message)" }
    }

    try {
        $now = Get-ActivePlan
        Test-Check "end: active plan equals BEFORE ($($Before.Active))" ($now -eq $Before.Active) "now $now"
        $planNow = Get-PlanState $Before.Active
        Info "end: active plan now: $(Format-PlanState $planNow)"
        $diff = @(Compare-PlanState $Before.Plan $planNow)
        Test-Check "end: your plan's values equal BEFORE (all of powercfg /qh)" ($diff.Count -eq 0) ($diff -join '; ')
        $plans = @(Get-Plans | ForEach-Object { "$($_.Id) $($_.Name)" })
        Test-Check "end: no '$CopyName' plan left, plan list equals BEFORE" (($plans -join '; ') -ceq ($Before.Plans -join '; ')) "now: $($plans -join '; ')"
        Test-Check "end: no $Name package for any user" (@(Get-AppxPackage -AllUsers -Name $Name).Count -eq 0) "$(Get-AppxPackage -AllUsers -Name $Name | ForEach-Object PackageFullName)"
        $certs = @(Get-ChildItem Cert:\LocalMachine\TrustedPeople, Cert:\CurrentUser\My | Where-Object { $_.Thumbprint -eq $Thumbprint -or $_.Subject -ceq $Subject })
        # There only this run's counts: a copy an earlier run left has no key, and this run does not remove it.
        $certs += @(Get-ChildItem Cert:\CurrentUser\CA | Where-Object Thumbprint -eq $Thumbprint)
        Test-Check 'end: no test certificate in the three stores' ($certs.Count -eq 0) "$(($certs | ForEach-Object { "$($_.PSParentPath) $($_.Thumbprint)" }) -join '; ')"
        Test-Check "end: no $JournalDir" (-not (Test-Path -LiteralPath $JournalDir)) 'it exists'
        Test-Check "end: no $PackageData" (-not (Test-Path -LiteralPath $PackageData)) 'it exists'
        Test-Check 'end: RunOnce key equals BEFORE' ((Get-KeyText $RunOnceSub) -ceq $Before.RunOnce) 'it changed'
        Test-Check "end: the GitHub build's log did not grow" ((Get-FileLength $GithubLog) -eq $Before.GithubLog) "$($Before.GithubLog) -> $(Get-FileLength $GithubLog) bytes"
        Test-Check "end: no HKCU\$ProbeSub" ($null -eq [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($ProbeSub)) 'it exists'
        Test-Check 'end: no process of the package' (@(Get-StoreProcesses).Count -eq 0) 'some run'
    } catch {
        Fail 'end: AFTER check' "line $($_.InvocationInfo.ScriptLineNumber): $($_.Exception.Message)"
    }
    $times = ($script:Times.Keys | ForEach-Object { "$_ $($script:Times[$_])" }) -join ', '
    Info "times: $times"
}

if ($script:Failed) {
    Say "store-e2e: $script:Failed check(s) failed"
    exit 1
}
Say 'store-e2e: all checks passed'
exit 0
