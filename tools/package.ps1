# Builds the installer of Me.Scan for one platform. Without -Platform for this PC. Needs Rust and Python.
# The result lies in the folder "package" of the build output, normally target\package.
param([ValidateSet('x64', 'arm64')][string]$Platform)
$ErrorActionPreference = 'Stop'
$env:PYTHONIOENCODING = 'utf8'
if (-not $Platform) { $Platform = if ((& rustc -vV) -match 'host: aarch64') { 'arm64' } else { 'x64' } }
$target = @{ x64 = 'x86_64-pc-windows-msvc'; arm64 = 'aarch64-pc-windows-msvc' }[$Platform]
# These would replace the settings in .cargo\config.toml
Remove-Item Env:RUSTFLAGS, Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue

Push-Location (Split-Path $PSScriptRoot)
try {
    $data = & cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Reading Cargo.toml failed.' }
    $version = ($data.packages | Where-Object name -eq 'me-scan').version
    $build = $data.target_directory
    $out = Join-Path $build 'package'
    New-Item -ItemType Directory -Force $out | Out-Null

    # The programs contain paths of source files for error messages. They must not show the folders of this PC.
    # The last matching rule wins. Cargo adds these flags to the ones in .cargo\config.toml.
    $cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $flags = foreach ($rule in "$env:USERPROFILE=/home", "$cargo=/cargo", "$((Get-Location).Path)=/me.scan") {
        "'--remap-path-prefix=$rule'"
    }
    $config = Join-Path $build 'package-paths.toml'
    [IO.File]::WriteAllText($config, "[target.$target]`nrustflags = [$($flags -join ', ')]`n")

    & cargo build --locked --release -p me-scan -p setup --target $target --config $config
    if ($LASTEXITCODE) { throw 'The build failed.' }
    $licences = Join-Path $out 'THIRD-PARTY.txt'
    & python tools/third_party.py $licences
    if ($LASTEXITCODE) { throw 'The licence list failed.' }
    $file = Join-Path $out "MeScan-$version-$Platform-setup.exe"
    & cargo run --locked --release -p setup --example pack -- $Platform (Join-Path $build "$target\release") $licences $file
    if ($LASTEXITCODE) { throw 'Packing failed.' }
    Write-Output $file
} finally { Pop-Location }
