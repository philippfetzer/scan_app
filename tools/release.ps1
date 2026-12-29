# Builds all files of a release into target\package. Signing and publishing are separate, see docs/releasing.md.
$ErrorActionPreference = 'Stop'
$env:PYTHONIOENCODING = 'utf8'
Push-Location (Split-Path $PSScriptRoot)
try {
    if (& git status --porcelain) { throw 'There are uncommitted changes.' }
    $out = 'target/package'
    if (Test-Path $out) { Remove-Item -Recurse -Force $out }
    foreach ($p in 'x64', 'arm64') { & ./tools/package.ps1 -Platform $p }
    $version = ((& cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).packages |
        Where-Object name -eq 'me-scan').version
    & python tools/third_party.py "$out/THIRD-PARTY.txt"
    if ($LASTEXITCODE) { throw 'The licence list failed.' }
    & python tools/prepare_release.py $out $version target/release-page.md
    if ($LASTEXITCODE) { throw 'Preparing the release failed.' }
    Get-ChildItem $out | Select-Object Name, Length
} finally { Pop-Location }
