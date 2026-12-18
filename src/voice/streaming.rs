use super::contract::{VoiceInput, VoiceUnavailable};

pub const SAMPLE_RATE: u32 = 16_000;
pub(super) const MAX_SECONDS: u64 = 30;
const MAX_SAMPLES: usize = SAMPLE_RATE as usize * MAX_SECONDS as usize;
/// What a phrase-limited recognizer reports for speech outside its phrases.
pub const UNKNOWN_WORD: &str = "[unk]";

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

/// Decodes the same audio with a phrase-limited recognizer and an open-vocabulary one.
/// Short commands come from the limited reading, which cannot drift to similar-sounding
/// words. Dictation (as judged by `dictation`) and anything the limited reading could
/// not place come from the open reading, so free text is never forced into those words.
pub struct PhraseBiased<P, O> {
    phrases: P,
    open: O,
    dictation: fn(&str) -> bool,
    phrase_text: String,
    open_text: String,
    open_partial: String,
}

impl<P: SpeechDecoder, O: SpeechDecoder> PhraseBiased<P, O> {
    pub fn new(phrases: P, open: O, dictation: fn(&str) -> bool) -> Self {
        Self {
            phrases,
            open,
            dictation,
            phrase_text: String::new(),
            open_text: String::new(),
            open_partial: String::new(),
        }
    }

    /// The open-vocabulary reading of the words so far. Unlike the partial
    /// transcript, which keeps to the phrases, it can name any app.
    pub fn open_words(&self) -> String {
        let mut words = self.open_text.clone();
        append_text(&mut words, &self.open_partial);
        words
    }
}

impl<P: SpeechDecoder, O: SpeechDecoder> SpeechDecoder for PhraseBiased<P, O> {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        self.phrase_text.clear();
        self.open_text.clear();
        self.open_partial.clear();
        let result = self.phrases.start().and_then(|()| self.open.start());
        if result.is_err() {
            self.discard();
        }
        result
    }

    fn accept(&mut self, pcm: &[i16]) -> Result<DecodeUpdate, VoiceUnavailable> {
        let partial = match self.phrases.accept(pcm)? {
            DecodeUpdate::Partial(text) => text,
            DecodeUpdate::Segment(text) => {
                append_text(&mut self.phrase_text, &text);
                String::new()
            }
        };
        match self.open.accept(pcm)? {
            DecodeUpdate::Partial(text) => self.open_partial = text,
            DecodeUpdate::Segment(text) => {
                append_text(&mut self.open_text, &text);
                self.open_partial.clear();
            }
        }
        let mut hypothesis = self.phrase_text.clone();
        append_text(&mut hypothesis, &partial);
        Ok(DecodeUpdate::Partial(known_words(&hypothesis)))
    }

    fn finish(&mut self) -> Result<String, VoiceUnavailable> {
        append_text(&mut self.phrase_text, &self.phrases.finish()?);
        self.open_partial.clear();
        append_text(&mut self.open_text, &self.open.finish()?);
        let placed = self.phrase_text.split_whitespace().next().is_some()
            && !self
                .phrase_text
                .split_whitespace()
                .any(|word| word == UNKNOWN_WORD)
            && !(self.dictation)(&self.phrase_text);
        Ok(if placed {
            std::mem::take(&mut self.phrase_text)
        } else {
            std::mem::take(&mut self.open_text)
        })
    }

    fn discard(&mut self) {
        self.open_partial.clear();
        self.phrases.discard();
        self.open.discard();
    }
}

fn known_words(text: &str) -> String {
    text.split_whitespace()
        .filter(|word| *word != UNKNOWN_WORD)
        .collect::<Vec<_>>()
        .join(" ")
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

    /// The decoder below, for what only it can say, such as the open-vocabulary
    /// words so far.
    pub fn decoder(&self) -> &D {
        &self.decoder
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
