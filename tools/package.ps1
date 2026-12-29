# Builds the installer of Me.Scan for one platform. Without -Target for this PC.
# The result lies in target\package.
param([ValidateSet('x64', 'arm64')][string]$Platform)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
if (-not $Platform) { $Platform = if ((& rustc -vV) -match 'host: aarch64') { 'arm64' } else { 'x64' } }
$target = @{ x64 = 'x86_64-pc-windows-msvc'; arm64 = 'aarch64-pc-windows-msvc' }[$Platform]

Push-Location $root
try {
    & cargo build --locked --release -p me-scan -p setup --target $target
    if ($LASTEXITCODE) { throw 'The build failed.' }
    $version = ((& cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).packages |
        Where-Object name -eq 'me-scan').version
    $out = Join-Path $root 'target\package'
    New-Item -ItemType Directory -Force $out | Out-Null
    $file = Join-Path $out "MeScan-$version-$Platform-setup.exe"
    & cargo run --locked --release -p setup --example pack -- "target\$target\release" $file
    if ($LASTEXITCODE) { throw 'Packing failed.' }
    Write-Output $file
} finally { Pop-Location }
