# Verify the final ZIP itself. Do not extract anything from it.
param([string]$Archive)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
if (-not $Archive) {
    $manifest = Get-Content -LiteralPath (Join-Path $repo 'probe/Cargo.toml') -Raw
    $version = [regex]::Match($manifest, '(?m)^version = "([^"]+)"').Groups[1].Value
    if (-not $version) { throw 'Missing probe version' }
    $Archive = Join-Path $repo "sekiro-dualsense-$version-play-win64.zip"
}
$path = (Resolve-Path -LiteralPath $Archive).ProviderPath
$expected = @('game/xinput1_3.dll', 'LICENSE', 'README.md', 'Sekiro-Dualsense.exe',
    'THIRD_PARTY_LICENSES.txt', 'THIRD_PARTY_NOTICES.md')
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::OpenRead($path)
try {
    $files = @(foreach ($entry in $zip.Entries) {
        $name = $entry.FullName -creplace '^\./', ''
        if ($name -cin @('', 'game/') -and $entry.Length -eq 0) { continue }
        if ($entry.Length -eq 0 -or $name -cnotin $expected) { throw "Unexpected or empty entry: $name" }
        $name
    })
    if (Compare-Object -ReferenceObject $expected -DifferenceObject $files -CaseSensitive) {
        throw 'Play archive has missing or duplicate files'
    }
} finally {
    $zip.Dispose()
}
$hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
Write-Output "Play archive OK ($($files.Count) files). SHA-256 $hash"
