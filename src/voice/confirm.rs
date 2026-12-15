//! Spoken answers to a confirmation question, judged by fixed rules rather than a
//! model. Only a clear yes approves; everything else, including silence, a mixed
//! answer or speech that is not an answer, is no.

use crate::voice::contract::{VoiceInput, VoiceUnavailable};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpokenAnswer {
    Yes,
    No,
}

impl SpokenAnswer {
    pub fn approves(self) -> bool {
        self == SpokenAnswer::Yes
    }
}

/// Phrases that each say yes on their own.
const YES: &[&[&str]] = &[
    &["yes"],
    &["yeah"],
    &["yep"],
    &["go", "ahead"],
    &["do", "it"],
    &["confirm"],
];

/// A word that may accompany a yes without changing it.
const COURTESY: &[&str] = &["please"];

/// Yes only when the whole transcript is made of yes phrases (such as "yes", "yeah, go
/// ahead" or "do it please"). A question, a negation, a hesitation, an unrecognised
/// word or any other word makes it no, as does an empty transcript.
pub fn spoken_answer(transcript: &str) -> SpokenAnswer {
    if transcript.contains('?') {
        return SpokenAnswer::No;
    }
    let lower = transcript.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '’'))
        .filter(|word| !word.is_empty())
        .collect();
    let mut rest = &words[..];
    let mut said_yes = false;
    while let Some(&word) = rest.first() {
        if COURTESY.contains(&word) {
            rest = &rest[1..];
        } else if let Some(phrase) = YES.iter().find(|phrase| rest.starts_with(phrase)) {
            rest = &rest[phrase.len()..];
            said_yes = true;
        } else {
            return SpokenAnswer::No;
        }
    }
    if said_yes {
        SpokenAnswer::Yes
    } else {
        SpokenAnswer::No
    }
}

/// The answer from a finished recognition: silence (`None`) and unavailable voice
/// are no.
pub fn answer_from(heard: Result<Option<String>, VoiceUnavailable>) -> SpokenAnswer {
    match heard {
        Ok(Some(transcript)) => spoken_answer(&transcript),
        Ok(None) | Err(VoiceUnavailable) => SpokenAnswer::No,
    }
}

/// Called by the confirmation flow when the user releases push-to-talk while a
/// question is showing. Only the final transcript counts, never a partial one.
pub fn hear_answer(voice: &mut dyn VoiceInput) -> SpokenAnswer {
    answer_from(voice.release_and_transcribe())
}
