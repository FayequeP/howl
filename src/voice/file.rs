use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

use super::{PcmCapture, SAMPLE_RATE, contract::VoiceUnavailable, streaming::MAX_SECONDS};

pub(crate) const PCM_CHUNK_SAMPLES: usize = SAMPLE_RATE as usize / 10;

pub(crate) fn read_pcm(path: &Path) -> io::Result<Vec<i16>> {
    let max_bytes = SAMPLE_RATE as usize * MAX_SECONDS as usize * 2;
    let mut bytes = Vec::new();
    File::open(path)?
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.starts_with(b"RIFF")
        || bytes.is_empty()
        || bytes.len() > max_bytes
        || !bytes.len().is_multiple_of(2)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected up to 30 s of headerless 16 kHz mono signed 16-bit little-endian PCM",
        ));
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect())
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
