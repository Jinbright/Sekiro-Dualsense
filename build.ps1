# Builds everything and assembles a ready-to-run folder in .\dist
# Usage:  powershell -ExecutionPolicy Bypass -File build.ps1
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

# link.exe has a 260 character limit on paths, so keep the build output somewhere short.
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $env:TEMP 'sds-build' }

# Keep local folder names and the user name out of the binaries.
$userHome = $env:USERPROFILE
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $userHome '.cargo' }
$env:RUSTFLAGS = "--remap-path-prefix=$PSScriptRoot=. --remap-path-prefix=$cargoHome=cargo --remap-path-prefix=$userHome=~"

cargo build --locked --release --workspace
if ($LASTEXITCODE -ne 0) { throw 'build failed' }
cargo test --locked --release --workspace
if ($LASTEXITCODE -ne 0) { throw 'tests failed' }

$out = Join-Path $PSScriptRoot 'dist'
$game = Join-Path $out 'game'
$cand = Join-Path $out 'assets\candidates'
$docs = Join-Path $out 'docs'
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force $out, $game, $cand, $docs | Out-Null

$rel = Join-Path $env:CARGO_TARGET_DIR 'release'
Copy-Item (Join-Path $rel 'probe.exe') (Join-Path $out 'companion.exe')
Copy-Item (Join-Path $rel 'probe.exe') (Join-Path $out 'probe.exe')
Copy-Item (Join-Path $rel 'Sekiro-Dualsense.exe') (Join-Path $out 'Sekiro-Dualsense.exe')
Copy-Item (Join-Path $rel 'xinput1_3.dll') (Join-Path $game 'xinput1_3.dll')
Copy-Item 'LICENSE', 'THIRD_PARTY_NOTICES.md', 'README.md', 'CHANGELOG.md' $out
Copy-Item 'docs\DEVELOPMENT.md', 'docs\EVENTS.md', 'docs\MEMORY.md', 'docs\PROSTHETICS.md' $docs
Copy-Item 'tools\record-sound.cmd' $out
& (Join-Path $PSScriptRoot 'tools\licenses.ps1') (Join-Path $out 'THIRD_PARTY_LICENSES.txt')

$start = @'
@echo off
rem Starts the companion. Close this window (or press Ctrl+C) when you are done playing.
cd /d "%~dp0"
.\companion.exe serve session.tsv 14400
.\probe.exe triggers off
pause
'@
Set-Content -Encoding ASCII -Path (Join-Path $out 'start.cmd') -Value $start

$note = @'
Put your own recordings of the deflect sound here as deflect_1.wav .. deflect_5.wav
(16-bit, 48 kHz). Without them the controller speaker stays silent. The easiest way is record-sound.cmd.
Please do not share or commit recordings of the game.
'@
Set-Content -Encoding ASCII -Path (Join-Path $cand 'README.txt') -Value $note

# The archive goes next to the repository, not inside dist. bsdtar (ships with Windows 10+)
# writes standard forward-slash zip entries.
$version = ([regex]'(?m)^version = "(.+)"').Match((Get-Content -Raw 'probe/Cargo.toml')).Groups[1].Value
$zip = Join-Path $PSScriptRoot "sekiro-dualsense-$version-win64.zip"
if (Test-Path $zip) { Remove-Item $zip }
$tar = Join-Path $env:SystemRoot 'System32/tar.exe'
& $tar -a -c -f $zip -C $out .
if ($LASTEXITCODE -ne 0) { throw 'could not create the zip' }
Write-Host "`nReady: $out"
Write-Host "Archive: $zip"
Write-Host "Copy game\xinput1_3.dll into the folder that contains sekiro.exe, then open Sekiro-Dualsense.exe before the game."
