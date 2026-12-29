# From the repository root, with Java and Rust on PATH. Pass -Jar for an offline run.
param([string]$Jar)
$ErrorActionPreference = 'Stop'
$dir = Join-Path (Get-Location).Path ("target\pdfa-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $dir | Out-Null
if (!$Jar) {
    $url = 'https://software.verapdf.org/releases/1.30/verapdf-greenfield-1.30.4-installer.zip'
    $zip = Join-Path $dir 'validator.zip'
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
    if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne '04415EF3F149526A3048B9889723E81320DDF013BD891BCC7F0F297F3EADCC23') {
        throw 'Unexpected veraPDF archive.'
    }
    Expand-Archive -LiteralPath $zip -DestinationPath $dir
    $installer = Get-ChildItem -LiteralPath $dir -Recurse -Filter 'verapdf-izpack-installer-1.30.4.jar'
    $profile = Join-Path $dir 'auto.xml'
    $escaped = [Security.SecurityElement]::Escape((Join-Path $dir 'validator'))
    $xml = @"
<AutomatedInstallation langpack="eng">
<com.izforge.izpack.panels.htmlhello.HTMLHelloPanel id="welcome"/>
<com.izforge.izpack.panels.target.TargetPanel id="install_dir"><installpath>$escaped</installpath></com.izforge.izpack.panels.target.TargetPanel>
<com.izforge.izpack.panels.packs.PacksPanel id="sdk_pack_select">
<pack index="0" name="veraPDF GUI" selected="false"/>
<pack index="1" name="veraPDF CLI" selected="true"/>
<pack index="2" name="veraPDF Documentation" selected="false"/>
<pack index="3" name="veraPDF Sample Plugins" selected="false"/>
</com.izforge.izpack.panels.packs.PacksPanel>
<com.izforge.izpack.panels.install.InstallPanel id="install"/>
<com.izforge.izpack.panels.finish.FinishPanel id="finish"/>
</AutomatedInstallation>
"@
    [IO.File]::WriteAllText($profile, $xml)
    & java -jar $installer.FullName $profile
    if ($LASTEXITCODE) { throw 'veraPDF installation failed.' }
    $Jar = Join-Path $dir 'validator\bin\cli-1.30.4.jar'
}
& cargo run --locked --profile checked --example samples -- $dir
if ($LASTEXITCODE) { throw 'Could not produce PDF samples.' }
$samples = foreach ($mode in 'colour','grey','black-white') {
    foreach ($suffix in '','-appended') {
        (Get-Item -LiteralPath (Join-Path $dir "$mode$suffix.pdf")).FullName
    }
}
$results = & java -jar $Jar --format text --flavour 2b $samples
$results
if ($LASTEXITCODE -or @($results -match '^PASS\s').Count -ne 6 -or ($results -match '^FAIL\s')) {
    throw 'Expected six independent PDF/A-2b passes.'
}
