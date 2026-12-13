# Usage: powershell -ExecutionPolicy Bypass -File build.ps1 -Play
# Without -Play, also includes command-line tools, diagnostics and developer docs.
param([switch]$Play)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

# link.exe has a 260 character limit on paths, so keep the build output somewhere short.
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $env:TEMP 'sds-build' }

# Keep local folder names and the user name out of the binaries.
$userHome = $env:USERPROFILE
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $userHome '.cargo' }
$env:RUSTFLAGS = "--remap-path-prefix=$PSScriptRoot=. --remap-path-prefix=$cargoHome=cargo --remap-path-prefix=$userHome=~"

if ($Play) {
    cargo build --locked --release -p logger -p sekiro-dualsense-ui
} else {
    cargo build --locked --release --workspace
}
if ($LASTEXITCODE -ne 0) { throw 'build failed' }
cargo test --locked --release --workspace
if ($LASTEXITCODE -ne 0) { throw 'tests failed' }

$folder = if ($Play) { 'dist-play' } else { 'dist' }
$out = Join-Path $PSScriptRoot $folder
$game = Join-Path $out 'game'
if (Test-Path -LiteralPath $out) {
    $existing = Get-Item -LiteralPath $out
    $root = (Get-Item -LiteralPath $PSScriptRoot).FullName
    if (!$existing.PSIsContainer -or $existing.Parent.FullName -ne $root -or $existing.Name -ne $folder -or
        ($existing.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Unexpected output directory: $out"
    }
    if ($Play) {
        $packageFiles = 'game', 'Sekiro-Dualsense.exe', 'README.md', 'LICENSE', 'THIRD_PARTY_NOTICES.md', 'THIRD_PARTY_LICENSES.txt'
        $extra = Get-ChildItem -LiteralPath $out -Force | Where-Object {
            $_.Name -notin $packageFiles -or ($_.Attributes -band [IO.FileAttributes]::ReparsePoint)
        }
        if ($extra) { throw "Move your personal files out of $out before rebuilding it." }
        if (Test-Path -LiteralPath $game -PathType Container) {
            $extra = Get-ChildItem -LiteralPath $game -Force | Where-Object {
                $_.Name -ne 'xinput1_3.dll' -or $_.PSIsContainer -or ($_.Attributes -band [IO.FileAttributes]::ReparsePoint)
            }
            if ($extra) { throw "Unexpected files in $game. Move them before rebuilding." }
        }
    }
    Remove-Item -LiteralPath $existing.FullName -Recurse -Force
}
New-Item -ItemType Directory -Force $out, $game | Out-Null
$rel = Join-Path $env:CARGO_TARGET_DIR 'release'
Copy-Item (Join-Path $rel 'Sekiro-Dualsense.exe') (Join-Path $out 'Sekiro-Dualsense.exe')
Copy-Item (Join-Path $rel 'xinput1_3.dll') (Join-Path $game 'xinput1_3.dll')
Copy-Item 'LICENSE', 'THIRD_PARTY_NOTICES.md' $out
& (Join-Path $PSScriptRoot 'tools\licenses.ps1') (Join-Path $out 'THIRD_PARTY_LICENSES.txt')

if ($Play) {
    Copy-Item -LiteralPath 'docs\PLAY.md' -Destination (Join-Path $out 'README.md')
} else {
    $cand = Join-Path $out 'assets\candidates'
    $docs = Join-Path $out 'docs'
    New-Item -ItemType Directory -Force $cand, $docs | Out-Null
    Copy-Item (Join-Path $rel 'probe.exe') (Join-Path $out 'companion.exe')
    Copy-Item (Join-Path $rel 'probe.exe') (Join-Path $out 'probe.exe')
    Copy-Item 'README.md', 'CHANGELOG.md', 'CONTRIBUTING.md' $out
    Copy-Item 'docs\DEVELOPMENT.md', 'docs\DEVELOPMENT_GUIDE.md', 'docs\EVENTS.md', 'docs\MEMORY.md', 'docs\PROSTHETICS.md', 'docs\TESTING.md' $docs
    Copy-Item 'tools\record-sound.cmd' $out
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
}

# The archive goes next to the repository, not inside dist. bsdtar (ships with Windows 10+)
# writes standard forward-slash zip entries.
$version = ([regex]'(?m)^version = "(.+)"').Match((Get-Content -Raw 'probe/Cargo.toml')).Groups[1].Value
$suffix = if ($Play) { '-play' } else { '' }
$zip = Join-Path $PSScriptRoot "sekiro-dualsense-$version$suffix-win64.zip"
if (Test-Path -LiteralPath $zip -PathType Leaf) { Remove-Item -LiteralPath $zip }
$tar = Join-Path $env:SystemRoot 'System32/tar.exe'
& $tar -a -c -f $zip -C $out .
if ($LASTEXITCODE -ne 0) { throw 'could not create the zip' }
Write-Host "`nReady: $out"
Write-Host "Archive: $zip"
Write-Host "Copy game\xinput1_3.dll into the folder that contains sekiro.exe, then open Sekiro-Dualsense.exe before the game."
