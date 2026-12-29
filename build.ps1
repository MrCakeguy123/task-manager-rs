# Builds the release version and puts everything needed to run it into dist\.
# With -Install it also brings the installed copy (Ctrl+Shift+Esc, sensors) up to date.
# With -FetchOnly it only downloads the driver setup, which the tests need.
param([switch]$Install, [switch]$FetchOnly)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

# The setup of the sensor driver comes from its official releases and has to be exactly the known file.
$setup = Join-Path $PSScriptRoot 'assets\pawnio\PawnIO_setup.exe'
$known = (Get-Content (Join-Path $PSScriptRoot 'assets\pawnio\PawnIO_setup.sha256') -Raw).Trim()
if (-not (Test-Path $setup)) {
    'Downloading the PawnIO setup'
    [Net.ServicePointManager]::SecurityProtocol = 'Tls12'
    $ProgressPreference = 'SilentlyContinue'
    Invoke-WebRequest 'https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe' -OutFile $setup -UseBasicParsing
}
if ((Get-FileHash $setup -Algorithm SHA256).Hash -ne $known) {
    Remove-Item $setup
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
Copy-Item $setup $dist -Force
Copy-Item 'docs\Read me first.txt' $dist -Force
Copy-Item LICENSE (Join-Path $dist 'License.txt') -Force
Copy-Item assets\pawnio\COPYING (Join-Path $dist 'PawnIO-license.txt') -Force
Copy-Item THIRD-PARTY.md (Join-Path $dist 'Third-party.txt') -Force
Get-ChildItem $dist | Format-Table Name, Length, LastWriteTime

if ($Install) {
    $old = Join-Path $env:ProgramFiles 'Task Manager RS'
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
