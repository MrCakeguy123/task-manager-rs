# Builds the release version and puts everything needed to run it into dist\.
# With -Install it also brings the installed copy (Ctrl+Shift+Esc, sensors) up to date.
# With -Setup it also makes the installer in out\.
# With -FetchOnly it only downloads the driver setup, which the tests need.
param([switch]$Install, [switch]$Setup, [switch]$FetchOnly)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

# The setup of the sensor driver comes from its official releases and has to be exactly the known file.
$driverSetup = Join-Path $PSScriptRoot 'assets\pawnio\PawnIO_setup.exe'
$known = (Get-Content (Join-Path $PSScriptRoot 'assets\pawnio\PawnIO_setup.sha256') -Raw).Trim()
if (-not (Test-Path $driverSetup)) {
    'Downloading the PawnIO setup'
    [Net.ServicePointManager]::SecurityProtocol = 'Tls12'
    $ProgressPreference = 'SilentlyContinue'
    Invoke-WebRequest 'https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe' -OutFile $driverSetup -UseBasicParsing
}
if ((Get-FileHash $driverSetup -Algorithm SHA256).Hash -ne $known) {
    Remove-Item $driverSetup
    throw 'The downloaded PawnIO setup is not the expected file.'
}
if ($FetchOnly) { return }

cargo build --release --workspace
if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }
$dist = Join-Path $PSScriptRoot 'dist'
New-Item -ItemType Directory -Force $dist | Out-Null
foreach ($f in 'TaskManager.exe', 'taskmgr-helper.exe') {
    $to = Join-Path $dist $f
    # A running copy cannot be overwritten, but it can be moved aside.
    if (Test-Path $to) {
        Remove-Item "$to.old" -Force -ErrorAction SilentlyContinue
        try { Remove-Item $to -Force } catch { Rename-Item $to "$f.old" }
    }
    Copy-Item (Join-Path $PSScriptRoot "target\release\$f") $to
}
Copy-Item $driverSetup $dist -Force
Copy-Item 'docs\Read me first.txt' $dist -Force
Copy-Item LICENSE (Join-Path $dist 'License.txt') -Force
Copy-Item assets\pawnio\COPYING (Join-Path $dist 'PawnIO-license.txt') -Force
Copy-Item THIRD-PARTY.md (Join-Path $dist 'Third-party.txt') -Force
Get-ChildItem $dist | Format-Table Name, Length, LastWriteTime

if ($Setup) {
    # Inno Setup, in the version this script was written for, kept inside target\.
    $inno = Join-Path $PSScriptRoot 'target\inno'
    $iscc = Join-Path $inno 'ISCC.exe'
    if (-not (Test-Path $iscc)) {
        'Downloading Inno Setup'
        [Net.ServicePointManager]::SecurityProtocol = 'Tls12'
        $ProgressPreference = 'SilentlyContinue'
        $file = Join-Path $PSScriptRoot 'target\innosetup.exe'
        Invoke-WebRequest 'https://github.com/jrsoftware/issrc/releases/download/is-7_1_1/innosetup-7.1.1-x64.exe' -OutFile $file -UseBasicParsing
        if ((Get-FileHash $file -Algorithm SHA256).Hash -ne '8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0') {
            Remove-Item $file
            throw 'The downloaded Inno Setup is not the expected file.'
        }
        Start-Process $file '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/CURRENTUSER', '/NOICONS', "/DIR=`"$inno`"" -Wait
        if (-not (Test-Path $iscc)) { throw 'Inno Setup could not be installed.' }
    }
    $version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "([\d.]+)"').Groups[1].Value
    & $iscc /Q "/DVersion=$version" installer\setup.iss
    if ($LASTEXITCODE -ne 0) { throw 'The setup could not be made.' }
    Get-ChildItem out | Format-Table Name, Length, LastWriteTime
}

if ($Install) {
    $old = Join-Path $env:ProgramFiles 'Task Manager RS'
    if (Test-Path (Join-Path $old 'unins000.exe')) {
        # Installed by setup, so setup updates it.
        if (-not $Setup) { 'Use -Setup together with -Install: the installed copy came from setup.'; return }
        $p = Start-Process "out\TaskManagerRS-$version-setup.exe" '/SILENT', '/SP-', '/NORESTART', '/reopen=1' -PassThru -Wait
        if ($p.ExitCode -eq 0) { 'The installed copy is up to date.' } else { "Setup ended with code $($p.ExitCode)." }
        return
    }
    $changed = 'TaskManager.exe', 'taskmgr-helper.exe' | Where-Object {
        $there = Join-Path $old $_
        (Test-Path $there) -and (Get-FileHash $there).Hash -ne (Get-FileHash (Join-Path $dist $_)).Hash
    }
    if ($changed) {
        'Updating the installed copy. Windows asks for administrator rights.'
        try {
            $p = Start-Process (Join-Path $dist 'taskmgr-helper.exe') 'update' -Verb RunAs -PassThru -Wait
            if ($p.ExitCode -eq 0) { 'The installed copy is up to date.' } else { "The update failed with code $($p.ExitCode)." }
        } catch { 'Cancelled. The installed copy is unchanged.' }
    }
}
