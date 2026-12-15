function Get-PinnedFile([string]$Uri, [string]$Path, [string]$Sha256) {
    if (!(Test-Path -LiteralPath $Path)) {
        $partial = "$Path.partial"
        try {
            Invoke-WebRequest -UseBasicParsing -Uri $Uri -OutFile $partial -TimeoutSec 90
            if ((Get-FileHash -LiteralPath $partial -Algorithm SHA256).Hash -ne $Sha256) {
                throw "SHA-256 mismatch for $Uri"
            }
            Move-Item -LiteralPath $partial -Destination $Path
        } finally {
            Remove-Item -LiteralPath $partial -ErrorAction SilentlyContinue
        }
    }
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Sha256) {
        throw "SHA-256 mismatch in cache: $Path"
    }
}

function Import-VoiceAudioDevices([string]$Cache) {
    $module = Join-Path $Cache 'audio-device-cmdlets'
    $archive = "$module.zip"
    Get-PinnedFile 'https://www.powershellgallery.com/api/v2/package/AudioDeviceCmdlets/3.1.0.2' $archive 'f4911b867c01fd6b391c51024131007598a81782a7b9d3ae77d6e266d5780dac'
    if (Get-Module -Name AudioDeviceCmdlets | Where-Object ModuleBase -eq $module) { return }
    Expand-Archive -LiteralPath $archive -DestinationPath $module -Force
    Import-Module (Join-Path $module 'AudioDeviceCmdlets.psd1') -Scope Global
}

function Get-VoiceCable {
    $devices = Get-AudioDevice -List
    $mic = $devices | Where-Object { $_.Type -eq 'Recording' -and $_.Name -eq 'CABLE Output (VB-Audio Virtual Cable)' }
    $speaker = $devices | Where-Object { $_.Type -eq 'Playback' -and $_.Name -eq 'CABLE Input (VB-Audio Virtual Cable)' }
    if (@($mic).Count -eq 1 -and @($speaker).Count -eq 1) {
        @{ Mic = $mic; Speaker = $speaker }
    }
}
