use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use super::{PcmCapture, SAMPLE_RATE, contract::VoiceUnavailable, streaming::MAX_SECONDS};

pub(crate) const PCM_CHUNK_SAMPLES: usize = SAMPLE_RATE as usize / 10;
const MAX_PCM_BYTES: u64 = SAMPLE_RATE as u64 * MAX_SECONDS * 2;
const PCM_FORMAT: &str =
    "expected up to 30 s of 16 kHz mono signed 16-bit little-endian PCM (raw or WAV)";
const WAV_FORMAT: &str = "expected RIFF/WAV with 16 kHz mono 16-bit PCM";
const PCM_SUBFORMAT: [u8; 16] = [
    1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71,
];

pub(crate) fn read_pcm(path: &Path) -> io::Result<Vec<i16>> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    read_audio(
        &mut BufReader::new(file),
        len,
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wav")),
    )
}

fn read_audio(
    reader: &mut (impl BufRead + Seek),
    len: u64,
    wav_extension: bool,
) -> io::Result<Vec<i16>> {
    let magic = reader.fill_buf()?.get(..4);
    let size = if wav_extension || matches!(magic, Some(b"RIFF" | b"RIFX" | b"RF64")) {
        let (offset, size) = wav_data(reader, len)?;
        reader.seek(SeekFrom::Start(offset))?;
        size
    } else {
        len
    };
    if size == 0 || size > MAX_PCM_BYTES || !size.is_multiple_of(2) {
        return Err(invalid(PCM_FORMAT));
    }
    let mut bytes = Vec::new();
    reader.take(size).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != size {
        return Err(invalid(PCM_FORMAT));
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect())
}

fn wav_data(reader: &mut (impl Read + Seek), len: u64) -> io::Result<(u64, u64)> {
    let malformed = || invalid("malformed RIFF/WAV header or chunks");
    let mut header = [0; 12];
    if len < header.len() as u64 {
        return Err(malformed());
    }
    reader.read_exact(&mut header)?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return Err(invalid(WAV_FORMAT));
    }
    let end = 8 + u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap()));
    if end < 12 || end > len {
        return Err(malformed());
    }
    let mut offset = 12;
    let mut format = false;
    let mut data = None;
    while offset < end {
        if end - offset < 8 {
            return Err(malformed());
        }
        reader.seek(SeekFrom::Start(offset))?;
        let mut chunk = [0; 8];
        reader.read_exact(&mut chunk)?;
        let size = u64::from(u32::from_le_bytes(chunk[4..].try_into().unwrap()));
        let start = offset + 8;
        offset = start + size + size % 2;
        if offset > end {
            return Err(malformed());
        }
        match &chunk[..4] {
            b"fmt " if !format && size >= 16 => {
                let mut fields = [0; 16];
                reader.read_exact(&mut fields)?;
                let word = |i| u16::from_le_bytes([fields[i], fields[i + 1]]);
                let dword = |i| u32::from_le_bytes(fields[i..i + 4].try_into().unwrap());
                if word(2) != 1
                    || dword(4) != SAMPLE_RATE
                    || dword(8) != SAMPLE_RATE * 2
                    || word(12) != 2
                    || word(14) != 16
                {
                    return Err(invalid(WAV_FORMAT));
                }
                match word(0) {
                    1 => {}
                    0xfffe if size >= 40 => {
                        let mut extension = [0; 24];
                        reader.read_exact(&mut extension)?;
                        let extension_size =
                            u64::from(u16::from_le_bytes([extension[0], extension[1]]));
                        if extension_size < 22 || 18 + extension_size > size {
                            return Err(malformed());
                        }
                        if !matches!(u16::from_le_bytes([extension[2], extension[3]]), 0 | 16)
                            || extension[8..] != PCM_SUBFORMAT
                        {
                            return Err(invalid(WAV_FORMAT));
                        }
                    }
                    0xfffe => return Err(malformed()),
                    _ => return Err(invalid(WAV_FORMAT)),
                }
                format = true;
            }
            b"data" if data.is_none() => data = Some((start, size)),
            b"fmt " | b"data" => return Err(malformed()),
            _ => {}
        }
    }
    data.filter(|_| format).ok_or_else(malformed)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(crate) struct PcmReplay<'a> {
    pcm: &'a [i16],
    offset: usize,
}

impl<'a> PcmReplay<'a> {
    pub(crate) fn new(pcm: &'a [i16]) -> Self {
        Self { pcm, offset: 0 }
    }
}

impl PcmCapture for PcmReplay<'_> {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        self.offset = 0;
        Ok(())
    }

    fn read(&mut self) -> Result<Option<Vec<i16>>, VoiceUnavailable> {
        let end = (self.offset + PCM_CHUNK_SAMPLES).min(self.pcm.len());
        let chunk = &self.pcm[self.offset..end];
        self.offset = end;
        Ok((!chunk.is_empty()).then(|| chunk.to_vec()))
    }

    fn stop(&mut self) -> Result<(), VoiceUnavailable> {
        Ok(())
    }

    fn discard(&mut self) {}
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{MAX_PCM_BYTES, PCM_FORMAT, WAV_FORMAT, read_audio};

    fn decode(bytes: &[u8], wav_extension: bool) -> std::io::Result<Vec<i16>> {
        read_audio(&mut Cursor::new(bytes), bytes.len() as u64, wav_extension)
    }

    fn wav(samples: &[u8]) -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WAVEJUNK\x01\0\0\0a\0fmt \x10\0\0\0".to_vec();
        bytes.extend(b"\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data");
        bytes.extend((samples.len() as u32).to_le_bytes());
        bytes.extend(samples);
        if !samples.len().is_multiple_of(2) {
            bytes.push(0);
        }
        let size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        bytes
    }

    #[test]
    fn voice_file_reads_raw_and_wav_with_padded_metadata() {
        let samples = [0, 128, 0, 0, 255, 127];
        assert_eq!(decode(&samples, false).unwrap(), [-32768, 0, 32767]);
        assert_eq!(decode(&wav(&samples), true).unwrap(), [-32768, 0, 32767]);
        assert_eq!(decode(&wav(&samples), false).unwrap(), [-32768, 0, 32767]);
        assert_eq!(decode(&[1, 0], false).unwrap(), [1]);
    }

    #[test]
    fn voice_file_rejects_unsupported_wave_formats() {
        let initial = wav(&[1, 0]);
        for (field, value) in [(30, 3), (32, 2), (34, 0), (44, 8)] {
            let mut bytes = initial.clone();
            bytes[field] = value;
            assert_eq!(decode(&bytes, true).unwrap_err().to_string(), WAV_FORMAT);
        }
        assert_eq!(decode(&[0; 12], true).unwrap_err().to_string(), WAV_FORMAT);
    }

    #[test]
    fn voice_file_accepts_extensible_pcm_with_sixteen_or_unspecified_valid_bits() {
        let mut bytes = wav(&[0, 128, 255, 127]);
        let fmt = 30;
        let extension = fmt + 16;
        bytes[fmt - 4..fmt].copy_from_slice(&40u32.to_le_bytes());
        bytes[fmt..fmt + 2].copy_from_slice(&0xfffeu16.to_le_bytes());
        bytes.splice(
            extension..extension,
            [
                22, 0, 16, 0, 4, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38,
                0x9b, 0x71,
            ],
        );
        let riff_size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
        assert_eq!(decode(&bytes, true).unwrap(), [-32768, 32767]);
        bytes[extension + 2] = 0;
        assert_eq!(decode(&bytes, true).unwrap(), [-32768, 32767]);

        for (field, value) in [(extension + 2, 12), (extension + 8, 3)] {
            let mut unsupported = bytes.clone();
            unsupported[field] = value;
            assert_eq!(
                decode(&unsupported, true).unwrap_err().to_string(),
                WAV_FORMAT
            );
        }
        bytes[extension] = 23;
        assert!(
            decode(&bytes, true)
                .unwrap_err()
                .to_string()
                .contains("malformed")
        );
    }

    #[test]
    fn voice_file_rejects_truncated_empty_odd_and_overlong_wave_data() {
        let mut truncated = wav(&[1, 0]);
        truncated.pop();
        assert!(
            decode(&truncated, true)
                .unwrap_err()
                .to_string()
                .contains("malformed")
        );
        for samples in [vec![], vec![1], vec![0; MAX_PCM_BYTES as usize + 2]] {
            assert_eq!(
                decode(&wav(&samples), true).unwrap_err().to_string(),
                PCM_FORMAT
            );
        }
        let samples = vec![0; MAX_PCM_BYTES as usize];
        assert_eq!(
            decode(&wav(&samples), true).unwrap().len(),
            samples.len() / 2
        );
    }
}
