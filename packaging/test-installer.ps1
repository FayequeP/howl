# Installs the app silently for the current user, starts the tray the way
# Windows does at sign-in, checks it is running with its notification icon,
# then uninstalls twice: once keeping user data (the silent default) and once
# with /PURGEDATA, checking that nothing is left behind.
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
$installDir = Join-Path $env:LOCALAPPDATA "Programs\$name"
$cli = Join-Path $installDir $product.CliExe
$tray = Join-Path $installDir $product.TrayExe
$icon = Join-Path $installDir 'app-icon.ico'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) "$name.lnk"
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{$($product.AppGuid)}_is1"
$dataDir = Join-Path $env:LOCALAPPDATA $product.DataDir
$credential = "$($product.CredentialPrefix)installer-test"
$trayName = [IO.Path]::GetFileNameWithoutExtension($product.TrayExe)
$silent = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
New-Item -ItemType Directory -Force -Path $LogDir | Out-Null

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class InstallerProbe {
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string className, string title);
    [DllImport("user32.dll")]
    static extern uint GetWindowThreadProcessId(IntPtr window, out uint processId);
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool CredReadW(string target, int type, int flags, out IntPtr credential);
    [DllImport("advapi32.dll")]
    static extern void CredFree(IntPtr buffer);

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct NOTIFYICONDATAW {
        public int cbSize;
        public IntPtr hWnd;
        public uint uID;
        public uint uFlags;
        public uint uCallbackMessage;
        public IntPtr hIcon;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string szTip;
        public uint dwState;
        public uint dwStateMask;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string szInfo;
        public uint uVersion;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)] public string szInfoTitle;
        public uint dwInfoFlags;
        public Guid guidItem;
        public IntPtr hBalloonIcon;
    }
    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
    static extern bool Shell_NotifyIconW(uint message, ref NOTIFYICONDATAW data);

    public static IntPtr Window(string className, int processId) {
        IntPtr window = IntPtr.Zero;
        while ((window = FindWindowExW(IntPtr.Zero, window, className, null)) != IntPtr.Zero) {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner == processId) return window;
        }
        return IntPtr.Zero;
    }

    // NIM_MODIFY with no flags changes nothing and succeeds only while the
    // shell holds an icon for this window and id.
    public static bool HasNotifyIcon(IntPtr window, uint id) {
        var data = new NOTIFYICONDATAW();
        data.cbSize = Marshal.SizeOf(typeof(NOTIFYICONDATAW));
        data.hWnd = window;
        data.uID = id;
        return Shell_NotifyIconW(1, ref data);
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

function Get-RunValue {
    (Get-ItemProperty -LiteralPath $runKey -ErrorAction SilentlyContinue).$name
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

function Assert-Removed {
    Assert (!(Get-TrayProcess)) 'Uninstall left the tray app running.'
    Assert (!(Test-Path -LiteralPath $installDir)) "Uninstall left the program folder $installDir."
    Assert (!(Test-Path -LiteralPath $shortcut)) "Uninstall left the Start menu entry $shortcut."
    Assert ($null -eq (Get-RunValue)) 'Uninstall left the Start with Windows entry.'
    Assert (!(Test-Path -LiteralPath $uninstallKey)) 'Uninstall left the Windows Apps entry.'
}

Assert (!(Test-Path -LiteralPath $installDir) -and !(Test-Path -LiteralPath $shortcut) -and
    !(Test-Path -LiteralPath $uninstallKey) -and ($null -eq (Get-RunValue)) -and
    !(Test-Path -LiteralPath $dataDir) -and !(Get-Process -Name $trayName -ErrorAction SilentlyContinue)) `
    "The installer test needs a user profile without $name installed, running or holding data."

Install-App 'install.log'
$trayProcess = $null
try {
    foreach ($file in $cli, $tray, $icon) {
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
    Assert ([InstallerProbe]::HasNotifyIcon($window, 1)) 'The tray app is running but has no notification area icon.'
    Write-Host "Tray app running after $SettleSeconds s (process $($trayProcess.Id)) with its window and notification icon."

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
    Write-Host 'Uninstall stopped the tray and removed program files, Start menu entry, Start with Windows and Apps entry; user data kept.'

    Install-App 'reinstall.log'
    Uninstall-App 'uninstall-purge.log' '/PURGEDATA'
    Assert-Removed
    Assert (!(Test-Path -LiteralPath $dataDir)) "Uninstall with /PURGEDATA left $dataDir."
    Assert (![InstallerProbe]::HasCredential($credential)) 'Uninstall with /PURGEDATA left a saved sign-in.'
    Write-Host 'Uninstall with /PURGEDATA removed the voice model, settings and saved sign-ins.'
}
finally {
    if ($trayProcess -and !$trayProcess.HasExited) { Stop-Process -Id $trayProcess.Id -Force }
    if ([InstallerProbe]::HasCredential($credential)) { cmdkey "/delete:$credential" | Out-Null }
}
