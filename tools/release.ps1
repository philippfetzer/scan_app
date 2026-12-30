# Checks everything and builds all files of a release into target\release-build\package.
# Signing and publishing are separate, see docs\releasing.md. Needs what check.ps1 -Pdf needs.
$ErrorActionPreference = 'Stop'
$env:PYTHONIOENCODING = 'utf8'
function Invoke-Checked([string]$Program, [string[]]$Arguments) {
    $result = & $Program @Arguments
    if ($LASTEXITCODE) { throw "$Program $Arguments failed." }
    $result
}

Push-Location (Split-Path $PSScriptRoot)
try {
    if (Invoke-Checked git @('status', '--porcelain')) { throw 'There are uncommitted changes.' }
    Invoke-Checked git @('fetch', '--quiet', '--tags', 'origin')
    $commit = Invoke-Checked git @('rev-parse', 'HEAD')
    if ($commit -ne (Invoke-Checked git @('rev-parse', 'origin/main'))) { throw 'This is not the latest commit of main on GitHub.' }
    $version = ((Invoke-Checked cargo @('metadata', '--locked', '--no-deps', '--format-version', '1') | ConvertFrom-Json).packages |
        Where-Object name -eq 'me-scan').version
    if (Invoke-Checked git @('tag', '--list', "v$version")) { throw "The tag v$version already exists." }

    & ./tools/check.ps1 -Pdf

    # Nothing from earlier builds
    $build = Join-Path (Get-Location).Path 'target\release-build'
    if (Test-Path $build) { Remove-Item -Recurse -Force $build }
    $env:CARGO_TARGET_DIR = $build
    foreach ($p in 'x64', 'arm64') { & ./tools/package.ps1 -Platform $p }
    $out = Join-Path $build 'package'
    Invoke-Checked python @('tools/prepare_release.py', $out, $version, (Join-Path $build 'release-page.md'))
    if (Invoke-Checked git @('status', '--porcelain')) { throw 'The sources changed during the build.' }

    Get-ChildItem $out | Select-Object Name, Length
    $last = Invoke-Checked git @('tag', '--list', 'v*', '--sort=-v:refname') | Select-Object -First 1
    if ($last) {
        Write-Output "Read these changes since $last before signing: git diff $last $commit"
        Invoke-Checked git @('log', '--oneline', '--no-merges', "$last..$commit")
    }
} finally {
    Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    Pop-Location
}
