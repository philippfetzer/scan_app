# Runs every check on this PC. Needs Rust, Python, cargo-deny and for -Pdf also Java.
# On an ARM64 PC the x64 tests run under emulation, see docs/releasing.md.
param([ValidateSet('x64', 'arm64')][string[]]$Platform = @('x64', 'arm64'), [switch]$Pdf)
$ErrorActionPreference = 'Stop'
$env:PYTHONIOENCODING = 'utf8'
$targets = @{ x64 = 'x86_64-pc-windows-msvc'; arm64 = 'aarch64-pc-windows-msvc' }
function Invoke-Step([string]$Name, [string]$Program, [string[]]$Arguments) {
    Write-Output "== $Name"
    & $Program @Arguments
    if ($LASTEXITCODE) { throw "$Name failed." }
}

Push-Location (Split-Path $PSScriptRoot)
try {
    Invoke-Step 'Repository' python @('tools/check_repository.py')
    Invoke-Step 'Format' cargo @('fmt', '--all', '--check')
    Invoke-Step 'Dependencies' cargo @('deny', 'check')
    foreach ($p in $Platform) {
        $t = $targets[$p]
        Invoke-Step "Clippy ($p)" cargo @('clippy', '--locked', '--all-targets', '--target', $t, '--', '-D', 'warnings')
        Invoke-Step "Tests ($p)" cargo @('test', '--locked', '--profile', 'checked', '--no-fail-fast', '--target', $t)
    }
    if ($Pdf) { & ./tools/check-pdfa.ps1 }
    Write-Output 'All checks passed.'
} finally { Pop-Location }
