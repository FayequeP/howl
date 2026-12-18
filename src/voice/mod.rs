pub mod confirm;
pub mod contract;
pub mod diag;
#[cfg(windows)]
pub(crate) mod file;
pub mod handsfree;
pub mod mic_check;
pub mod pcm;
pub mod setup;
mod streaming;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod windows;

use contract::{VoiceInput, VoiceUnavailable};
pub use streaming::{
    DecodeUpdate, PcmCapture, PhraseBiased, PushToTalk, SAMPLE_RATE, SpeechDecoder, UNKNOWN_WORD,
};

pub struct NoVoice;

impl VoiceInput for NoVoice {
    fn press_to_talk(&mut self) -> Result<(), VoiceUnavailable> {
        Err(VoiceUnavailable)
    }

    fn poll_partial(&mut self) -> Result<Option<String>, VoiceUnavailable> {
        Err(VoiceUnavailable)
    }

    fn release_and_transcribe(&mut self) -> Result<Option<String>, VoiceUnavailable> {
        Err(VoiceUnavailable)
    }
}
