# Run separately from Zipline installation, in an elevated Windows PowerShell.
param([switch]$AllowUnavailable)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
. "$PSScriptRoot/assets.ps1"
$cache = [IO.Directory]::CreateDirectory("$PSScriptRoot/../../target/voice-assets").FullName
Import-VoiceAudioDevices $cache
try {
    foreach ($service in 'AudioEndpointBuilder', 'Audiosrv') {
        $audioService = Get-Service $service
        if ($audioService.Status -eq 'Running') { continue }
        $wasDisabled = $audioService.StartType -eq 'Disabled'
        if ($wasDisabled) { Set-Service $service -StartupType Manual }
        try {
            Start-Service $service
        } finally {
            if ($wasDisabled) { Set-Service $service -StartupType Disabled }
        }
    }
} catch {
    if (!$AllowUnavailable) { throw }
    Write-Warning "Windows audio services unavailable: $_"
    return
}
if (Get-VoiceCable) { return }

$archive = Join-Path $cache 'cable.zip'
$directory = Join-Path $cache 'cable'
Get-PinnedFile 'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip' $archive 'bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90'
Expand-Archive -LiteralPath $archive -DestinationPath $directory -Force
$setup = Join-Path $directory 'VBCABLE_Setup_x64.exe'
if ((Get-AuthenticodeSignature -LiteralPath $setup).Status -ne 'Valid') {
    throw 'The vendor installer Authenticode signature is not valid.'
}
$process = Start-Process -FilePath $setup -WorkingDirectory $directory -ArgumentList '-i', '-h' -PassThru
if (!$process.WaitForExit(45000)) {
    $process.Kill()
    Write-Warning 'VB-CABLE installer timed out.'
} elseif ($process.ExitCode -ne 0) {
    Write-Warning "VB-CABLE installer exited with code $($process.ExitCode)."
}
for ($attempt = 0; $attempt -lt 10; $attempt++) {
    if (Get-VoiceCable) { return }
    Start-Sleep -Seconds 1
}
$reason = 'VB-CABLE endpoints were not activated. The vendor installer may need a reboot.'
if (!$AllowUnavailable) { throw $reason }
Write-Warning $reason
