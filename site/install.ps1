# Installs Wakeshot, the smart keep-awake for Windows 11: https://github.com/HaikAsatryan/wakeshot
#
#   irm https://haikasatryan.github.io/wakeshot/install.ps1 | iex
#
# Read it before you run it: the same line without "| iex" only prints this script.
#
# What it does, for your user only, with no admin rights:
#   1. Stops if this PowerShell runs as administrator: Wakeshot installs and runs as you.
#   2. Once Wakeshot is in the Microsoft Store ($storeLive below), on Windows 11 24H2 or later, with winget, installs
#      it from there: "winget install --id 9P150C6R0511 --source msstore". Then it opens Wakeshot once, so that it
#      starts at each sign-in, and stops. When the Store build is already installed, it only opens it. Without winget,
#      on an older Windows, when Wakeshot from GitHub is installed, or when winget fails, it says why in one line and
#      goes on with the Setup from GitHub:
#   3. Picks the Setup for this PC, x64 or ARM64, and finds the latest release on GitHub.
#   4. Downloads that release's SHA256SUMS.txt, then its Setup, into a new folder in %LOCALAPPDATA%.
#   5. Checks the Setup's SHA-256 against SHA256SUMS.txt. When the file or the Setup's line is missing, or the hash
#      differs, it deletes the download and installs nothing.
#   6. Runs the Setup silently, starts Wakeshot and deletes the folder.
#
# Setup closes a running Wakeshot first, which ends Keep awake and any "wakeshot run" hold. The checksum file comes
# from the same release as the Setup: it catches a broken or swapped download, not a release that was changed on
# GitHub itself. A file PowerShell downloads has no "downloaded from the internet" mark, so SmartScreen does not stop
# this Setup.

& {
    # A strict mode set in a profile would turn the missing HTTP answer of a network error into a confusing message.
    Set-StrictMode -Off
    $ErrorActionPreference = 'Stop'
    # Set to true in a profile, PowerShell 7.4 and later would turn winget's failure codes into errors that end the
    # script before it can fall back to the Setup.
    $PSNativeCommandUseErrorActionPreference = $false
    # The progress bar makes downloads in Windows PowerShell 5.1 many times slower.
    $ProgressPreference = 'SilentlyContinue'

    # Off in the repo. site/build_page.py turns it on in the copy GitHub Pages serves only while the Store listing's
    # page answers, so nobody waits for winget to say it cannot find Wakeshot before the listing is live.
    $storeLive = $false
    $storeId = '9P150C6R0511'
    # The Store package's family name and the app's id in its manifest.
    $storeApp = 'Haik.Wakeshot_ys8fx5e73rvh0!App'
    $repo = 'https://github.com/HaikAsatryan/wakeshot'
    $sumsName = 'SHA256SUMS.txt'
    $log = Join-Path $env:LOCALAPPDATA 'velopack\velopack.log'
    $temp = $null

    function Write-Problem([string] $Text) {
        Write-Host "Wakeshot: $Text" -ForegroundColor Red
    }

    # Setup writes InstallLocation into its uninstall entry; no entry means no install.
    function Get-TrayPath {
        $key = Get-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\HaikAsatryan.Wakeshot' -ErrorAction SilentlyContinue
        if ($key -and $key.InstallLocation) { Join-Path $key.InstallLocation 'current\wakeshot-tray.exe' }
    }

    function Test-TrayRunning([string] $Path) {
        @(Get-Process -Name 'wakeshot-tray' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Path }).Count -gt 0
    }

    # Through Explorer, so the tray gets the environment a start from the Start menu or at sign-in gives it, not this
    # shell's: it reads CLAUDE_CONFIG_DIR and the like. Explorer does not say whether the start worked, so look.
    function Start-Tray([string] $Path) {
        Start-Process -FilePath 'explorer.exe' -ArgumentList "`"$Path`""
        foreach ($attempt in 1..20) {
            Start-Sleep -Milliseconds 500
            if (Test-TrayRunning $Path) { return $true }
        }
        return $false
    }

    # The Store build runs from its package folder, <name>_<version>_<cpu>__<publisher id>, under WindowsApps on
    # whichever drive Windows puts new apps on.
    function Test-StoreTrayRunning {
        @(Get-Process -Name 'wakeshot-tray' -ErrorAction SilentlyContinue | Where-Object { $_.Path -like '*\WindowsApps\Haik.Wakeshot_*__ys8fx5e73rvh0\*' }).Count -gt 0
    }

    # A packaged app starts by its app id, which Explorer resolves. Its startup task, which starts it at each sign-in,
    # works only after one such start.
    function Start-StoreTray {
        Start-Process -FilePath 'explorer.exe' -ArgumentList "shell:AppsFolder\$storeApp"
        foreach ($attempt in 1..20) {
            Start-Sleep -Milliseconds 500
            if (Test-StoreTrayRunning) { return $true }
        }
        return $false
    }

    try {
        # Setup installs for the user it runs as and needs no rights, so admin gains nothing. An elevated shell can
        # belong to another account, which would get the app, and a tray started from it would run elevated, where it
        # skips its file work (docs/architecture.md, section 12).
        $admin = ([Security.Principal.WindowsPrincipal] [Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
        if ($admin) {
            Write-Problem 'this PowerShell runs as administrator. Open PowerShell without "Run as administrator" and run the command again. If UAC is off on this PC, use the Setup from Releases instead.'
            return
        }

        # The Store build first: Microsoft signs it and the Store keeps it up to date. Its package needs Windows 11 24H2
        # (build 26100), the first that can hold a Store update until Wakeshot next starts.
        if ($storeLive) {
            $build = (Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' -ErrorAction SilentlyContinue).CurrentBuildNumber -as [int]
            $winget = Get-Command -Name 'winget' -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
            $why = $null
            $code = $null
            if (-not ($build -ge 26100)) {
                $why = "the Microsoft Store build needs Windows 11 24H2 or later, and this PC runs build $build"
            } elseif (-not $winget) {
                $why = 'winget is not on this PC'
            } elseif (Get-TrayPath) {
                # winget takes the GitHub build's uninstall entry for the Store package, so its install turns into an
                # upgrade that finds nothing newer and installs nothing (docs/research.md, "The Store listing live").
                $why = 'Wakeshot from GitHub is installed on this PC, and winget takes it for the Microsoft Store build'
            } else {
                Write-Host 'Installing Wakeshot from the Microsoft Store with winget...'
                try {
                    & $winget install --id $storeId --source msstore --exact --accept-package-agreements --accept-source-agreements
                    # winget exits with an HRESULT, which PowerShell reads as a signed number.
                    $code = '0x{0:X8}' -f [int] $LASTEXITCODE
                } catch {
                    # The App Installer alias can be there while the app behind it is broken or removed. The message is
                    # left out: Windows PowerShell 5.1 adds the script position to it, over several lines.
                    $why = 'winget is on this PC, but it did not start'
                }
            }
            # The codes are in winget's returnCodes.md (microsoft/winget-cli). An install of a package that is already
            # installed turns into an upgrade, which ends with 0x8A15002B when nothing is newer.
            if ($code -eq '0x00000000' -or $code -eq '0x8A15002B' -or $code -eq '0x8A150061') {
                if (-not (Start-StoreTray)) {
                    Write-Problem 'Wakeshot is installed from the Microsoft Store, but it did not start. Start it from the Start menu.'
                } elseif ($code -eq '0x00000000') {
                    Write-Host 'Wakeshot is installed from the Microsoft Store and running. Its icon may hide under the ^ arrow on the taskbar.' -ForegroundColor Green
                } else {
                    Write-Host 'Wakeshot from the Microsoft Store was already installed. It is running.' -ForegroundColor Green
                }
                return
            }
            if ($code) {
                $why = switch ($code) {
                    '0x8A150014' { 'winget did not find Wakeshot in the Microsoft Store' }
                    '0x8A150012' { "winget's Microsoft Store source is off on this PC" }
                    '0x8A15001B' { 'the Microsoft Store is blocked by policy on this PC' }
                    '0x8A15001C' { 'the Microsoft Store is blocked by policy on this PC' }
                    '0x8A15003A' { 'winget is blocked by policy on this PC' }
                    default { "winget could not install it from the Microsoft Store (exit code $code)" }
                }
            }
            Write-Host "Wakeshot: $why. Installing the Setup from GitHub instead." -ForegroundColor Yellow
        }

        # Not $env:PROCESSOR_ARCHITECTURE: an x64 PowerShell emulated on ARM64 sees AMD64 there. The machine-wide value
        # and the CPU tell what Windows runs on, and an x64 PC never reports ARM64 in either.
        $machine = (Get-ItemProperty -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment').PROCESSOR_ARCHITECTURE
        try {
            $cpu = (Get-CimInstance -ClassName Win32_Processor | Select-Object -First 1).Architecture
        } catch {
            # The registry value alone decides then.
            $cpu = $null
        }
        if ($machine -eq 'ARM64' -or $cpu -eq 12) {
            $arch = 'arm64'
        } elseif ($machine -eq 'AMD64' -or $cpu -eq 9) {
            $arch = 'x64'
        } else {
            Write-Problem "Wakeshot runs on x64 and ARM64 PCs only; this one reports $machine."
            return
        }

        # One answer for "latest", so the checksum file and the Setup come from the same release even when a new one
        # comes out between the two downloads. GitHub answers releases/latest with a redirect to the tag's page, and
        # the two PowerShells keep the address after the redirect in different places.
        $latest = Invoke-WebRequest -Uri "$repo/releases/latest" -Method Head -UseBasicParsing
        $page = if ($latest.BaseResponse.ResponseUri) { $latest.BaseResponse.ResponseUri } else { $latest.BaseResponse.RequestMessage.RequestUri }
        if ("$page" -notmatch '/releases/tag/(v\d+\.\d+\.\d+)$') {
            Write-Problem "could not find the latest release: GitHub sent $page."
            return
        }
        $tag = $Matches[1]
        $version = $tag.Substring(1)
        $download = "$repo/releases/download/$tag"
        $setupName = "HaikAsatryan.Wakeshot-win-$arch-Setup.exe"

        # %LOCALAPPDATA% belongs to this user alone, while TEMP may point to a folder other users can write to, where
        # the Setup could be swapped between the hash check and the start.
        $temp = Join-Path $env:LOCALAPPDATA ('wakeshot-install-' + [Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $temp | Out-Null
        $sums = Join-Path $temp $sumsName
        $setup = Join-Path $temp $setupName

        Write-Host "Downloading Wakeshot $version for $arch..."
        try {
            Invoke-WebRequest -Uri "$download/$sumsName" -OutFile $sums -UseBasicParsing
        } catch {
            # Both PowerShells put the HTTP answer on the exception; a network error has none, so it goes on up.
            if ([int] $_.Exception.Response.StatusCode -eq 404) {
                Write-Problem "release $tag has no $sumsName, so the Setup cannot be checked. Nothing was installed."
                return
            }
            throw
        }

        # sha256sum's format: the hash, a space, a space or "*" (binary mode), the file name.
        $expected = @(foreach ($line in Get-Content -LiteralPath $sums) {
            if ($line -match '^([0-9A-Fa-f]{64}) [ *](.+)$' -and $Matches[2] -ceq $setupName) { $Matches[1] }
        })
        if ($expected.Count -ne 1) {
            Write-Problem "$sumsName has no single line for $setupName, so the Setup cannot be checked. Nothing was installed."
            return
        }

        Invoke-WebRequest -Uri "$download/$setupName" -OutFile $setup -UseBasicParsing
        # Get-FileHash writes upper case and sha256sum lower; -ne ignores case.
        if ((Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash -ne $expected[0]) {
            Remove-Item -LiteralPath $setup -Force
            Write-Problem "the Setup does not match its SHA-256 in $sumsName. The download was deleted and nothing was installed. Try again later; if it happens again, please open an issue: https://github.com/HaikAsatryan/wakeshot/issues"
            return
        }

        $tray = Get-TrayPath
        $wasRunning = $tray -and (Test-TrayRunning $tray)
        if ($wasRunning) {
            Write-Host 'Wakeshot is running. Setup closes it first, which ends Keep awake and any "wakeshot run" hold.'
        }
        Write-Host 'The checksum matches. Installing...'
        # --silent hides Setup's windows and answers yes to its questions, also to installing over an existing copy.
        # Only Setup itself is waited for, as winget does.
        $process = Start-Process -FilePath $setup -ArgumentList '--silent' -PassThru
        # Windows PowerShell 5.1 loses the exit code unless the handle is taken while the process runs.
        $null = $process.Handle
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) {
            Write-Problem "Setup failed with exit code $($process.ExitCode). Its log: $log"
            # Setup closed the tray before it failed and put the old copy back. Started again, the tray puts back the
            # power settings a hold had changed, instead of at the next sign-in.
            if ($wasRunning -and (Test-Path -LiteralPath $tray -PathType Leaf)) {
                if (Start-Tray $tray) { Write-Host 'The Wakeshot you had before is running again.' }
            }
            return
        }

        $tray = Get-TrayPath
        if (-not $tray -or -not (Test-Path -LiteralPath $tray -PathType Leaf)) {
            Write-Problem "Setup finished, but Wakeshot is not where Setup puts it. Setup's log: $log"
            return
        }
        # Setup exits 0 also when its install hook fails (Velopack), and that hook writes the Run value.
        $hooked = [bool] (Get-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'Wakeshot' -ErrorAction SilentlyContinue)
        if (-not $hooked) {
            Write-Problem "Setup's last step failed: Wakeshot may not start at sign-in, and the wakeshot command may be missing. Setup's log: $log"
        }
        if (Start-Tray $tray) {
            Write-Host "Wakeshot $version is installed and running. Its icon may hide under the ^ arrow on the taskbar. Open a new terminal to use the wakeshot command." -ForegroundColor Green
        } else {
            Write-Problem "Wakeshot $version is installed, but it did not start. Start it from the Start menu."
        }
    } catch {
        Write-Problem "the install stopped: $($_.Exception.Message)"
    } finally {
        if ($temp -and (Test-Path -LiteralPath $temp)) {
            Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $temp) {
                Write-Host "Wakeshot: could not delete $temp. You can delete it yourself." -ForegroundColor Yellow
            }
        }
    }
}
