# Installs the current build as the copy that starts at sign-in.
#
# Sign-in runs %LOCALAPPDATA%\Homebase\homebase.exe, not the exe in target\release,
# so test builds never change what starts after a restart. Run this after
# `cargo build --release` when a build is good:
#
#   powershell -ExecutionPolicy Bypass -File .\install.ps1
#
# It stops whichever copy is running, copies the build over, points the sign-in
# entry at the installed copy and starts it.

$ErrorActionPreference = 'Stop'
$build = Join-Path $PSScriptRoot 'target\release\homebase.exe'
$dir = Join-Path $env:LOCALAPPDATA 'Homebase'
$installed = Join-Path $dir 'homebase.exe'

if (-not (Test-Path $build)) {
    throw "No build at $build. Run: cargo build --release"
}

# Only one copy runs at a time: ask it to quit, then wait for it to go.
if (Get-Process homebase -ErrorAction SilentlyContinue) {
    & $build --quit | Out-Null
    $deadline = (Get-Date).AddSeconds(10)
    while ((Get-Process homebase -ErrorAction SilentlyContinue) -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 250
    }
    if (Get-Process homebase -ErrorAction SilentlyContinue) {
        throw 'Glasshaven did not quit. Close it (Ctrl+Alt+Shift+Q) and run this again.'
    }
}

New-Item -ItemType Directory -Force $dir | Out-Null
Copy-Item $build $installed -Force

Set-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name Homebase -Value "`"$installed`""

Start-Process $installed -WorkingDirectory $dir
Write-Host "Installed $installed and set it to start at sign-in."
