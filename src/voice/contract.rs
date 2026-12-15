#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceUnavailable;

pub trait VoiceInput {
    fn press_to_talk(&mut self) -> Result<(), VoiceUnavailable>;
    fn release_and_transcribe(&mut self) -> Result<Option<String>, VoiceUnavailable>;
}
