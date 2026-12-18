# Installs the app silently for the current user, starts the tray the way
# Windows does at sign-in, checks it is running with its notification icon,
# then uninstalls twice: once keeping user data (the silent default) and once
# with /PURGEDATA, checking that nothing is left behind. The first install
# upgrades a Zipline install, the product's former name, and checks Setup and the
# tray move it to Howl's names.
#
# It overwrites, upgrades and deletes Howl and Zipline installs, data and saved
# sign-ins, so it refuses to start on a Windows account that has any of them.
# Run it on a throwaway account or a CI runner.
param(
    [Parameter(Mandatory)]
    [string] $Installer,
    [string] $Version,
    [int] $SettleSeconds = 5,
    [string] $LogDir = (Join-Path ([IO.Path]::GetTempPath()) 'installer-logs')
)

$ErrorActionPreference = 'Stop'
$product = & (Join-Path $PSScriptRoot 'product.ps1')
$name = $product.Name
$installer = (Resolve-Path -LiteralPath $Installer).Path
$installDir = Join-Path $env:LOCALAPPDATA "Programs\$($product.Id)"
$cli = Join-Path $installDir $product.CliExe
$tray = Join-Path $installDir $product.TrayExe
$icon = Join-Path $installDir 'app-icon.ico'
$notices = 'LICENSE.txt', 'THIRD-PARTY-NOTICES.txt' | ForEach-Object { Join-Path $installDir $_ }
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) "$name.lnk"
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{$($product.AppGuid)}_is1"
$dataDir = Join-Path $env:LOCALAPPDATA $product.DataDir
$credential = "$($product.CredentialPrefix)installer-test"
$startupApprovedKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
$ziplineName = $product.ZiplineName
$ziplineDir = Join-Path $env:LOCALAPPDATA "Programs\$ziplineName"
$ziplineShortcut = Join-Path ([Environment]::GetFolderPath('Programs')) "$ziplineName.lnk"
$ziplineDataDir = Join-Path $env:LOCALAPPDATA $product.ZiplineDataDir
$ziplineCredential = "$($product.ZiplineCredentialPrefix)installer-test"
$customRoot = Join-Path ([IO.Path]::GetTempPath()) "howlpc-installer-test-$PID"
$customDir = Join-Path $customRoot 'Assistant'
$trayName = [IO.Path]::GetFileNameWithoutExtension($product.TrayExe)
$silent = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
$LogDir = (New-Item -ItemType Directory -Force -Path $LogDir).FullName

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class InstallerProbe {
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string className, string title);
    [DllImport("user32.dll")]
    static extern uint GetWindowThreadProcessId(IntPtr window, out uint processId);
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool CredReadW(string target, int type, int flags, out IntPtr credential);
    [DllImport("advapi32.dll")]
    static extern void CredFree(IntPtr buffer);

    delegate bool EnumWindowsProc(IntPtr window, IntPtr parameter);
    [DllImport("user32.dll")]
    static extern bool EnumWindows(EnumWindowsProc callback, IntPtr parameter);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern int GetClassNameW(IntPtr window, StringBuilder name, int size);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern int GetWindowTextW(IntPtr window, StringBuilder text, int size);
    [DllImport("user32.dll")]
    static extern bool IsWindowVisible(IntPtr window);

    // Top-level windows of a process as "class|title|visible".
    public static string[] Windows(int processId) {
        var found = new List<string>();
        EnumWindows((window, parameter) => {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner == processId) {
                var name = new StringBuilder(256);
                var text = new StringBuilder(256);
                GetClassNameW(window, name, name.Capacity);
                GetWindowTextW(window, text, text.Capacity);
                found.Add(name + "|" + text + "|" + IsWindowVisible(window));
            }
            return true;
        }, IntPtr.Zero);
        return found.ToArray();
    }

    public static IntPtr Window(string className, int processId) {
        IntPtr window = IntPtr.Zero;
        while ((window = FindWindowExW(IntPtr.Zero, window, className, null)) != IntPtr.Zero) {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner == processId) return window;
        }
        return IntPtr.Zero;
    }

    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool CredEnumerateW(string filter, int flags, out int count, out IntPtr credentials);

    public static int CredentialCount(string filter) {
        int count;
        IntPtr credentials;
        if (!CredEnumerateW(filter, 0, out count, out credentials)) return 0;
        CredFree(credentials);
        return count;
    }

    public static bool HasCredential(string target) {
        IntPtr credential;
        if (!CredReadW(target, 1, 0, out credential)) return false;
        CredFree(credential);
        return true;
    }
}
'@

function Assert([bool] $condition, [string] $message) {
    if (!$condition) { throw $message }
}

function Get-RunValue([string] $valueName = $product.Id) {
    (Get-ItemProperty -LiteralPath $runKey -ErrorAction SilentlyContinue).$valueName
}

# Leaves what a per-user Zipline install in $Dir and its first run left behind, with
# Startup apps turned off for it in Windows.
function Install-Zipline([string] $Dir = $ziplineDir) {
    New-Item -ItemType Directory -Force -Path $Dir | Out-Null
    $files = $product.ZiplineCliExe, $product.ZiplineTrayExe, 'app-icon.ico', 'tray-light.ico', 'tray-dark.ico',
        'remove-user-data.ps1', 'LICENSE.txt', 'THIRD-PARTY-NOTICES.txt'
    # A fake uninstall log would break Setup's append to it in a reused folder.
    if ($Dir -eq $ziplineDir) { $files += 'unins000.exe', 'unins000.dat' }
    foreach ($file in $files) {
        Set-Content -LiteralPath (Join-Path $Dir $file) -Value 'zipline'
    }
    $ziplineTray = Join-Path $Dir $product.ZiplineTrayExe
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($ziplineShortcut)
    $link.TargetPath = $ziplineTray
    $link.Save()
    foreach ($key in $uninstallKey, $runKey, $startupApprovedKey) {
        if (!(Test-Path -LiteralPath $key)) { New-Item -Path $key -Force | Out-Null }
    }
    Set-ItemProperty -LiteralPath $uninstallKey -Name 'Inno Setup: App Path' -Value $Dir
    Set-ItemProperty -LiteralPath $uninstallKey -Name 'Inno Setup: Selected Tasks' -Value 'autostart'
    Set-ItemProperty -LiteralPath $uninstallKey -Name 'DisplayName' -Value $ziplineName
    Set-ItemProperty -LiteralPath $uninstallKey -Name 'UninstallString' -Value "`"$(Join-Path $Dir 'unins000.exe')`""
    Set-ItemProperty -LiteralPath $runKey -Name $ziplineName -Value "`"$ziplineTray`""
    Set-ItemProperty -LiteralPath $startupApprovedKey -Name $ziplineName -Type Binary -Value ([byte[]](3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0))
    New-Item -ItemType Directory -Force -Path (Join-Path $ziplineDataDir 'voice') | Out-Null
    Set-Content -LiteralPath (Join-Path $ziplineDataDir 'provider') -Value 'off'
    Set-Content -LiteralPath (Join-Path $ziplineDataDir 'voice\README') -Value 'zipline voice model'
    cmdkey "/generic:$ziplineCredential" /user:installer-test /pass:installer-test | Out-Null
    Assert ([InstallerProbe]::HasCredential($ziplineCredential)) 'Could not seed a Zipline credential.'
}

function Get-TrayProcess {
    Get-Process -Name $trayName -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $tray }
}

function Install-App([string] $log) {
    $setup = Start-Process -FilePath $installer -ArgumentList ($silent + "/LOG=`"$(Join-Path $LogDir $log)`"") -Wait -PassThru
    Assert ($setup.ExitCode -eq 0) "Setup failed with exit code $($setup.ExitCode)."
}

function Uninstall-App([string] $log, [string[]] $extra = @()) {
    $entry = Get-ItemProperty -LiteralPath $uninstallKey
    $uninstaller = $entry.UninstallString.Trim('"')
    $run = Start-Process -FilePath $uninstaller -ArgumentList ($silent + $extra + "/LOG=`"$(Join-Path $LogDir $log)`"") -Wait -PassThru
    Assert ($run.ExitCode -eq 0) "Uninstall failed with exit code $($run.ExitCode)."
    # The uninstaller hands off to a copy of itself in %TEMP%; wait for it to finish removing files.
    $deadline = (Get-Date).AddSeconds(30)
    while ((Test-Path -LiteralPath $uninstaller) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 250 }
}

function Assert-Offered([string] $log) {
    # A silent uninstall answers No to the clean-up question and logs it.
    $text = Get-Content -Raw -LiteralPath (Join-Path $LogDir $log)
    Assert ($text -like "*Also remove $name's downloaded voice models*") "The uninstaller did not offer to remove user data ($log)."
}

function Assert-Removed {
    Assert (!(Get-TrayProcess)) 'Uninstall left the tray app running.'
    Assert (!(Test-Path -LiteralPath $installDir)) "Uninstall left the program folder $installDir."
    Assert (!(Test-Path -LiteralPath $shortcut)) "Uninstall left the Start menu entry $shortcut."
    Assert ($null -eq (Get-RunValue)) 'Uninstall left the Start with Windows entry.'
    Assert (!(Test-Path -LiteralPath $uninstallKey)) 'Uninstall left the Windows Apps entry.'
}

# Everything of a real Howl or Zipline install the test would overwrite or delete.
$found = @(
    foreach ($path in $installDir, $shortcut, $dataDir, $ziplineDir, $ziplineShortcut, $ziplineDataDir) {
        if (Test-Path -LiteralPath $path) { $path }
    }
    if (Test-Path -LiteralPath $uninstallKey) { "the $name or $ziplineName entry in Windows Apps" }
    foreach ($valueName in $product.Id, $ziplineName) {
        if ($null -ne (Get-RunValue $valueName)) { "the $valueName Start with Windows entry" }
    }
    foreach ($exe in $product.TrayExe, $product.CliExe, $product.ZiplineTrayExe, $product.ZiplineCliExe) {
        $process = [IO.Path]::GetFileNameWithoutExtension($exe)
        if (Get-Process -Name $process -ErrorAction SilentlyContinue) { "a running $exe" }
    }
    foreach ($prefix in $product.CredentialPrefix, $product.ZiplineCredentialPrefix) {
        $count = [InstallerProbe]::CredentialCount("$prefix*")
        if ($count) { "$count saved sign-in or key entries under $prefix in Credential Manager" }
    }
)
if ($found) {
    throw ("Refusing to run: this test installs over, upgrades and uninstalls $name and $ziplineName, " +
        "so it would overwrite or delete what this Windows account already has. Run it on a throwaway " +
        "account or a CI runner. Found: $($found -join '; ').")
}

$trayProcess = $null
try {
    Install-Zipline
    Install-App 'install.log'
    Assert (!(Test-Path -LiteralPath $ziplineDir)) "Upgrading $ziplineName left its program folder $ziplineDir."
    Assert (!(Test-Path -LiteralPath $ziplineShortcut)) "Upgrading $ziplineName left its Start menu entry $ziplineShortcut."
    Assert ($null -eq (Get-RunValue $ziplineName)) "Upgrading $ziplineName left its Start with Windows entry."
    $approved = Get-ItemProperty -LiteralPath $startupApprovedKey -ErrorAction SilentlyContinue
    Assert ($null -eq $approved.$ziplineName) "Upgrading $ziplineName left its Startup apps setting."
    Assert ($approved.($product.Id) -and $approved.($product.Id)[0] -eq 3) `
        "Upgrading $ziplineName dropped its Startup apps opt-out: $($approved.($product.Id))"
    Assert (Test-Path -LiteralPath (Join-Path $ziplineDataDir 'provider')) 'Setup moved user data; the app does that on first run.'
    Write-Host "Upgraded a $ziplineName install: old program folder, Start menu entry and Start with Windows entry removed, Startup apps opt-out kept."

    foreach ($file in @($cli, $tray, $icon) + $notices) {
        Assert (Test-Path -LiteralPath $file) "Setup did not install $file."
    }
    $output = & $cli --help
    Assert ($LASTEXITCODE -eq 0 -and ($output -join "`n") -match '--voice-file') "The installed CLI did not print its usage: $output"

    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut)
    Assert (Test-Path -LiteralPath $shortcut) "Setup did not add the Start menu entry $shortcut."
    Assert ($link.TargetPath -eq $tray -and !$link.Arguments -and $link.WorkingDirectory -eq $installDir) `
        "The Start menu entry does not start the tray app: $($link.TargetPath) $($link.Arguments)"
    Assert ($link.IconLocation -like "$icon,*") "The Start menu entry does not use the app icon: $($link.IconLocation)"

    $autostart = Get-RunValue
    Assert ($autostart -eq "`"$tray`"") "Start with Windows is not on by default or has the wrong command: $autostart"

    $entry = Get-ItemProperty -LiteralPath $uninstallKey
    Assert ($entry.DisplayName -eq $name) "Windows Apps shows the wrong name: $($entry.DisplayName)"
    Assert ($entry.Publisher -eq $product.Publisher) "Windows Apps shows the wrong publisher: $($entry.Publisher)"
    Assert ($entry.DisplayIcon -eq $icon) "Windows Apps shows the wrong icon: $($entry.DisplayIcon)"
    if ($Version) {
        Assert ($entry.DisplayVersion -eq $Version) "Windows Apps shows version $($entry.DisplayVersion), not $Version."
    }
    Write-Host "Installed $name $($entry.DisplayVersion): program files, Start menu entry, Start with Windows and Apps entry verified."

    # Start the tray with the exact command Windows runs at sign-in.
    $trayProcess = Start-Process -FilePath $autostart.Trim('"') -WorkingDirectory $installDir -PassThru
    Start-Sleep -Seconds $SettleSeconds
    Assert (!$trayProcess.HasExited) "The tray app exited within $SettleSeconds s with code $($trayProcess.ExitCode)."
    $window = [InstallerProbe]::Window($product.TrayWindowClass, $trayProcess.Id)
    Assert ($window -ne [IntPtr]::Zero) "The tray app is running but its $($product.TrayWindowClass) window does not exist."
    $windows = [InstallerProbe]::Windows($trayProcess.Id)
    Write-Host "Tray app windows (class|title|visible): $($windows -join '; ')"
    # The tray shows an error box and stays open if it cannot add its icon.
    Assert (@($windows -like '#32770|*').Count -eq 0) 'The tray app is showing an error dialog.'
    # On first run it opens the setup wizard only after the icon was added.
    Assert (@($windows -like "$($product.TrayWindowClass)|*|True").Count -gt 0) `
        'The tray app did not open its first-run wizard, so its notification icon was not confirmed.'
    Write-Host "Tray app running after $SettleSeconds s (process $($trayProcess.Id)) with its notification icon and first-run wizard."

    Assert (!(Test-Path -LiteralPath $ziplineDataDir)) "The tray did not move $ziplineDataDir on its first run."
    Assert ((Get-Content -LiteralPath (Join-Path $dataDir 'provider')) -eq 'off' -and
        (Test-Path -LiteralPath (Join-Path $dataDir 'voice\README'))) "The tray did not move $ziplineName's settings and voice model to $dataDir."
    Assert ([InstallerProbe]::HasCredential($credential) -and ![InstallerProbe]::HasCredential($ziplineCredential)) `
        "The tray did not move $ziplineName's saved sign-in to $credential."
    Write-Host "The tray moved $ziplineName's data folder and saved sign-in to $dataDir and $($product.CredentialPrefix)."

    # Seed user data the way the app stores it, then uninstall while the tray runs.
    New-Item -ItemType Directory -Force -Path (Join-Path $dataDir 'voice\model') | Out-Null
    Set-Content -LiteralPath (Join-Path $dataDir 'voice\model\README') -Value 'installer test model'
    Set-Content -LiteralPath (Join-Path $dataDir 'provider') -Value 'off'
    cmdkey "/generic:$credential" /user:installer-test /pass:installer-test | Out-Null
    Assert ([InstallerProbe]::HasCredential($credential)) 'Could not seed a test credential.'

    Uninstall-App 'uninstall-keep.log'
    $trayProcess = $null
    Assert-Removed
    Assert (Test-Path -LiteralPath (Join-Path $dataDir 'voice\model\README')) 'A silent uninstall removed user data without /PURGEDATA.'
    Assert ([InstallerProbe]::HasCredential($credential)) 'A silent uninstall removed saved sign-ins without /PURGEDATA.'
    Assert-Offered 'uninstall-keep.log'
    Write-Host 'Uninstall stopped the tray and removed program files, Start menu entry, Start with Windows and Apps entry; offered clean-up, user data kept.'

    # Only a saved key, as `howl byok-key set` leaves it, with no data folder.
    Install-App 'reinstall-key-only.log'
    Remove-Item -LiteralPath $dataDir -Recurse -Force
    Uninstall-App 'uninstall-key-only.log'
    Assert-Removed
    Assert-Offered 'uninstall-key-only.log'
    Assert ((Get-Content -Raw -LiteralPath (Join-Path $LogDir 'uninstall-key-only.log')) -like "*$($product.CredentialPrefix)*") `
        'The clean-up question did not name the saved keys it deletes.'
    Assert ([InstallerProbe]::HasCredential($credential)) 'A silent uninstall removed a saved key without /PURGEDATA.'
    Write-Host 'With only a saved key and no data folder, uninstall still offered clean-up.'

    Install-App 'reinstall.log'
    New-Item -ItemType Directory -Force -Path (Join-Path $dataDir 'voice\model') | Out-Null
    Set-Content -LiteralPath (Join-Path $dataDir 'voice\model\README') -Value 'installer test model'
    Uninstall-App 'uninstall-purge.log' '/PURGEDATA'
    Assert-Removed
    Assert (!(Test-Path -LiteralPath $dataDir)) "Uninstall with /PURGEDATA left $dataDir."
    Assert (![InstallerProbe]::HasCredential($credential)) 'Uninstall with /PURGEDATA left a saved sign-in.'
    Write-Host 'Uninstall with /PURGEDATA removed the voice model, settings and saved sign-ins.'

    # A Zipline install in a folder the user chose: Howl reuses it, without Zipline's programs.
    Install-Zipline $customDir
    Install-App 'upgrade-custom.log'
    foreach ($file in $product.CliExe, $product.TrayExe) {
        Assert (Test-Path -LiteralPath (Join-Path $customDir $file)) "Setup did not reuse $customDir for $file."
    }
    foreach ($file in $product.ZiplineCliExe, $product.ZiplineTrayExe) {
        Assert (!(Test-Path -LiteralPath (Join-Path $customDir $file))) "Upgrading left $file beside $name in $customDir."
    }
    Uninstall-App 'uninstall-custom.log'
    Assert-Offered 'uninstall-custom.log'
    $question = Get-Content -Raw -LiteralPath (Join-Path $LogDir 'uninstall-custom.log')
    Assert ($question -like "*$ziplineDataDir*" -and $question -like "*$($product.ZiplineCredentialPrefix)*") `
        "The clean-up question did not name $ziplineDataDir and the $ziplineName sign-ins it deletes."
    Assert (Test-Path -LiteralPath $ziplineDataDir) 'A silent uninstall removed Zipline data without /PURGEDATA.'
    Write-Host "Upgraded a $ziplineName install in $customDir without its programs; the clean-up question named its data."
}
finally {
    if ($trayProcess -and !$trayProcess.HasExited) { Stop-Process -Id $trayProcess.Id -Force }
    if ([InstallerProbe]::HasCredential($credential)) { cmdkey "/delete:$credential" | Out-Null }
    if ([InstallerProbe]::HasCredential($ziplineCredential)) { cmdkey "/delete:$ziplineCredential" | Out-Null }
    Remove-Item -LiteralPath $ziplineDataDir, $customRoot -Recurse -Force -ErrorAction SilentlyContinue
}
