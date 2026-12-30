# Installs, updates and removes Me.Scan for real. Needs administrator rights and a PC without Me.Scan,
# so use a virtual machine or a spare PC.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
$target = "$env:ProgramFiles\Me.Scan"
$entry = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Me.Scan'
$link = "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Me.Scan.lnk"
if (Test-Path $target) { throw 'Me.Scan is already installed here.' }
function Assert($ok, [string]$text) { if (!$ok) { throw "Failed: $text" }; Write-Output "ok: $text" }
function Invoke-Quiet([string]$File) {
    # Older versions of the app start the installer in the program folder
    $folder = if (Test-Path $target) { $target } else { $env:TEMP }
    $p = Start-Process $File -ArgumentList '--quiet' -WorkingDirectory $folder -PassThru
    if (!$p.WaitForExit(180000)) { $p.Kill(); throw "$File does not end" }
    $p.ExitCode
}

Assert ((Invoke-Quiet $Setup) -eq 0) 'installs'
Assert ((Test-Path "$target\mescan.exe") -and (Test-Path $link)) 'program and start menu entry exist'
Assert ((Test-Path "$target\LICENSE.txt") -and (Test-Path "$target\THIRD-PARTY.txt")) 'licences are installed'
Assert ((Get-ItemProperty $entry).DisplayVersion -eq (Get-Item "$target\mescan.exe").VersionInfo.ProductVersion) 'version is listed'

$env:MESCAN_DATA = Join-Path ([IO.Path]::GetTempPath()) 'mescan-installer-test'
$tray = Start-Process "$target\mescan.exe" -ArgumentList '--tray' -PassThru
$window = Start-Process "$target\mescan.exe" -PassThru
Start-Sleep 10
Assert (!$tray.HasExited) 'tray runs'
Assert (!$window.HasExited) 'window opens with the packed runtime'
Set-Content "$target\letter.txt" 'mine'
Assert ((Invoke-Quiet $Setup) -eq 0) 'updates while the app is open'
Assert ($tray.HasExited -and $window.HasExited) 'the app was closed'
Assert ((Get-Content "$target\letter.txt") -eq 'mine') 'a foreign file stays'
Remove-Item "$target\letter.txt"

Assert ((Invoke-Quiet "$target\uninstall.exe") -eq 0) 'removes'
for ($n = 0; $n -lt 30 -and (Test-Path $target); $n++) { Start-Sleep 1 }
Assert (!(Test-Path "$target*") -and !(Test-Path $entry) -and !(Test-Path $link)) 'nothing is left'
Remove-Item -Recurse -Force $env:MESCAN_DATA -ErrorAction SilentlyContinue
