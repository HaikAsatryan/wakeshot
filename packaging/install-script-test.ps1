<#
.SYNOPSIS
Tests site/install.ps1, the install command's script, in the PowerShell that runs this file.

.DESCRIPTION
Runs the script as text through Invoke-Expression, as `irm | iex` does, against a fake release on a local HTTP
server and a fake winget. Start-Process, Get-Process, Start-Sleep and the registry reads (two HKCU keys and the
Windows build) are shadowed by functions, so nothing is installed or started, and a Wakeshot installed on this PC does
not change the result. The fake winget is a winget.cmd in a folder put first on PATH, with every folder that holds a
real winget left out, so the script runs it as it would run winget: it logs its arguments and exits with the case's
code. Three lines of the script's text are replaced, and each must match exactly once: the GitHub address, by the
local server's; the Store switch, off in the repo, turned on as site/build_page.py does for Pages while the Store
listing is live (every case but the ones that test it off); and the admin check, by a fixed answer, because GitHub's
Windows runners are elevated. In an elevated shell the refusal case keeps the real check. CI runs this file in Windows PowerShell 5.1 and PowerShell 7 on both CPUs.
Exit code 0 when every case passes.

.PARAMETER ExpectArch
x64 or arm64: the Setup the script must pick on this PC. Default: RUNNER_ARCH on a GitHub runner; elsewhere the pick
is not checked.

.EXAMPLE
pwsh -NoProfile -File packaging/install-script-test.ps1
powershell.exe -NoProfile -ExecutionPolicy Bypass -File packaging/install-script-test.ps1
#>
param([string] $ExpectArch = $env:RUNNER_ARCH)

$ErrorActionPreference = 'Stop'
$scriptPath = Join-Path $PSScriptRoot '..\site\install.ps1'
$original = [IO.File]::ReadAllText($scriptPath)
$repoLine = "`$repo = 'https://github.com/HaikAsatryan/wakeshot'"
$switchOff = '$storeLive = $false'
$adminLine = '$admin = ([Security.Principal.WindowsPrincipal] [Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)'
$elevated = ([Security.Principal.WindowsPrincipal] [Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$tag = 'v9.9.9'
$site = '/HaikAsatryan/wakeshot'
$arch = @{ x64 = 'x64'; arm64 = 'arm64' }["$ExpectArch".ToLowerInvariant()]
$wingetArgs = 'install --id 9P150C6R0511 --source msstore --exact --accept-package-agreements --accept-source-agreements'
$storeOpen = 'explorer.exe shell:AppsFolder\Haik.Wakeshot_ys8fx5e73rvh0!App'
$storePath = 'C:\Program Files\WindowsApps\Haik.Wakeshot_1.0.0.0_x64__ys8fx5e73rvh0\wakeshot-tray.exe'

function Edit-Once([string] $Text, [string] $Old, [string] $New) {
    $count = [regex]::Matches($Text, [regex]::Escape($Old)).Count
    if ($count -ne 1) { throw "install.ps1 holds `"$Old`" $count times, not once: update this test" }
    $Text.Replace($Old, $New)
}

function Get-Sha256([byte[]] $Bytes) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { -join ($sha.ComputeHash($Bytes) | ForEach-Object { $_.ToString('x2') }) } finally { $sha.Dispose() }
}

# A plain TCP server in a second runspace: HttpListener would need a URL reservation in an unelevated shell.
$serverCode = {
    param($listener, $routes, $requests)
    while ($true) {
        try { $client = $listener.AcceptTcpClient() } catch { return }
        try {
            $stream = $client.GetStream()
            $reader = New-Object IO.StreamReader($stream, [Text.Encoding]::ASCII, $false, 4096, $true)
            $first = $reader.ReadLine()
            while (-not [string]::IsNullOrEmpty($reader.ReadLine())) { }
            $method, $path = $first.Split(' ')[0, 1]
            [void] $requests.Add("$method $path")
            $route = $routes[$path]
            if (-not $route) { $route = @{ Status = '404 Not Found'; Body = [byte[]] @() } }
            if ($route.Drop) { continue }
            $head = "HTTP/1.1 $($route.Status)`r`nContent-Type: application/octet-stream`r`nContent-Length: $($route.Body.Length)`r`n$($route.Headers)Connection: close`r`n`r`n"
            $bytes = [Text.Encoding]::ASCII.GetBytes($head)
            $stream.Write($bytes, 0, $bytes.Length)
            if ($method -ne 'HEAD' -and $route.Body.Length) { $stream.Write($route.Body, 0, $route.Body.Length) }
            $stream.Flush()
        } catch {
        } finally {
            $client.Close()
        }
    }
}

# The shadows. Each reads the running case from $script:case, and none starts a process.
function Start-Process {
    [CmdletBinding()]
    param([string] $FilePath, [string[]] $ArgumentList, [switch] $PassThru, [string] $WorkingDirectory)
    $c = $script:case
    [void] $c.Started.Add("$FilePath $ArgumentList")
    if ($FilePath -like '*-Setup.exe') {
        $c.RanHash = (Get-FileHash -LiteralPath $FilePath -Algorithm SHA256).Hash.ToLowerInvariant()
        # Setup closes a running tray first, and only a good run leaves a new install.
        $c.TrayUp = $false
        if ($c.SetupExit -eq 0) {
            $c.Installed = $true
            $c.Hooked = $c.HookWorks
        }
        $fake = [pscustomobject] @{ ExitCode = $c.SetupExit; Handle = [IntPtr]::Zero }
        $fake | Add-Member -MemberType ScriptMethod -Name WaitForExit -Value { }
        return $fake
    }
    if ($FilePath -eq 'explorer.exe') {
        if ($c.TrayStarts) {
            if ("$ArgumentList" -like 'shell:AppsFolder\*') { $c.StoreUp = $true } else { $c.TrayUp = $true }
        }
        return
    }
    throw "the script started something else: $FilePath"
}

function Get-Process {
    [CmdletBinding()]
    param([string] $Name)
    if ($script:case.TrayUp) { [pscustomobject] @{ Name = $Name; Path = $script:trayPath } }
    if ($script:case.StoreUp) { [pscustomobject] @{ Name = $Name; Path = $script:storePath } }
}

function Start-Sleep {
    [CmdletBinding()]
    param([int] $Milliseconds, [int] $Seconds)
}

function Get-ItemProperty {
    [CmdletBinding()]
    param([string] $LiteralPath, [string[]] $Name)
    if ($LiteralPath -like 'HKCU:*\Uninstall\HaikAsatryan.Wakeshot') {
        if ($script:case.Installed) { return [pscustomobject] @{ InstallLocation = $script:installDir } }
        return
    }
    if ($LiteralPath -like 'HKCU:*\CurrentVersion\Run') {
        if ($script:case.Hooked) { return [pscustomobject] @{ Wakeshot = "`"$script:trayPath`"" } }
        return
    }
    if ($LiteralPath -eq 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion') {
        $script:case.BuildRead = $true
        return [pscustomobject] @{ CurrentBuildNumber = "$($script:case.Build)" }
    }
    Microsoft.PowerShell.Management\Get-ItemProperty @PSBoundParameters
}

$installDir = Join-Path ([IO.Path]::GetTempPath()) ('wakeshot-install-test-' + [Guid]::NewGuid().ToString('N'))
$trayPath = Join-Path $installDir 'current\wakeshot-tray.exe'
New-Item -ItemType Directory -Path (Split-Path -Parent $trayPath) | Out-Null
New-Item -ItemType File -Path $trayPath | Out-Null

# The fake winget's folder, and PATH without any folder that holds a real one.
$wingetDir = Join-Path $installDir 'bin'
New-Item -ItemType Directory -Path $wingetDir | Out-Null
$wingetLog = Join-Path $installDir 'winget.log'
$pathBefore = $env:Path
$pathWithout = @($env:Path -split ';' | Where-Object {
        $_ -and -not (Get-ChildItem -LiteralPath $_ -Filter 'winget.*' -File -Force -ErrorAction SilentlyContinue)
    }) -join ';'
$wingetCmd = "@echo off`r`n>>`"%WAKESHOT_TEST_WINGET_LOG%`" echo %*`r`nexit /b %WAKESHOT_TEST_WINGET_EXIT%`r`n"

$setupBytes = [Text.Encoding]::ASCII.GetBytes("not a real Setup $([Guid]::NewGuid())")
$setupHash = Get-Sha256 $setupBytes
$names = 'x64', 'arm64' | ForEach-Object { "HaikAsatryan.Wakeshot-win-$_-Setup.exe" }
$sumsFiles = @{
    good  = ($names | ForEach-Object { "$setupHash  $_" }) -join "`n"
    other = "$setupHash  HaikAsatryan.Wakeshot-win-x64-Portable.zip"
    wrong = ($names | ForEach-Object { "$('0' * 64)  $_" }) -join "`n"
}

# Winget: the fake winget's exit code (default 0x8A150014, "No packages found", as long as the listing is not live),
# $null for no winget, or 'broken' for a winget.exe that does not run. Build: the Windows build (default 26100).
# Store: the script must open the Store build and stop. Live = $false: the Store switch stays off, as in the repo.
$cases = @(
    @{ Name = 'skips the Store while the listing is not live'; Live = $false; Winget = '0x00000000'
        Expect = 'Downloading Wakeshot 9\.9\.9.*installed and running'; NotExpect = 'Microsoft Store|winget|instead'; Runs = $true }
    @{ Name = 'reads no Windows build while the listing is not live'; Live = $false; Build = 22631; Winget = $null
        Expect = 'Downloading Wakeshot 9\.9\.9.*installed and running'; NotExpect = '24H2|winget|instead'; Runs = $true }
    @{ Name = 'refuses an elevated shell'; Admin = $true; Expect = 'runs as administrator.*UAC is off'; Fetches = $false }
    @{ Name = 'installs the Store build and opens it'; Winget = '0x00000000'; Store = $true; Fetches = $false
        Expect = 'installed from the Microsoft Store and running'; NotExpect = 'Setup from GitHub' }
    @{ Name = 'opens the Store build when winget finds it installed and current'; Winget = '0x8A15002B'; Store = $true
        Fetches = $false; Expect = 'already installed\. It is running' }
    @{ Name = 'opens the Store build when winget says it is installed'; Winget = '0x8A150061'; Store = $true
        Fetches = $false; Expect = 'already installed\. It is running' }
    @{ Name = 'says so when the Store build does not start'; Winget = '0x00000000'; Store = $true; TrayStarts = $false
        Fetches = $false; Expect = 'installed from the Microsoft Store, but it did not start' }
    @{ Name = 'does not take a running GitHub tray for the Store build'; Winget = '0x00000000'; Store = $true
        TrayUp = $true; TrayStarts = $false; Fetches = $false
        Expect = 'installed from the Microsoft Store, but it did not start' }
    @{ Name = 'goes to the Setup when Wakeshot from GitHub is installed'; Winget = '0x8A15002B'; Installed = $true
        Expect = 'Wakeshot from GitHub is installed on this PC, and winget takes it for the Microsoft Store build\. Installing the Setup from GitHub.*installed and running'
        NotExpect = 'from the Microsoft Store and running|already installed'; Runs = $true }
    @{ Name = 'falls back when the Store does not have Wakeshot'
        Expect = 'did not find Wakeshot in the Microsoft Store\. Installing the Setup from GitHub.*9\.9\.9 is installed and running'; Runs = $true }
    @{ Name = 'falls back without winget'; Winget = $null
        Expect = 'winget is not on this PC\. Installing the Setup from GitHub.*installed and running'; Runs = $true }
    @{ Name = 'falls back when winget does not run'; Winget = 'broken'
        Expect = 'winget is on this PC, but it did not start\. Installing the Setup from GitHub.*installed and running'; Runs = $true }
    @{ Name = 'goes to the Setup before Windows 11 24H2'; Build = 22631; Winget = '0x00000000'
        Expect = 'needs Windows 11 24H2 or later, and this PC runs build 22631\. Installing the Setup.*installed and running'; Runs = $true }
    @{ Name = 'falls back when the Store client is blocked by policy'; Winget = '0x8A15001B'
        Expect = 'the Microsoft Store is blocked by policy on this PC\. Installing the Setup.*installed and running'; Runs = $true }
    @{ Name = 'falls back when the Store app is blocked by policy'; Winget = '0x8A15001C'
        Expect = 'the Microsoft Store is blocked by policy on this PC\. Installing the Setup.*installed and running'; Runs = $true }
    @{ Name = 'falls back when winget is blocked by policy'; Winget = '0x8A15003A'
        Expect = 'winget is blocked by policy on this PC\. Installing the Setup.*installed and running'; Runs = $true }
    @{ Name = 'falls back when the Store source is off'; Winget = '0x8A150012'
        Expect = "winget's Microsoft Store source is off on this PC\. Installing the Setup.*installed and running"; Runs = $true }
    @{ Name = 'falls back on any other winget failure, with its code'; Winget = '0x80070005'
        Expect = 'exit code 0x80070005\)\. Installing the Setup.*installed and running'; Runs = $true }
    @{ Name = 'falls back when a profile makes native failures stop the script'; NativeStop = $true
        Expect = 'did not find Wakeshot.*installed and running'; NotExpect = 'did not start|install stopped'; Runs = $true }
    @{ Name = 'installs and starts Wakeshot'; Expect = 'Wakeshot 9\.9\.9 is installed and running.*new terminal'; Runs = $true }
    @{ Name = 'says that Setup closes a running Wakeshot'; Installed = $true; TrayUp = $true
        Expect = 'Wakeshot is running\. Setup closes it.*installed and running'; Runs = $true }
    @{ Name = 'stops when the release has no SHA256SUMS.txt'; Sums = $null; Expect = "release $tag has no SHA256SUMS\.txt"; Setup = $false }
    @{ Name = 'stops when SHA256SUMS.txt has no line for the Setup'; Sums = 'other'; Expect = 'no single line'; Setup = $false }
    @{ Name = 'stops and deletes the Setup on a wrong hash'; Sums = 'wrong'; Expect = 'does not match'; Setup = $true }
    @{ Name = 'starts the old Wakeshot again when Setup fails'; Installed = $true; TrayUp = $true; SetupExit = 1
        Expect = 'exit code 1.*running again'; Runs = $true }
    @{ Name = 'warns when the install hook did not run'; HookWorks = $false; Expect = "last step failed.*installed and running"; Runs = $true }
    @{ Name = 'says so when Wakeshot does not start'; TrayStarts = $false; Expect = 'installed, but it did not start'; Runs = $true }
    @{ Name = 'reports a network error under a strict mode'; Sums = 'drop'; Strict = $true; Expect = 'the install stopped: '
        NotExpect = 'cannot be found|PropertyNotFound'; Setup = $false }
)

$listener = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0)
$listener.Start()
$port = $listener.LocalEndpoint.Port
$routes = [hashtable]::Synchronized(@{})
$requests = [Collections.ArrayList]::Synchronized((New-Object Collections.ArrayList))
$server = [powershell]::Create()
[void] $server.AddScript($serverCode).AddArgument($listener).AddArgument($routes).AddArgument($requests)
$serverRun = $server.BeginInvoke()

$textOff = Edit-Once $original $repoLine "`$repo = 'http://127.0.0.1:$port$site'"
$textOn = Edit-Once $textOff $switchOff '$storeLive = $true'
$failed = 0
"install-script-test: PowerShell $($PSVersionTable.PSVersion), elevated $elevated, expected Setup $(if ($arch) { $arch } else { 'not checked' })"
try {
    foreach ($spec in $cases) {
        $build = if ($spec.ContainsKey('Build')) { $spec.Build } else { 26100 }
        $winget = if ($spec.ContainsKey('Winget')) { $spec.Winget } else { '0x8A150014' }
        $script:case = @{
            Started = New-Object Collections.ArrayList; Installed = [bool] $spec.Installed; TrayUp = [bool] $spec.TrayUp
            Hooked = [bool] $spec.Installed; HookWorks = $spec.HookWorks -ne $false; TrayStarts = $spec.TrayStarts -ne $false
            SetupExit = [int] $spec.SetupExit; RanHash = $null; StoreUp = $false; Build = $build; BuildRead = $false
        }
        $live = $spec.Live -ne $false
        $text = if ($live) { $textOn } else { $textOff }
        $sums = if ($spec.ContainsKey('Sums')) { $spec.Sums } else { 'good' }
        $routes.Clear()
        $requests.Clear()
        $routes["$site/releases/latest"] = @{ Status = '302 Found'; Body = [byte[]] @()
            Headers = "Location: http://127.0.0.1:$port$site/releases/tag/$tag`r`n" }
        $routes["$site/releases/tag/$tag"] = @{ Status = '200 OK'; Body = [Text.Encoding]::ASCII.GetBytes('release page') }
        foreach ($name in $names) { $routes["$site/releases/download/$tag/$name"] = @{ Status = '200 OK'; Body = $setupBytes } }
        if ($sums -eq 'drop') {
            $routes["$site/releases/download/$tag/SHA256SUMS.txt"] = @{ Drop = $true }
        } elseif ($sums) {
            $routes["$site/releases/download/$tag/SHA256SUMS.txt"] = @{ Status = '200 OK'; Body = [Text.Encoding]::ASCII.GetBytes($sumsFiles[$sums] + "`n") }
        }

        Get-ChildItem -LiteralPath $wingetDir -Force | Remove-Item -Force
        if (Test-Path -LiteralPath $wingetLog) { Remove-Item -LiteralPath $wingetLog -Force }
        if ($winget -eq 'broken') {
            [IO.File]::WriteAllText((Join-Path $wingetDir 'winget.exe'), 'not a program')
        } elseif ($winget) {
            [IO.File]::WriteAllText((Join-Path $wingetDir 'winget.cmd'), $wingetCmd)
            # cmd takes the HRESULT as a signed 32-bit number, as winget.exe returns it.
            $env:WAKESHOT_TEST_WINGET_EXIT = [string] [Convert]::ToInt32($winget.Substring(2), 16)
        }
        $env:WAKESHOT_TEST_WINGET_LOG = $wingetLog
        $env:Path = "$wingetDir;$pathWithout"
        $found = Get-Command -Name 'winget' -CommandType Application -ErrorAction SilentlyContinue
        if (@($found | Where-Object { $_.Source -notlike "$wingetDir\*" }).Count -or [bool] $found -ne [bool] $winget) {
            throw "this test's PATH finds winget at: $(@($found | ForEach-Object { $_.Source }) -join ', ')"
        }

        # Elevated, the refusal case keeps the real check; every other case, and an unelevated refusal, gets a fixed one.
        $run = if ($spec.Admin -and $elevated) { $text } else { Edit-Once $text $adminLine "`$admin = `$$([bool] $spec.Admin)" }
        $tempBefore = @(Get-ChildItem -LiteralPath $env:LOCALAPPDATA -Directory -Filter 'wakeshot-install-*').Count
        $eapBefore = $ErrorActionPreference
        $output = & {
            if ($spec.NativeStop) { $PSNativeCommandUseErrorActionPreference = $true }
            if ($spec.Strict) { Set-StrictMode -Version Latest }
            $run | Invoke-Expression
        } *>&1 | Out-String -Width 400
        $env:Path = $pathBefore
        $tempAfter = @(Get-ChildItem -LiteralPath $env:LOCALAPPDATA -Directory -Filter 'wakeshot-install-*').Count

        $c = $script:case
        $problems = New-Object Collections.ArrayList
        if ($output -notmatch "(?s)$($spec.Expect)") { [void] $problems.Add("output lacks /$($spec.Expect)/") }
        if ($spec.NotExpect -and $output -match $spec.NotExpect) { [void] $problems.Add("output has /$($spec.NotExpect)/") }
        $wingetRuns = @(if (Test-Path -LiteralPath $wingetLog) { Get-Content -LiteralPath $wingetLog })
        $wantWinget = $live -and -not $spec.Admin -and $build -ge 26100 -and $winget -and $winget -ne 'broken' -and -not $spec.Installed
        if (-not $live -and $c.BuildRead) { [void] $problems.Add('read the Windows build with the Store switch off') }
        if ($wingetRuns.Count -ne [int] $wantWinget) { [void] $problems.Add("winget runs: $($wingetRuns.Count)") }
        if (@($wingetRuns | Where-Object { $_ -cne $wingetArgs }).Count) { [void] $problems.Add("winget got: $wingetRuns") }
        $ranSetup = @($c.Started | Where-Object { $_ -like '*-Setup.exe --silent' }).Count -eq 1
        if ($ranSetup -ne [bool] $spec.Runs) { [void] $problems.Add("Setup run: $ranSetup") }
        if ($ranSetup -and $c.RanHash -ne $setupHash) { [void] $problems.Add('Setup ran from a file other than the one served') }
        $explorer = @($c.Started | Where-Object { $_ -like 'explorer.exe *' })
        $opened = if ($spec.Store) { $storeOpen } else { "explorer.exe `"$trayPath`"" }
        if (@($explorer | Where-Object { $_ -cne $opened }).Count) { [void] $problems.Add("explorer got: $explorer") }
        if ($spec.Store -and -not $explorer.Count) { [void] $problems.Add('the Store build was not opened') }
        $downloads = @($requests | Where-Object { $_ -like '* */releases/download/*' })
        if (@($downloads | Where-Object { $_ -notlike "GET $site/releases/download/$tag/*" }).Count) { [void] $problems.Add("downloads: $downloads") }
        $setupGets = @($downloads | Where-Object { $_ -like '*-Setup.exe' })
        $wantSetup = if ($spec.ContainsKey('Setup')) { $spec.Setup } else { [bool] $spec.Runs }
        if ($setupGets.Count -ne [int] $wantSetup) { [void] $problems.Add("Setup downloads: $($setupGets.Count)") }
        if ($arch -and $setupGets.Count -and $setupGets[0] -notlike "*-win-$arch-Setup.exe") { [void] $problems.Add("picked $($setupGets[0])") }
        if ($spec.Fetches -eq $false -and $requests.Count) { [void] $problems.Add("requests: $requests") }
        if ($tempAfter -ne $tempBefore) { [void] $problems.Add("wakeshot-install-* folders in LOCALAPPDATA: $tempBefore before, $tempAfter after") }
        if ($ErrorActionPreference -ne $eapBefore) { [void] $problems.Add("caller's ErrorActionPreference is now $ErrorActionPreference") }
        if (Get-Command -Name 'Write-Problem' -CommandType Function -ErrorAction SilentlyContinue) { [void] $problems.Add("the script's functions leaked") }

        if ($problems.Count) {
            $failed++
            "FAIL $($spec.Name)"
            $problems | ForEach-Object { "     $_" }
            "     requests: $($requests -join '; ')"
            "     started: $($c.Started -join '; ')"
            ($output.Trim() -split "`r?`n") | ForEach-Object { "     | $_" }
        } else {
            "pass $($spec.Name)"
        }
    }
} finally {
    $env:Path = $pathBefore
    Remove-Item -LiteralPath 'Env:WAKESHOT_TEST_WINGET_EXIT', 'Env:WAKESHOT_TEST_WINGET_LOG' -ErrorAction SilentlyContinue
    $listener.Stop()
    try { [void] $server.EndInvoke($serverRun) } catch { }
    $server.Dispose()
    Remove-Item -LiteralPath $installDir -Recurse -Force
}

"install-script-test: $($cases.Count - $failed) of $($cases.Count) cases passed"
if ($failed) { exit 1 }
