# Checks a Howl installer before it is released: its SHA-256, its version and what Windows
# says about its signature. That is all it does by default; it runs nothing.
#
# With -InstallOnDisposableMachine it also runs packaging/test-installer.ps1, then a clean
# install, an upgrade from -Previous with synthetic settings, a rollback and an uninstall.
# Those steps overwrite and delete Howl's programs, data and saved sign-ins, so they run only
# in Windows Sandbox or on a GitHub-hosted runner. It downloads, signs and publishes nothing.
param(
    # HowlPC-<version>-windows-x64-setup.exe, with its .sha256 file beside it.
    [Parameter(Mandatory)]
    [string] $Installer,
    # What the installer is meant to be. An unsigned beta never counts as a signed candidate.
    [Parameter(Mandatory)]
    [ValidateSet('UnsignedBeta', 'SignedCandidate')]
    [string] $Kind,
    # For a signed candidate: the exact name on the signing certificate.
    [string] $Publisher,
    # The release to upgrade from and roll back to, with its .sha256 file beside it.
    [string] $Previous,
    [switch] $InstallOnDisposableMachine,
    [string] $LogDir = (Join-Path ([IO.Path]::GetTempPath()) 'howl-release-check')
)

$ErrorActionPreference = 'Stop'
$packaging = Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'packaging'
$product = & (Join-Path $packaging 'product.ps1')

function Assert([bool] $condition, [string] $message) {
    if (!$condition) { throw $message }
}

function Get-DisposableMachine {
    if ($env:OS -ne 'Windows_NT') { return }
    if ([Environment]::UserName -eq 'WDAGUtilityAccount') { return 'Windows Sandbox' }
    if ($env:GITHUB_ACTIONS -eq 'true' -and $env:RUNNER_ENVIRONMENT -eq 'github-hosted') { return 'GitHub-hosted runner' }
}

# Copies an installer to the staging folder and checks the copy, so the bytes checked are
# the bytes run.
function Get-CheckedArtifact([string] $path) {
    $file = Split-Path -Leaf $path
    $named = "\A$([regex]::Escape($product.Id))-((\d+\.\d+\.\d+)(-[0-9A-Za-z.-]+)?)-windows-x64-setup\.exe\z"
    if ($file -cnotmatch $named) { throw "$file is not named as a $($product.Name) installer." }
    $version = $Matches[1]
    $core = [version] $Matches[2]
    $prerelease = $Matches[3]
    Assert (Test-Path -LiteralPath "$path.sha256" -PathType Leaf) "$file.sha256 is missing, so $file was not checked."
    $staged = Join-Path $staging $file
    Copy-Item -LiteralPath $path -Destination $staged

    # One line as sha256sum writes it, as packaging/install-howl.ps1 reads it.
    $line = [IO.File]::ReadAllText((Resolve-Path -LiteralPath "$path.sha256").ProviderPath) -replace '\r?\n\z', ''
    if ($line -notmatch '\A([0-9A-Fa-f]{64}) +\*?([^\r\n]+)\z' -or
        ![string]::Equals($Matches[2], $file, [StringComparison]::Ordinal)) {
        throw "$file.sha256 is not a SHA-256 line for $file."
    }
    $expected = $Matches[1]
    $actual = (Get-FileHash -LiteralPath $staged -Algorithm SHA256).Hash
    Assert ($actual -eq $expected) "The SHA-256 of $file is $actual, but $file.sha256 says $expected."

    $signature = Get-AuthenticodeSignature -LiteralPath $staged
    $signer = $null
    if ($signature.SignerCertificate) { $signer = $signature.SignerCertificate.GetNameInfo('SimpleName', $false) }
    [pscustomobject]@{
        file = $file
        version = $version
        core = $core
        prerelease = [bool] $prerelease
        sha256 = $actual.ToLowerInvariant()
        signature = [string] $signature.Status
        publisher = $signer
        timestamped = [bool] $signature.TimeStamperCertificate
        path = $staged
    }
}

function Assert-Signature($artifact) {
    $found = "$($artifact.file) has signature status $($artifact.signature), publisher '$($artifact.publisher)'"
    if ($Kind -eq 'UnsignedBeta') {
        Assert ($artifact.signature -eq 'NotSigned') "$found; an unsigned beta must be NotSigned."
        return
    }
    Assert ($artifact.signature -eq 'Valid') "$found; a signed candidate must be Valid."
    Assert ([string]::Equals($artifact.publisher, $Publisher, [StringComparison]::Ordinal)) "$found; the signature must be by '$Publisher'."
    Assert $artifact.timestamped "$found, but the signature has no timestamp, so it expires with the certificate."
}

function Invoke-Silently([string] $path, [string] $log, [string[]] $extra = @()) {
    $arguments = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART') + $extra + "/LOG=`"$(Join-Path $LogDir $log)`""
    $run = Start-Process -FilePath $path -ArgumentList $arguments -Wait -PassThru
    Assert ($run.ExitCode -eq 0) "$(Split-Path -Leaf $path) failed with exit code $($run.ExitCode); see $log."
}

# Installs over whatever is there and returns the installed program files with their
# hashes. Only Setup's own uninstaller and its data, which differ on every install, are left out.
function Install-Release($artifact, [string] $log) {
    Invoke-Silently $artifact.path $log
    Assert (!(Get-Process -Name $trayName -ErrorAction SilentlyContinue)) 'Setup left the old tray running.'
    $shown = (Get-ItemProperty -LiteralPath $uninstallKey).DisplayVersion
    Assert ($shown -eq $artifact.version) "Windows Apps shows version $shown, not $($artifact.version)."
    & (Join-Path $installDir $product.CliExe) --help | Out-Null
    Assert ($LASTEXITCODE -eq 0) "The installed $($product.CliExe) $($artifact.version) does not run."
    Get-ChildItem -LiteralPath $installDir -Recurse -File -Force |
        Where-Object { $_.FullName.Substring($installDir.Length) -notmatch '\A[\\/]unins000\.(exe|dat|msg)\z' } |
        ForEach-Object { "$($_.FullName.Substring($installDir.Length)) $((Get-FileHash -LiteralPath $_.FullName).Hash)" }
}

# Leaves the tray running, so the next Setup or uninstall has to close it.
function Start-Tray {
    $process = Start-Process -FilePath (Join-Path $installDir $product.TrayExe) -WorkingDirectory $installDir -PassThru
    Start-Sleep -Seconds 5
    Assert (!$process.HasExited) "The tray exited with code $($process.ExitCode)."
    # packaging/test-installer.ps1 defined InstallerProbe in this process.
    Assert ([InstallerProbe]::Window($product.TrayWindowClass, $process.Id) -ne [IntPtr]::Zero) 'The tray has no command window.'
    $dialogs = @([InstallerProbe]::Windows($process.Id) -like '#32770|*')
    Assert ($dialogs.Count -eq 0) "The tray is showing a dialog: $dialogs"
}

# Compares bytes: Howl cannot read the same text in another encoding.
function Assert-Settings([string] $after) {
    foreach ($file in $settings.Keys) {
        $path = Join-Path $dataDir $file
        Assert ((Test-Path -LiteralPath $path) -and (Get-FileHash -LiteralPath $path).Hash -eq $seeded[$file]) "$file changed after $after."
    }
}

function Assert-SamePrograms($expected, $actual, [string] $after) {
    $difference = @(Compare-Object @($expected) @($actual) | ForEach-Object { "$($_.SideIndicator) $($_.InputObject)" })
    Assert ($difference.Count -eq 0) "Program files after $after differ from a clean install: $($difference -join '; ')"
}

function Uninstall-Release([string] $log, [string[]] $extra = @()) {
    $uninstaller = (Get-ItemProperty -LiteralPath $uninstallKey).UninstallString.Trim('"')
    Invoke-Silently $uninstaller $log $extra
    # The uninstaller finishes from a copy of itself in %TEMP%.
    $deadline = (Get-Date).AddSeconds(30)
    while ((Test-Path -LiteralPath $installDir) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 250 }
    Assert (!(Get-Process -Name $trayName -ErrorAction SilentlyContinue)) 'Uninstall left the tray running.'
    foreach ($path in $installDir, $uninstallKey, $shortcut) {
        Assert (!(Test-Path -LiteralPath $path)) "Uninstall left $path."
    }
    Assert ($null -eq (Get-ItemProperty -LiteralPath $runKey).($product.Id)) 'Uninstall left the Start with Windows entry.'
}

Assert ($Kind -ne 'SignedCandidate' -or $Publisher) 'A signed candidate needs -Publisher, the name its certificate must carry.'
$machine = $null
if ($InstallOnDisposableMachine) {
    $machine = Get-DisposableMachine
    Assert ([bool] $machine) ('Refusing to install: this is neither Windows Sandbox nor a GitHub-hosted runner, and these ' +
        "steps overwrite and delete $($product.Name), its data and its saved sign-ins.")
    Assert ([bool] $Previous) 'Installing needs -Previous, the release to upgrade from and roll back to.'
}

$steps = [ordered]@{
    artifacts = 'not run'; packageTest = 'not run'; cleanInstall = 'not run'
    upgrade = 'not run'; rollback = 'not run'; uninstall = 'not run'
}
$report = [ordered]@{ kind = $Kind; installedOn = $machine; artifacts = @(); steps = $steps; signedCandidateRehearsed = $false }
$LogDir = (New-Item -ItemType Directory -Force -Path $LogDir).FullName
$staging = Join-Path ([IO.Path]::GetTempPath()) "howl-release-check-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $staging | Out-Null
try {
    # Each step reads failed until its last line.
    $steps.artifacts = 'failed'
    $candidate = Get-CheckedArtifact $Installer
    $report.artifacts += $candidate | Select-Object -Property * -ExcludeProperty core, prerelease, path
    Assert-Signature $candidate
    if ($Previous) {
        $older = Get-CheckedArtifact $Previous
        $report.artifacts += $older | Select-Object -Property * -ExcludeProperty core, prerelease, path
        # Two pre-releases of one version are refused rather than ordered.
        Assert ($older.core -lt $candidate.core -or
            ($older.core -eq $candidate.core -and $older.prerelease -and !$candidate.prerelease)) `
            "$($older.file) is not older than $($candidate.file), or both are pre-releases of one version."
        Assert ($older.signature -in 'NotSigned', 'Valid') "$($older.file) has signature status $($older.signature)."
    }
    $steps.artifacts = 'passed'

    if ($machine) {
        # First, because it refuses an account that already holds Howl or Zipline.
        $steps.packageTest = 'failed'
        & (Join-Path $packaging 'test-installer.ps1') -Installer $candidate.path -Version $candidate.version -LogDir $LogDir
        $steps.packageTest = 'passed'

        $installDir = Join-Path $env:LOCALAPPDATA "Programs\$($product.Id)"
        $dataDir = Join-Path $env:LOCALAPPDATA $product.DataDir
        $shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) "$($product.Name).lnk"
        $runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
        $uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{$($product.AppGuid)}_is1"
        $trayName = [IO.Path]::GetFileNameWithoutExtension($product.TrayExe)
        # Synthetic, in the formats the app writes. The model server is on this PC and does not exist.
        $settings = [ordered]@{
            'models.json' = "{`n  `"provider`": `"local`",`n  `"url`": `"http://127.0.0.1:9/v1`",`n  `"model`": `"release-check`"`n}"
            'first-run-complete' = "v1`n"
            'notes.json' = '{"about":"Release check","apps":{"notepad.exe":"Synthetic note"}}'
            'skills.txt' = "howlpc-skills 2`ntask`trelease check`nhome`tname`texample`texample`tnone`t`ncontrol`troutine`tedit`tName`tset`tAda`n"
        }

        $steps.cleanInstall = 'failed'
        $candidatePrograms = Install-Release $candidate 'check-clean.log'
        Uninstall-Release 'check-clean-uninstall.log' '/PURGEDATA'
        $steps.cleanInstall = 'passed'

        $steps.upgrade = 'failed'
        $olderPrograms = Install-Release $older 'check-previous.log'
        New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
        $seeded = @{}
        foreach ($file in $settings.Keys) {
            $path = Join-Path $dataDir $file
            [IO.File]::WriteAllText($path, $settings[$file])
            $seeded[$file] = (Get-FileHash -LiteralPath $path).Hash
        }
        Start-Tray
        Assert-SamePrograms $candidatePrograms (Install-Release $candidate 'check-upgrade.log') 'the upgrade'
        Start-Tray
        Assert-Settings 'the upgrade'
        $steps.upgrade = 'passed'

        $steps.rollback = 'failed'
        Assert-SamePrograms $olderPrograms (Install-Release $older 'check-rollback.log') 'the rollback'
        Start-Tray
        Assert-Settings 'the rollback'
        $steps.rollback = 'passed'

        $steps.uninstall = 'failed'
        Uninstall-Release 'check-uninstall-keep.log'
        Assert-Settings 'an uninstall that keeps data'
        Install-Release $candidate 'check-reinstall.log' | Out-Null
        Uninstall-Release 'check-uninstall-purge.log' '/PURGEDATA'
        Assert (!(Test-Path -LiteralPath $dataDir)) "Uninstall with /PURGEDATA left $dataDir."
        $steps.uninstall = 'passed'

        $report.signedCandidateRehearsed = $Kind -eq 'SignedCandidate'
    }
}
finally {
    $report | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $LogDir 'report.json')
    Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
}
$scope = if ($machine) { "installed, upgraded, rolled back and uninstalled on a $machine" } else { 'artifacts only, nothing was installed' }
$label = if ($Kind -eq 'UnsignedBeta') { 'unsigned beta, not a signed candidate' } else { "signed by $Publisher" }
Write-Host "Passed for $($candidate.file) ($label): $scope. Report: $(Join-Path $LogDir 'report.json')"
