param(
    [Parameter(Mandatory)]
    [string] $Installer
)

$ErrorActionPreference = 'Stop'
$installDir = Join-Path $env:LOCALAPPDATA 'Programs\Zipline'
$exe = Join-Path $installDir 'zipline.exe'
$tray = Join-Path $installDir 'zipline-tray.exe'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Zipline.lnk'
$trayShortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Zipline Tray.lnk'
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{F68E1FBF-B54F-4D47-9C8C-562A057B8F87}_is1'
$silent = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'

if ((Test-Path $installDir) -or (Test-Path $shortcut) -or (Test-Path $trayShortcut) -or (Test-Path $uninstallKey)) {
    throw 'The installer smoke test requires a clean user profile without Zipline installed.'
}

$setup = Start-Process -FilePath (Resolve-Path $Installer).Path -ArgumentList $silent -Wait -PassThru
if ($setup.ExitCode -ne 0) {
    throw "Setup failed with exit code $($setup.ExitCode)."
}

try {
    if (!(Test-Path $exe) -or !(Test-Path $shortcut)) {
        throw 'Setup did not install the executable and Start menu shortcut.'
    }
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut($shortcut)
    $cmd = Join-Path $env:SystemRoot 'System32\cmd.exe'
    if ($link.TargetPath -ne $cmd -or $link.Arguments -ne '/D /K .\zipline.exe' -or $link.WorkingDirectory -ne $installDir) {
        throw 'The Start menu shortcut does not launch Zipline in a console that stays open.'
    }
    if (!(Test-Path $tray) -or !(Test-Path $trayShortcut)) {
        throw 'Setup did not install the tray executable and Start menu shortcut.'
    }
    $trayLink = $shell.CreateShortcut($trayShortcut)
    if ($trayLink.TargetPath -ne $tray -or $trayLink.Arguments -or $trayLink.WorkingDirectory -ne $installDir) {
        throw 'The Zipline Tray shortcut does not launch the tray app directly.'
    }
    $output = & $exe --help
    if ($LASTEXITCODE -ne 0 -or ($output -join "`n") -notmatch 'Usage:') {
        throw "The installed executable did not print its usage successfully: $output"
    }
    $step = & $exe click save
    if ($LASTEXITCODE -ne 0 -or ($step -join "`n") -notmatch 'Verified: invoked Save') {
        throw "The installed executable did not run the fixture step successfully: $step"
    }
    Write-Host 'Installed executable and Start menu shortcut verified.'
    Write-Host 'Installed tray executable and Start menu shortcut verified.'
}
finally {
    $entry = Get-ItemProperty -LiteralPath $uninstallKey
    if ($entry.DisplayName -notlike 'Zipline*' -or !$entry.UninstallString) {
        throw 'Setup did not register the Zipline uninstall entry.'
    }
    $uninstall = Start-Process -FilePath $entry.UninstallString.Trim('"') -ArgumentList $silent -Wait -PassThru
    if ($uninstall.ExitCode -ne 0) {
        throw "Uninstall failed with exit code $($uninstall.ExitCode)."
    }
    if ((Test-Path $exe) -or (Test-Path $shortcut) -or (Test-Path $uninstallKey)) {
        throw 'Uninstall left the executable, Start menu shortcut, or registry entry behind.'
    }
    if ((Test-Path $tray) -or (Test-Path $trayShortcut)) {
        throw 'Uninstall left the tray executable or its Start menu shortcut behind.'
    }
    Write-Host 'Uninstall entry verified; uninstall removed the executable, shortcut, and entry.'
    Write-Host 'Uninstall removed the tray executable and Start menu shortcut.'
}
