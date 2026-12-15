# Reports whether sound played on this machine reaches Zipline's microphone.
# It recognizes no speech: "available" only means run.ps1 can be expected to capture audio.
param([string]$ReportPath = "$PSScriptRoot/../../target/voice-probe.json")

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
. "$PSScriptRoot/assets.ps1"
$repo = (Resolve-Path -LiteralPath "$PSScriptRoot/../..").Path
$cache = [IO.Directory]::CreateDirectory("$repo/target/voice-assets").FullName
$report = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ReportPath)
if (Test-Path -LiteralPath $report) { Remove-Item -LiteralPath $report }

$previousProbe = $env:ZIPLINE_VOICE_PROBE
Push-Location -LiteralPath $repo
try {
    & "$PSScriptRoot/install-cable.ps1" -AllowUnavailable
    Import-VoiceAudioDevices $cache
    $cable = Get-VoiceCable
    if (!$cable) {
        @{
            schema_version = 1; capture = 'unavailable'
            reason = 'The unique active VB-CABLE playback and recording endpoints are not available.'
        } | ConvertTo-Json | Set-Content -LiteralPath $report -Encoding Ascii
        return
    }
    $test = @('test', '--locked', '-j', '2', '--release', '--test', 'voice_harness')
    & cargo @test --no-run
    if ($LASTEXITCODE -ne 0) { throw "Could not build the capture probe: exit $LASTEXITCODE" }

    $previousMic = Get-AudioDevice -Recording
    $previousSpeaker = Get-AudioDevice -Playback
    try {
        Set-AudioDevice -ID $cable.Mic.ID -DefaultOnly | Out-Null
        Set-AudioDevice -ID $cable.Speaker.ID -DefaultOnly | Out-Null
        if ((Get-AudioDevice -Recording).ID -ne $cable.Mic.ID -or (Get-AudioDevice -Playback).ID -ne $cable.Speaker.ID) {
            throw 'Windows did not select VB-CABLE as the default capture and playback endpoints.'
        }
        $env:ZIPLINE_VOICE_PROBE = $report
        & cargo @test default_microphone_hears_default_playback -- --ignored --nocapture
        if ($LASTEXITCODE -ne 0) { throw "The capture probe exited with code $LASTEXITCODE" }
    } finally {
        try {
            Set-AudioDevice -ID $previousMic.ID -DefaultOnly | Out-Null
        } finally {
            Set-AudioDevice -ID $previousSpeaker.ID -DefaultOnly | Out-Null
        }
    }
} finally {
    [Environment]::SetEnvironmentVariable('ZIPLINE_VOICE_PROBE', $previousProbe, 'Process')
    Pop-Location
}
