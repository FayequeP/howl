pub mod contract;

use contract::{VoiceInput, VoiceUnavailable};

pub struct NoVoice;

impl VoiceInput for NoVoice {
    fn press_to_talk(&mut self) -> Result<(), VoiceUnavailable> {
        Err(VoiceUnavailable)
    }

    fn release_and_transcribe(&mut self) -> Result<Option<String>, VoiceUnavailable> {
        Err(VoiceUnavailable)
    }
}
