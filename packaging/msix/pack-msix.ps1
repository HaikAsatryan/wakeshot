#Requires -Version 7

<#
.SYNOPSIS
Packs the Microsoft Store build of Wakeshot: one .msix for one CPU, or the .msixbundle of the x64 and ARM64 packages.

.DESCRIPTION
Pack mode (-Cpu and -ExeDir): fills AppxManifest.template.xml with the package version and the CPU, lays out
wakeshot-tray.exe, wakeshot.exe and the logos in Assets\, makes resources.pri with makepri so Windows finds the
scale and target size files behind each logo the manifest names, and runs `makeappx pack`. Writes
Wakeshot_<X.Y.Z.0>_<cpu>.msix.

Bundle mode (-Bundle): checks that the two packages hold the same manifest but for the CPU, one x64 and one ARM64, at
this version, and runs `makeappx bundle`. Writes Wakeshot_<X.Y.Z.0>_x64_arm64.msixbundle.

makeappx and makepri come from the newest Windows SDK that has both. An error or a warning from either stops the
script with a non-zero exit code, so a manifest the Store might refuse never passes for a good one.

The Store signs what it ships, so CI never signs. -Sign signs the output with a certificate from the current user's
store, for a local sideload test only. packaging/README.md, "Store package", says how to run it.

.EXAMPLE
./packaging/msix/pack-msix.ps1 -Version 1.0.0 -Cpu x64 -ExeDir target/x86_64-pc-windows-msvc/release -OutDir out/msix-x64

.EXAMPLE
./packaging/msix/pack-msix.ps1 -Version 1.0.0 -Bundle out/msix-x64/Wakeshot_1.0.0.0_x64.msix, out/msix-arm64/Wakeshot_1.0.0.0_arm64.msix -OutDir out/msix-bundle
#>
[CmdletBinding(DefaultParameterSetName = 'Pack')]
param(
    # The release version, SemVer 2 without build metadata: the tag without its "v". X.Y.Z packs as X.Y.Z.0, since the
    # Store keeps the fourth number for itself.
    [Parameter(Mandatory)]
    [string] $Version,

    [Parameter(Mandatory, ParameterSetName = 'Pack')]
    [ValidateSet('x64', 'arm64')]
    [string] $Cpu,

    # The folder that holds the release builds of wakeshot-tray.exe and wakeshot.exe for this CPU.
    [Parameter(Mandatory, ParameterSetName = 'Pack')]
    [string] $ExeDir,

    # The two .msix files to bundle, the x64 one and the ARM64 one, in any order.
    [Parameter(Mandatory, ParameterSetName = 'Bundle')]
    [string[]] $Bundle,

    # Where the package goes. It must be empty or not exist yet, so a stale file can never pass for a new one.
    [Parameter(Mandatory)]
    [string] $OutDir,

    # The SHA-1 thumbprint of a code signing certificate in Cert:\CurrentUser\My whose subject is the manifest's
    # Publisher. Local sideload tests only.
    [string] $Sign
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
# Exit codes of native commands are checked by hand below, the same way on every PowerShell 7 version.
$PSNativeCommandUseErrorActionPreference = $false

$Exes = 'wakeshot-tray.exe', 'wakeshot.exe'
$Cpus = 'x64', 'arm64'
# The PE header's Machine field: a mixed-up exe folder must not ship x64 code in the ARM64 package.
$Machines = @{ x64 = 0x8664; arm64 = 0xAA64 }
$Template = Join-Path $PSScriptRoot 'AppxManifest.template.xml'
$PriConfig = Join-Path $PSScriptRoot 'priconfig.xml'
$Assets = Join-Path $PSScriptRoot 'Assets'

function Fail([string] $Why) {
    Write-Host "pack-msix: $Why"
    exit 1
}

function Get-PeMachine([string] $Path) {
    $bytes = [IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) { return $null }
    $pe = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($pe -lt 0 -or $pe + 6 -gt $bytes.Length) { return $null }
    if ([BitConverter]::ToUInt32($bytes, $pe) -ne 0x00004550) { return $null }
    [BitConverter]::ToUInt16($bytes, $pe + 4)
}

# The newest SDK folder for this PC's CPU that has both tools. An ARM64 PC falls back to the x64 tools, which run
# emulated there.
function Find-SdkBin {
    $bin = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $hosts = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64', 'x64' } else { , 'x64' }
    $versions = @(Get-ChildItem -LiteralPath $bin -Directory -ErrorAction SilentlyContinue |
            Where-Object Name -Match '^\d+\.\d+\.\d+\.\d+$' |
            Sort-Object { [version] $_.Name } -Descending)
    foreach ($sdk in $versions) {
        foreach ($cpuHost in $hosts) {
            $dir = Join-Path $sdk.FullName $cpuHost
            if ((Test-Path -LiteralPath (Join-Path $dir 'makeappx.exe')) -and
                (Test-Path -LiteralPath (Join-Path $dir 'makepri.exe'))) { return $dir }
        }
    }
    Fail "no Windows SDK under $bin has makeappx.exe and makepri.exe; install the Windows SDK"
}

# Runs one SDK tool and shows its output. A non-zero exit or any warning line fails the pack.
function Invoke-Tool([string] $Exe, [string[]] $ToolArgs) {
    $name = [IO.Path]::GetFileNameWithoutExtension($Exe)
    Write-Host "pack-msix: $name $($ToolArgs -join ' ')"
    # makepri writes UTF-16 into a pipe, which reads back as UTF-8 with a NUL after each letter.
    $lines = @(& $Exe @ToolArgs 2>&1 | ForEach-Object { "$_".Replace([string][char]0, '') })
    $code = $LASTEXITCODE
    foreach ($line in $lines) { if ($line.Trim()) { Write-Host "  $line" } }
    if ($code -ne 0) { Fail "$name exited with $code" }
    $warned = @($lines | Where-Object { $_ -match '(?i)\bwarning\b' })
    if ($warned) { Fail "$name gave a warning; fix the cause before packing" }
}

# The package's own manifest, read from inside the .msix (a zip).
function Read-PackageManifest([string] $Path) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($Path)
    try {
        $entry = $zip.GetEntry('AppxManifest.xml')
        if (-not $entry) { Fail "$Path has no AppxManifest.xml" }
        $reader = [IO.StreamReader]::new($entry.Open())
        try { $reader.ReadToEnd() } finally { $reader.Dispose() }
    } finally {
        $zip.Dispose()
    }
}

function Add-Signature([string] $SdkBin, [string] $Path) {
    if (-not $Sign) { return }
    $signtool = Join-Path $SdkBin 'signtool.exe'
    if (-not (Test-Path -LiteralPath $signtool)) { Fail "no signtool.exe in $SdkBin" }
    Invoke-Tool $signtool @('sign', '/fd', 'SHA256', '/sha1', $Sign, '/s', 'My', $Path)
}

# Three numbers, then an optional pre-release part. Build metadata (`+...`) is refused, as pack.ps1 refuses it.
if ($Version -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$') {
    Fail "version '$Version' is not SemVer 2 without build metadata (for example 1.0.0 or 1.0.0-rc.1)"
}
$numbers = @([int64] $Matches[1], [int64] $Matches[2], [int64] $Matches[3])
$preRelease = $Matches[4]
if ($numbers | Where-Object { $_ -gt 65535 }) { Fail "version '$Version' has a number above 65535, the package limit" }
$PackageVersion = ($numbers -join '.') + '.0'
# Both still pack, so a dry run on any commit works; the warning keeps such a package away from Partner Center.
if ($preRelease) {
    Write-Warning "pack-msix: $Version is a pre-release; it packs as $PackageVersion, the release's own number. Never submit it to the Store."
}
if ($numbers[0] -eq 0) {
    Write-Warning "pack-msix: the Store refuses a version that starts with 0 ($PackageVersion). Never submit it."
}

if ($Sign -and $env:GITHUB_ACTIONS -eq 'true') { Fail '-Sign is for local sideload tests; CI never signs' }
if ($Sign -and $Sign -notmatch '^[0-9A-Fa-f]{40}$') { Fail "-Sign '$Sign' is not a SHA-1 thumbprint (40 hex digits)" }

if ($PSCmdlet.ParameterSetName -eq 'Pack') {
    $machine = $Machines[$Cpu]
    foreach ($exe in $Exes) {
        $path = Join-Path $ExeDir $exe
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { Fail "$path not found" }
        $found = Get-PeMachine $path
        if ($found -ne $machine) {
            $seen = if ($null -eq $found) { 'unreadable' } else { '0x{0:X4}' -f $found }
            Fail ('{0} is not a {1} exe (PE machine {2}, want 0x{3:X4})' -f $path, $Cpu, $seen, $machine)
        }
    }
    foreach ($file in $Template, $PriConfig) {
        if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { Fail "$file not found" }
    }
    $logos = @(Get-ChildItem -LiteralPath $Assets -File -Filter '*.png' -ErrorAction SilentlyContinue)
    if (-not $logos) { Fail "no logos in $Assets; run the art writer (packaging/README.md, Store package)" }
} else {
    if ($Bundle.Count -ne 2) { Fail "-Bundle takes two .msix files, x64 and arm64; got $($Bundle.Count)" }
    foreach ($path in $Bundle) {
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { Fail "$path not found" }
    }
}

if ((Test-Path -LiteralPath $OutDir) -and (Get-ChildItem -LiteralPath $OutDir -Force | Select-Object -First 1)) {
    Fail "$OutDir is not empty; give a new or empty folder"
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path -LiteralPath $OutDir).Path

$sdkBin = Find-SdkBin
$makeappx = Join-Path $sdkBin 'makeappx.exe'
$makepri = Join-Path $sdkBin 'makepri.exe'
Write-Host "pack-msix: SDK tools from $sdkBin"

$staging = Join-Path ([IO.Path]::GetTempPath()) "wakeshot-msix-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $staging | Out-Null
try {
    if ($PSCmdlet.ParameterSetName -eq 'Pack') {
        $utf8 = [Text.UTF8Encoding]::new($false)
        $manifest = [IO.File]::ReadAllText($Template, $utf8).Replace('{{VERSION}}', $PackageVersion).Replace('{{ARCH}}', $Cpu)
        if ($manifest -match '\{\{[A-Z0-9_]+\}\}') { Fail "the manifest still has $($Matches[0])" }

        $layout = Join-Path $staging 'layout'
        New-Item -ItemType Directory -Path (Join-Path $layout 'Assets') | Out-Null
        [IO.File]::WriteAllText((Join-Path $layout 'AppxManifest.xml'), $manifest, $utf8)
        foreach ($exe in $Exes) { Copy-Item -LiteralPath (Join-Path $ExeDir $exe) -Destination $layout }
        foreach ($logo in $logos) { Copy-Item -LiteralPath $logo.FullName -Destination (Join-Path $layout 'Assets') }

        # The manifest names Assets\Square44x44Logo.png and the like, files that do not exist: resources.pri maps each
        # name to its qualified files. It is made in staging and moved in, so it does not index itself.
        $pri = Join-Path $staging 'resources.pri'
        Invoke-Tool $makepri @('new', '/pr', $layout, '/cf', $PriConfig, '/mn', (Join-Path $layout 'AppxManifest.xml'), '/of', $pri, '/o')
        Move-Item -LiteralPath $pri -Destination $layout

        $package = Join-Path $OutDir "Wakeshot_${PackageVersion}_$Cpu.msix"
        Invoke-Tool $makeappx @('pack', '/d', $layout, '/p', $package, '/o')
    } else {
        # The Store wants every package of a bundle to hold the same manifest but for ProcessorArchitecture.
        $seen = @{}
        $shared = $null
        foreach ($path in $Bundle) {
            $text = Read-PackageManifest (Resolve-Path -LiteralPath $path).Path
            $identity = ([xml] $text).Package.Identity
            if ($identity.Version -cne $PackageVersion) { Fail "$path is version $($identity.Version), not $PackageVersion" }
            $arch = $identity.ProcessorArchitecture
            if ($arch -cnotin $Cpus) { Fail "$path is for $arch, not x64 or arm64" }
            if ($seen.ContainsKey($arch)) { Fail "both packages are for $arch" }
            $seen[$arch] = $path
            $common = $text.Replace("ProcessorArchitecture=`"$arch`"", 'ProcessorArchitecture=""')
            # Case counts: the Store compares identity values case and all.
            if ($null -eq $shared) { $shared = $common } elseif ($common -cne $shared) {
                Fail 'the two packages hold different manifests; pack both from the same commit'
            }
        }

        $inner = Join-Path $staging 'packages'
        New-Item -ItemType Directory -Path $inner | Out-Null
        foreach ($path in $Bundle) { Copy-Item -LiteralPath $path -Destination $inner }
        $package = Join-Path $OutDir "Wakeshot_${PackageVersion}_x64_arm64.msixbundle"
        Invoke-Tool $makeappx @('bundle', '/d', $inner, '/p', $package, '/bv', $PackageVersion, '/o')
    }
    Add-Signature $sdkBin $package
} finally {
    Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
}

$file = Get-Item -LiteralPath $package
Write-Host ('pack-msix: {0,12:N0} bytes  {1}' -f $file.Length, $file.Name)
Write-Host "pack-msix: $(if ($Sign) { 'signed' } else { 'unsigned' }), in $OutDir"
