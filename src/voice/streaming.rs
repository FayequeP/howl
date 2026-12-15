use super::contract::{VoiceInput, VoiceUnavailable};

pub const SAMPLE_RATE: u32 = 16_000;
pub(super) const MAX_SECONDS: u64 = 30;
const MAX_SAMPLES: usize = SAMPLE_RATE as usize * MAX_SECONDS as usize;

/// Mono, signed 16-bit PCM at 16 kHz. Stopping capture leaves its queued tail
/// available to read; discarding releases the device and forgets queued audio.
pub trait PcmCapture {
    fn start(&mut self) -> Result<(), VoiceUnavailable>;
    fn read(&mut self) -> Result<Option<Vec<i16>>, VoiceUnavailable>;
    fn stop(&mut self) -> Result<(), VoiceUnavailable>;
    fn discard(&mut self);
}

pub enum DecodeUpdate {
    Partial(String),
    Segment(String),
}

pub trait SpeechDecoder {
    fn start(&mut self) -> Result<(), VoiceUnavailable>;
    fn accept(&mut self, pcm: &[i16]) -> Result<DecodeUpdate, VoiceUnavailable>;
    fn finish(&mut self) -> Result<String, VoiceUnavailable>;
    fn discard(&mut self);
}

impl<D: SpeechDecoder> SpeechDecoder for &mut D {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        (**self).start()
    }

    fn accept(&mut self, pcm: &[i16]) -> Result<DecodeUpdate, VoiceUnavailable> {
        (**self).accept(pcm)
    }

    fn finish(&mut self) -> Result<String, VoiceUnavailable> {
        (**self).finish()
    }

    fn discard(&mut self) {
        (**self).discard();
    }
}

#[derive(Default)]
struct Utterance {
    samples: usize,
    settled: String,
    hypothesis: String,
}

pub struct PushToTalk<C, D> {
    capture: C,
    decoder: D,
    active: Option<Utterance>,
}

impl<C: PcmCapture, D: SpeechDecoder> PushToTalk<C, D> {
    pub fn new(capture: C, decoder: D) -> Self {
        Self {
            capture,
            decoder,
            active: None,
        }
    }

    pub fn cancel(&mut self) {
        self.active = None;
        self.capture.discard();
        self.decoder.discard();
    }

    fn decode_chunk(&mut self) -> Result<bool, VoiceUnavailable> {
        let Some(pcm) = self.capture.read()? else {
            return Ok(false);
        };
        let active = self.active.as_mut().ok_or(VoiceUnavailable)?;
        if pcm.is_empty() || pcm.len() > MAX_SAMPLES - active.samples {
            return Err(VoiceUnavailable);
        }
        active.samples += pcm.len();
        let partial = match self.decoder.accept(&pcm)? {
            DecodeUpdate::Partial(text) => text,
            DecodeUpdate::Segment(text) => {
                append_text(&mut active.settled, &text);
                String::new()
            }
        };
        active.hypothesis.clone_from(&active.settled);
        append_text(&mut active.hypothesis, &partial);
        Ok(true)
    }
}

impl<C: PcmCapture, D: SpeechDecoder> VoiceInput for PushToTalk<C, D> {
    fn press_to_talk(&mut self) -> Result<(), VoiceUnavailable> {
        if self.active.is_some() {
            return Ok(());
        }
        if let Err(error) = self.decoder.start().and_then(|()| self.capture.start()) {
            self.cancel();
            return Err(error);
        }
        self.active = Some(Utterance::default());
        Ok(())
    }

    fn poll_partial(&mut self) -> Result<Option<String>, VoiceUnavailable> {
        let Some(active) = self.active.as_ref() else {
            return Ok(None);
        };
        let previous = active.hypothesis.clone();
        let result = (|| {
            if self.decode_chunk()? {
                let active = self.active.as_ref().ok_or(VoiceUnavailable)?;
                if active.hypothesis != previous {
                    return Ok(Some(active.hypothesis.clone()));
                }
            }
            Ok(None)
        })();
        if result.is_err() {
            self.cancel();
        }
        result
    }

    fn release_and_transcribe(&mut self) -> Result<Option<String>, VoiceUnavailable> {
        if self.active.is_none() {
            return Ok(None);
        }
        let result = (|| {
            self.capture.stop()?;
            while self.decode_chunk()? {}
            let mut text = self.active.take().ok_or(VoiceUnavailable)?.settled;
            append_text(&mut text, &self.decoder.finish()?);
            Ok((!text.is_empty()).then_some(text))
        })();
        self.cancel();
        result
    }
}

fn append_text(text: &mut String, suffix: &str) {
    let suffix = suffix.trim();
    if !suffix.is_empty() {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(suffix);
    }
}
