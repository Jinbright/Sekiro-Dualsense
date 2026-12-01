# Collects the licence texts of every library used for the binaries (build tools included, some
# of them generate code that ends up inside) into one file.
# Usage:  licenses.ps1 <output file>      (run from the repository root; called by build.ps1)
# Plain ASCII and Windows PowerShell 5.1 on purpose.
param([Parameter(Mandatory = $true)][string]$Out)
$ErrorActionPreference = 'Stop'

# Licences known to be compatible with GPL-3.0-or-later. Anything else stops the build until
# someone has looked at it.
$known = 'MIT', 'Apache-2.0', 'Zlib', 'ISC', 'BSD-2-Clause', 'BSD-3-Clause', '0BSD', 'Unicode-3.0', 'Unlicense', 'GPL-2.0-only'

$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$src = Join-Path $cargoHome 'registry\src'
$crates = @{}
foreach ($p in 'sekiro-dualsense-ui', 'probe', 'logger') {
    $tree = cargo tree --locked -p $p --target x86_64-pc-windows-msvc -e normal,build --prefix none -f '{p}|{l}|{r}'
    if ($LASTEXITCODE -ne 0) { throw 'cargo tree failed' }
    foreach ($line in $tree) {
        # Our own crates are listed with their folder; libraries are "name vX.Y.Z|licence|repository".
        if ($line -match '^(\S+) v(\S+)( \(proc-macro\))?\|([^|]*)\|([^|]*?)( \(\*\))?$') {
            $crates["$($Matches[1])-$($Matches[2])"] = @{ License = $Matches[4].Replace('/', ' OR ').Trim(); Repo = $Matches[5].Trim() }
        }
    }
}
if ($crates.Count -lt 50) { throw "only $($crates.Count) libraries found, something is wrong" }

$texts = @{}      # normalised text -> @{ Text; Users }
$apache = $null
$bare = @()
foreach ($name in ($crates.Keys | Sort-Object)) {
    $lic = $crates[$name].License
    foreach ($word in ($lic -split '[()\s]+' | Where-Object { $_ -and $_ -notin 'OR', 'AND', 'WITH' })) {
        if ($word -notin $known) { throw "$name has the licence '$lic', which nobody has checked yet" }
    }
    $dir = Get-ChildItem $src -Directory | ForEach-Object { Join-Path $_.FullName $name } | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $dir) { throw "cannot find the source of $name" }
    $files = @(Get-ChildItem $dir -File | Where-Object { $_.Name -match '^(licen[sc]e|copying|unlicense|notice)' })
    foreach ($f in $files) {
        $t = [IO.File]::ReadAllText($f.FullName).Replace("`r`n", "`n").Trim()
        $key = ($t -replace '\s+', ' ')
        if (-not $texts.ContainsKey($key)) { $texts[$key] = @{ Text = $t; Users = @() } }
        if ($texts[$key].Users -notcontains $name) { $texts[$key].Users += $name }
        if ($t -match 'Apache License\s+Version 2\.0, January 2004' -and $t -match 'END OF TERMS AND CONDITIONS') {
            if (-not $apache -or $t.Length -gt $apache.Length) { $apache = $t }
        }
    }
    if ($files.Count -eq 0) {
        # Offered under Apache-2.0 (alone or as a choice): its text is all that has to come along.
        if ($lic -notmatch 'Apache-2\.0') { throw "$name ships no licence text and is not under Apache-2.0" }
        $bare += $name
    }
}
if (-not $apache) { throw 'no copy of the Apache licence found' }

$w = New-Object Text.StringBuilder
function Line($s = '') { [void]$w.Append($s + "`n") }
Line 'Third-party libraries in Sekiro-Dualsense'
Line '========================================='
Line
Line 'Sekiro-Dualsense itself is under GPL-3.0-or-later (see LICENSE). The programs contain the'
Line 'following libraries. Where a choice of licences is offered, any of them may be used.'
Line 'They also contain parts of the Rust standard library (MIT OR Apache-2.0, the Rust project'
Line 'developers, https://github.com/rust-lang/rust).'
Line
foreach ($name in ($crates.Keys | Sort-Object)) { Line ("  {0,-38} {1,-34} {2}" -f $name, $crates[$name].License, $crates[$name].Repo) }
Line
Line ('=' * 90)
Line ('Apache License 2.0, used for: ' + ($bare -join ', '))
Line '(these packages do not include a licence file of their own)'
Line ('=' * 90)
Line $apache
foreach ($e in ($texts.Values | Sort-Object { $_.Users[0] })) {
    Line
    Line ('=' * 90)
    Line ($e.Users -join ', ')
    Line ('=' * 90)
    Line $e.Text
}
[IO.File]::WriteAllText($Out, $w.ToString(), (New-Object Text.UTF8Encoding $false))
Write-Host "licences: $($crates.Count) libraries, $($texts.Count) texts, $($bare.Count) without a file of their own"
