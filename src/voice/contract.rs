use std::{error::Error, fmt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceUnavailable;

impl fmt::Display for VoiceUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("voice input unavailable")
    }
}

impl Error for VoiceUnavailable {}

pub trait VoiceInput {
    fn press_to_talk(&mut self) -> Result<(), VoiceUnavailable>;
    /// Returns a changed, speculative transcript while held. An empty update clears
    /// the previous hypothesis. This is never a command to execute.
    fn poll_partial(&mut self) -> Result<Option<String>, VoiceUnavailable>;
    fn release_and_transcribe(&mut self) -> Result<Option<String>, VoiceUnavailable>;
}
