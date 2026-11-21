# Installs Wakeshot, the smart keep-awake for Windows 11: https://github.com/HaikAsatryan/wakeshot
#
#   irm https://haikasatryan.github.io/wakeshot/install.ps1 | iex
#
# Read it before you run it: the same line without "| iex" only prints this script.
#
# What it does, for your user only, with no admin rights:
#   1. Stops if this PowerShell runs as administrator: Wakeshot installs and runs as you.
#   2. Picks the Setup for this PC, x64 or ARM64, and finds the latest release on GitHub.
#   3. Downloads that release's SHA256SUMS.txt, then its Setup, into a new folder in %LOCALAPPDATA%.
#   4. Checks the Setup's SHA-256 against SHA256SUMS.txt. When the file or the Setup's line is missing, or the hash
#      differs, it deletes the download and installs nothing.
#   5. Runs the Setup silently, starts Wakeshot and deletes the folder.
#
# Setup closes a running Wakeshot first, which ends Keep awake and any "wakeshot run" hold. The checksum file comes
# from the same release as the Setup: it catches a broken or swapped download, not a release that was changed on
# GitHub itself. A file PowerShell downloads has no "downloaded from the internet" mark, so SmartScreen does not stop
# this Setup.

& {
    # A strict mode set in a profile would turn the missing HTTP answer of a network error into a confusing message.
    Set-StrictMode -Off
    $ErrorActionPreference = 'Stop'
    # The progress bar makes downloads in Windows PowerShell 5.1 many times slower.
    $ProgressPreference = 'SilentlyContinue'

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

    try {
        # Setup installs for the user it runs as and needs no rights, so admin gains nothing. An elevated shell can
        # belong to another account, which would get the app, and a tray started from it would run elevated, where it
        # skips its file work (docs/architecture.md, section 12).
        $admin = ([Security.Principal.WindowsPrincipal] [Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
        if ($admin) {
            Write-Problem 'this PowerShell runs as administrator. Open PowerShell without "Run as administrator" and run the command again. If UAC is off on this PC, use the Setup from Releases instead.'
            return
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
