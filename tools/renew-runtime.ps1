# Renews crates\setup\runtime.txt after a deliberate change of the Windows App Runtime, see docs\releasing.md.
# Loads the runtime again instead of using the copy in the cache, and accepts only libraries signed by Microsoft.
$ErrorActionPreference = 'Stop'
$cache = Join-Path $env:LOCALAPPDATA 'windows-reactor-setup'
if (Test-Path $cache) { throw "Delete $cache first, so that the files are loaded again." }
Push-Location (Split-Path $PSScriptRoot)
try {
    $build = Join-Path (Get-Location).Path 'target\runtime'
    if (Test-Path $build) { Remove-Item -Recurse -Force $build }
    $env:CARGO_TARGET_DIR = $build
    $folders = foreach ($target in 'x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc') {
        & cargo build --locked --release -p me-scan --target $target | Out-Host
        if ($LASTEXITCODE) { throw 'The build failed.' }
        Join-Path $build "$target\release"
    }
    $libraries = Get-ChildItem -Path $folders -Filter *.dll
    foreach ($file in $libraries) {
        $s = Get-AuthenticodeSignature -LiteralPath $file.FullName
        if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') {
            throw "$($file.FullName) is not signed by Microsoft."
        }
    }
    & cargo run --locked --release -p setup --example pack -- runtime $folders[0] $folders[1]
    if ($LASTEXITCODE) { throw 'Writing the list failed.' }
    Write-Output "$($libraries.Count) libraries are signed by Microsoft. Now read the changes: git diff crates/setup/runtime.txt"
} finally {
    Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    Pop-Location
}
