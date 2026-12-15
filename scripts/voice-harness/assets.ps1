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

function Get-DefaultWaveInputOpenStatus {
    if (!('ZiplineVoiceHarness.WaveInput' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

namespace ZiplineVoiceHarness {
    public static class WaveInput {
        [StructLayout(LayoutKind.Sequential, Pack = 2)]
        private struct WaveFormat {
            public ushort Tag, Channels;
            public uint SampleRate, BytesPerSecond;
            public ushort BlockAlign, BitsPerSample, ExtraSize;
        }

        [DllImport("winmm.dll")]
        private static extern uint waveInOpen(out IntPtr handle, uint device, ref WaveFormat format,
            IntPtr callback, IntPtr instance, uint flags);

        [DllImport("winmm.dll")]
        private static extern uint waveInClose(IntPtr handle);

        public static uint TryOpenDefault() {
            var format = new WaveFormat {
                Tag = 1, Channels = 1, SampleRate = 16000, BytesPerSecond = 32000,
                BlockAlign = 2, BitsPerSample = 16
            };
            IntPtr handle;
            uint result = waveInOpen(out handle, uint.MaxValue, ref format,
                IntPtr.Zero, IntPtr.Zero, 0);
            if (result == 0 && waveInClose(handle) != 0) {
                throw new InvalidOperationException("Could not close the WinMM input probe.");
            }
            return result;
        }
    }
}
'@
    }
    [ZiplineVoiceHarness.WaveInput]::TryOpenDefault()
}
