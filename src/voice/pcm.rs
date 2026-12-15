//! Platform-independent PCM format parsing and streaming conversion to 16 kHz mono i16.

use super::SAMPLE_RATE;

pub const WAVE_FORMAT_PCM_TAG: u16 = 1;
pub const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
pub const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;

/// `KSDATAFORMAT_SUBTYPE_PCM` (`00000001-0000-0010-8000-00aa00389b71`) in little-endian memory order.
pub const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` (`00000003-0000-0010-8000-00aa00389b71`) in little-endian memory order.
pub const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleEncoding {
    I16,
    I24,
    I32,
    F32,
}

impl SampleEncoding {
    pub fn bytes_per_sample(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::I24 => 3,
            Self::I32 | Self::F32 => 4,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::I16 => "i16",
            Self::I24 => "i24",
            Self::I32 => "i32",
            Self::F32 => "f32",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub encoding: SampleEncoding,
    pub block_align: usize,
}

impl AudioFormat {
    pub const TARGET_16K_MONO_I16: Self = Self {
        sample_rate: SAMPLE_RATE,
        channels: 1,
        encoding: SampleEncoding::I16,
        block_align: 2,
    };

    pub fn is_target_16k_mono_i16(self) -> bool {
        self == Self::TARGET_16K_MONO_I16
    }

    pub fn describe(self) -> String {
        format!(
            "{}Hz {}ch {}",
            self.sample_rate,
            self.channels,
            self.encoding.label()
        )
    }
}

/// Parse a Windows `WAVEFORMATEX` / `WAVEFORMATEXTENSIBLE` header into a supported [`AudioFormat`].
pub fn parse_wave_format(
    format_tag: u16,
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    block_align: u16,
    sub_format: Option<[u8; 16]>,
) -> Option<AudioFormat> {
    if channels == 0 || sample_rate == 0 {
        return None;
    }
    let encoding = match format_tag {
        WAVE_FORMAT_PCM_TAG => pcm_encoding(bits_per_sample)?,
        WAVE_FORMAT_IEEE_FLOAT_TAG if bits_per_sample == 32 => SampleEncoding::F32,
        WAVE_FORMAT_EXTENSIBLE_TAG => match sub_format? {
            guid if guid == KSDATAFORMAT_SUBTYPE_PCM => pcm_encoding(bits_per_sample)?,
            guid if guid == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits_per_sample == 32 => {
                SampleEncoding::F32
            }
            _ => return None,
        },
        _ => return None,
    };
    let min_block_align = usize::from(channels).checked_mul(encoding.bytes_per_sample())?;
    let block_align = usize::from(block_align);
    if block_align < min_block_align {
        return None;
    }
    Some(AudioFormat {
        sample_rate,
        channels,
        encoding,
        block_align,
    })
}

fn pcm_encoding(bits_per_sample: u16) -> Option<SampleEncoding> {
    match bits_per_sample {
        16 => Some(SampleEncoding::I16),
        24 => Some(SampleEncoding::I24),
        32 => Some(SampleEncoding::I32),
        _ => None,
    }
}

/// Second-order IIR biquad section (Direct Form II Transposed) used for
/// anti-aliasing low-pass filtering prior to decimation.
#[derive(Clone, Copy, Debug)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn lowpass(sample_rate: f64, cutoff_hz: f64, q: f64) -> Self {
        let k = (std::f64::consts::PI * cutoff_hz / sample_rate).tan();
        let k2 = k * k;
        let norm = 1.0 / (1.0 + k / q + k2);
        let b0 = k2 * norm;
        Self {
            b0,
            b1: 2.0 * b0,
            b2: b0,
            a1: 2.0 * (k2 - 1.0) * norm,
            a2: (1.0 - k / q + k2) * norm,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let x = f64::from(input);
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y as f32
    }
}

/// Streaming downmixer, anti-aliasing low-pass filter, and linear resampler
/// from an arbitrary [`AudioFormat`] to mono signed 16-bit PCM at `target_rate` Hz.
pub struct PcmResampler {
    format: AudioFormat,
    target_rate: u32,
    step: f64,
    pos: f64,
    prev: Option<f32>,
    lowpass: Option<[Biquad; 2]>,
}

impl PcmResampler {
    pub fn new(format: AudioFormat, target_rate: u32) -> Self {
        let target_rate = target_rate.max(1);
        let step = f64::from(format.sample_rate) / f64::from(target_rate);
        let lowpass = if format.sample_rate > target_rate {
            // 4th-order Butterworth low-pass at 0.4375 * target_rate (7.0 kHz for 16 kHz)
            // keeps speech (0-4 kHz) flat while attenuating frequencies above Nyquist (8 kHz)
            // before decimation.
            let fs = f64::from(format.sample_rate);
            let fc = (0.4375 * f64::from(target_rate)).min(0.45 * fs);
            Some([
                Biquad::lowpass(fs, fc, 0.541_196_100_146_197),
                Biquad::lowpass(fs, fc, 1.306_562_964_876_376_6),
            ])
        } else {
            None
        };
        Self {
            format,
            target_rate,
            step,
            pos: 0.0,
            prev: None,
            lowpass,
        }
    }

    pub fn format(&self) -> AudioFormat {
        self.format
    }

    /// Convert raw interleaved frames from `bytes` into mono 16-bit PCM at `target_rate`.
    pub fn convert_bytes(&mut self, bytes: &[u8]) -> Vec<i16> {
        if bytes.is_empty() || self.format.block_align == 0 {
            return Vec::new();
        }
        if self.format.sample_rate == self.target_rate
            && self.format.channels == 1
            && self.format.encoding == SampleEncoding::I16
            && self.format.block_align == 2
        {
            return bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&pair| i16::from_le_bytes(pair))
                .collect();
        }
        let mut mono: Vec<f32> = bytes
            .chunks_exact(self.format.block_align)
            .map(|frame| decode_frame_mono(frame, self.format))
            .collect();
        self.resample_mono(&mut mono)
    }

    /// Emit silence corresponding to `frames` input frames at `self.format.sample_rate`.
    pub fn push_silence(&mut self, frames: usize) -> Vec<i16> {
        if frames == 0 {
            return Vec::new();
        }
        if self.format.sample_rate == self.target_rate {
            self.prev = Some(0.0);
            return vec![0; frames];
        }
        let mut mono = vec![0.0f32; frames];
        self.resample_mono(&mut mono)
    }

    fn resample_mono(&mut self, samples: &mut [f32]) -> Vec<i16> {
        if samples.is_empty() {
            return Vec::new();
        }
        if self.format.sample_rate == self.target_rate {
            self.prev = samples.last().copied();
            return samples.iter().copied().map(f32_to_i16).collect();
        }
        if let Some([stage1, stage2]) = self.lowpass.as_mut() {
            for sample in samples.iter_mut() {
                let s = stage1.process(*sample);
                *sample = stage2.process(s);
            }
        }
        let n = samples.len();
        let estimated = ((n as f64) / self.step).ceil() as usize + 2;
        let mut out = Vec::with_capacity(estimated);
        while self.pos < n as f64 {
            let value = if self.pos < 0.0 {
                let t = (self.pos + 1.0) as f32;
                let a = self.prev.unwrap_or(samples[0]);
                let b = samples[0];
                a + (b - a) * t
            } else {
                let i = self.pos as usize;
                if i + 1 >= n {
                    break;
                }
                let t = (self.pos - i as f64) as f32;
                let a = samples[i];
                let b = samples[i + 1];
                a + (b - a) * t
            };
            out.push(f32_to_i16(value));
            self.pos += self.step;
        }
        self.prev = Some(samples[n - 1]);
        self.pos -= n as f64;
        out
    }
}

fn decode_frame_mono(frame: &[u8], format: AudioFormat) -> f32 {
    let bps = format.encoding.bytes_per_sample();
    let channels = usize::from(format.channels);
    let mut sum = 0.0f32;
    for ch in 0..channels {
        let start = ch * bps;
        let sample = match format.encoding {
            SampleEncoding::I16 => {
                let raw = i16::from_le_bytes([frame[start], frame[start + 1]]);
                f32::from(raw) / 32768.0
            }
            SampleEncoding::I24 => {
                let raw =
                    i32::from_le_bytes([0, frame[start], frame[start + 1], frame[start + 2]]) >> 8;
                (raw as f32) / 8_388_608.0
            }
            SampleEncoding::I32 => {
                let raw = i32::from_le_bytes([
                    frame[start],
                    frame[start + 1],
                    frame[start + 2],
                    frame[start + 3],
                ]);
                (raw as f64 / 2_147_483_648.0) as f32
            }
            SampleEncoding::F32 => {
                let raw = f32::from_le_bytes([
                    frame[start],
                    frame[start + 1],
                    frame[start + 2],
                    frame[start + 3],
                ]);
                if raw.is_finite() { raw } else { 0.0 }
            }
        };
        sum += sample;
    }
    (sum / channels as f32).clamp(-1.0, 1.0)
}

fn f32_to_i16(sample: f32) -> i16 {
    let clamped = if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    (clamped * 32767.0).round() as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_extensible_wave_formats() {
        let pcm16 = parse_wave_format(WAVE_FORMAT_PCM_TAG, 1, 16_000, 16, 2, None).unwrap();
        assert!(pcm16.is_target_16k_mono_i16());
        assert_eq!(pcm16.describe(), "16000Hz 1ch i16");

        let rdp_mix = parse_wave_format(
            WAVE_FORMAT_EXTENSIBLE_TAG,
            2,
            44_100,
            32,
            8,
            Some(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT),
        )
        .unwrap();
        assert_eq!(rdp_mix.sample_rate, 44_100);
        assert_eq!(rdp_mix.channels, 2);
        assert_eq!(rdp_mix.encoding, SampleEncoding::F32);
        assert_eq!(rdp_mix.describe(), "44100Hz 2ch f32");

        let pcm24 = parse_wave_format(
            WAVE_FORMAT_EXTENSIBLE_TAG,
            2,
            48_000,
            24,
            6,
            Some(KSDATAFORMAT_SUBTYPE_PCM),
        )
        .unwrap();
        assert_eq!(pcm24.encoding, SampleEncoding::I24);

        // Reject invalid channels, sample rate, block align, or unknown subformat.
        assert_eq!(
            parse_wave_format(WAVE_FORMAT_PCM_TAG, 0, 16_000, 16, 2, None),
            None
        );
        assert_eq!(
            parse_wave_format(WAVE_FORMAT_PCM_TAG, 1, 0, 16, 2, None),
            None
        );
        assert_eq!(
            parse_wave_format(WAVE_FORMAT_PCM_TAG, 2, 48_000, 16, 2, None),
            None
        );
        assert_eq!(
            parse_wave_format(WAVE_FORMAT_EXTENSIBLE_TAG, 2, 48_000, 32, 8, Some([0; 16])),
            None
        );
    }

    #[test]
    fn resamples_48khz_stereo_float_rdp_stream_to_16khz_mono_i16() {
        let format = parse_wave_format(
            WAVE_FORMAT_EXTENSIBLE_TAG,
            2,
            48_000,
            32,
            8,
            Some(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT),
        )
        .unwrap();
        let mut resampler = PcmResampler::new(format, SAMPLE_RATE);

        // 100 ms of a 1 kHz sine wave at 48 kHz stereo (4800 frames), delivered in 10 ms packets.
        let mut out = Vec::new();
        for packet in 0..10 {
            let mut bytes = Vec::with_capacity(480 * 8);
            for i in 0..480 {
                let sample_idx = packet * 480 + i;
                let t = sample_idx as f32 / 48_000.0;
                let val = (2.0 * std::f32::consts::PI * 1000.0 * t).sin() * 0.5;
                bytes.extend_from_slice(&val.to_le_bytes());
                bytes.extend_from_slice(&val.to_le_bytes());
            }
            out.extend(resampler.convert_bytes(&bytes));
        }

        // 100 ms at 16 kHz = 1600 samples.
        assert_eq!(out.len(), 1600);
        let peak = out.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        assert!(
            (15_000..=17_000).contains(&peak),
            "expected ~16383 peak, got {peak}"
        );
    }

    #[test]
    fn resamples_44100hz_stereo_float_without_drift_across_packets() {
        let format = parse_wave_format(
            WAVE_FORMAT_EXTENSIBLE_TAG,
            2,
            44_100,
            32,
            8,
            Some(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT),
        )
        .unwrap();
        let mut resampler = PcmResampler::new(format, SAMPLE_RATE);

        // 1 second at 44.1 kHz delivered in 70 ms RDP-style bursts (3087 frames each, 10 bursts = 0.7s).
        let mut total_out = 0usize;
        for burst in 0..10 {
            let mut bytes = Vec::with_capacity(3087 * 8);
            for _ in 0..3087 {
                let left = 0.5f32;
                let right = 0.0f32;
                bytes.extend_from_slice(&left.to_le_bytes());
                bytes.extend_from_slice(&right.to_le_bytes());
            }
            let chunk = resampler.convert_bytes(&bytes);
            // Skip the initial low-pass step response (~16 output samples / 1 ms) on the first burst.
            let steady = if burst == 0 { &chunk[16..] } else { &chunk[..] };
            assert!(steady.iter().all(|&s| (s - 8192).abs() <= 2));
            total_out += chunk.len();
        }
        // 0.7s at 16 kHz = 11200 samples (±1 sample for boundary interpolation).
        assert!((11_198..=11_201).contains(&total_out), "got {total_out}");
    }

    #[test]
    fn attenuates_high_frequency_aliasing_when_downsampling_from_48khz() {
        let format = parse_wave_format(
            WAVE_FORMAT_EXTENSIBLE_TAG,
            1,
            48_000,
            32,
            4,
            Some(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT),
        )
        .unwrap();
        let mut resampler = PcmResampler::new(format, SAMPLE_RATE);

        // 100 ms of a 15 kHz tone (above 8 kHz Nyquist; without anti-aliasing it folds
        // directly to a full-amplitude 1 kHz tone in the 16 kHz speech band).
        let mut bytes = Vec::with_capacity(4800 * 4);
        for i in 0..4800 {
            let t = i as f32 / 48_000.0;
            let val = (2.0 * std::f32::consts::PI * 15_000.0 * t).sin() * 0.8;
            bytes.extend_from_slice(&val.to_le_bytes());
        }
        let out = resampler.convert_bytes(&bytes);
        // Check steady-state output after the first 2 ms (32 samples) of filter transient.
        let steady_peak = out[32..]
            .iter()
            .map(|s| s.unsigned_abs())
            .max()
            .unwrap_or(0);
        // Input amplitude 0.8 corresponds to ~26214; expect strong attenuation (< 1000, >28 dB).
        assert!(
            steady_peak < 1000,
            "expected >28 dB attenuation of 15 kHz alias, got peak {steady_peak}"
        );
    }

    #[test]
    fn handles_silence_and_fast_path_16k_mono_i16() {
        let mut fast = PcmResampler::new(AudioFormat::TARGET_16K_MONO_I16, SAMPLE_RATE);
        let input: Vec<i16> = vec![-1234, 0, 5678, i16::MAX];
        let bytes: Vec<u8> = input.iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(fast.convert_bytes(&bytes), input);
        assert_eq!(fast.push_silence(4), vec![0, 0, 0, 0]);

        let fmt48 = AudioFormat {
            sample_rate: 48_000,
            channels: 2,
            encoding: SampleEncoding::F32,
            block_align: 8,
        };
        let mut r48 = PcmResampler::new(fmt48, SAMPLE_RATE);
        let silent = r48.push_silence(480);
        assert_eq!(silent.len(), 160);
        assert!(silent.iter().all(|&s| s == 0));
    }
}
