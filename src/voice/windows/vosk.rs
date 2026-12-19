use std::{
    error::Error,
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::Path,
    ptr::NonNull,
    rc::Rc,
};

use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library,
};
use serde_json::Value;

use super::super::{
    DecodeUpdate, SAMPLE_RATE, SpeechDecoder, UNKNOWN_WORD,
    contract::VoiceUnavailable,
    handsfree::{StopDecoder, StopHearing},
};

type NewModel = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type NewRecognizer = unsafe extern "C" fn(*mut c_void, f32) -> *mut c_void;
type NewPhraseRecognizer = unsafe extern "C" fn(*mut c_void, f32, *const c_char) -> *mut c_void;
type Free = unsafe extern "C" fn(*mut c_void);
type Accept = unsafe extern "C" fn(*mut c_void, *const i16, c_int) -> c_int;
type ResultJson = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type SetWords = unsafe extern "C" fn(*mut c_void, c_int);

struct Api {
    _library: Library,
    model_free: Free,
    recognizer_new: NewRecognizer,
    phrase_recognizer_new: NewPhraseRecognizer,
    recognizer_free: Free,
    accept: Accept,
    partial: ResultJson,
    segment: ResultJson,
    finish: ResultJson,
    /// Older Vosk releases have no word timings; the stop check then judges a
    /// segment without them.
    set_words: Option<SetWords>,
}

struct Model {
    api: Api,
    handle: NonNull<c_void>,
}

impl Drop for Model {
    fn drop(&mut self) {
        unsafe { (self.api.model_free)(self.handle.as_ptr()) };
    }
}

pub struct Vosk {
    model: Rc<Model>,
    recognizer: Option<NonNull<c_void>>,
    phrases: Option<CString>,
}

impl Vosk {
    /// The DLL is native executable code. Use the trusted CPU-only Vosk release.
    pub fn load(dll: &Path, model: &Path) -> Result<Self, Box<dyn Error>> {
        let model_path = CString::new(
            model
                .to_str()
                .ok_or("Vosk model path must be valid UTF-8")?,
        )?;
        if !model.is_dir() {
            return Err("Vosk model directory does not exist".into());
        }
        let dll = dll.canonicalize()?;
        // Resolve dependencies only beside the explicitly selected DLL or in System32.
        unsafe {
            let library = Library::load_with_flags(
                dll,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )?;
            let model_new = *library.get::<NewModel>(b"vosk_model_new\0")?;
            let api = Api {
                model_free: *library.get(b"vosk_model_free\0")?,
                recognizer_new: *library.get(b"vosk_recognizer_new\0")?,
                phrase_recognizer_new: *library.get(b"vosk_recognizer_new_grm\0")?,
                recognizer_free: *library.get(b"vosk_recognizer_free\0")?,
                accept: *library.get(b"vosk_recognizer_accept_waveform_s\0")?,
                partial: *library.get(b"vosk_recognizer_partial_result\0")?,
                segment: *library.get(b"vosk_recognizer_result\0")?,
                finish: *library.get(b"vosk_recognizer_final_result\0")?,
                set_words: library
                    .get(b"vosk_recognizer_set_words\0")
                    .ok()
                    .map(|set| *set),
                _library: library,
            };
            let handle = NonNull::new(model_new(model_path.as_ptr()))
                .ok_or("Vosk could not load the model")?;
            Ok(Self {
                model: Rc::new(Model { api, handle }),
                recognizer: None,
                phrases: None,
            })
        }
    }

    /// A recognizer sharing this model that only hears `phrases`, in any order and
    /// repetition; any other speech becomes [`UNKNOWN_WORD`]. Words missing from the
    /// model are ignored.
    pub fn with_phrases(&self, phrases: &[String]) -> Result<Self, Box<dyn Error>> {
        let mut phrases: Vec<&str> = phrases.iter().map(String::as_str).collect();
        phrases.push(UNKNOWN_WORD);
        Ok(Self {
            model: Rc::clone(&self.model),
            recognizer: None,
            phrases: Some(CString::new(serde_json::to_string(&phrases)?)?),
        })
    }

    /// A recognizer sharing this model with the model's whole vocabulary.
    pub fn open_vocabulary(&self) -> Self {
        Self {
            model: Rc::clone(&self.model),
            recognizer: None,
            phrases: None,
        }
    }
}

impl SpeechDecoder for Vosk {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        self.discard();
        let (api, model) = (&self.model.api, self.model.handle.as_ptr());
        let recognizer = unsafe {
            match &self.phrases {
                Some(phrases) => {
                    (api.phrase_recognizer_new)(model, SAMPLE_RATE as f32, phrases.as_ptr())
                }
                None => (api.recognizer_new)(model, SAMPLE_RATE as f32),
            }
        };
        let recognizer = NonNull::new(recognizer).ok_or(VoiceUnavailable)?;
        if let Some(set_words) = self.model.api.set_words {
            unsafe { set_words(recognizer.as_ptr(), 1) };
        }
        self.recognizer = Some(recognizer);
        Ok(())
    }

    fn accept(&mut self, pcm: &[i16]) -> Result<DecodeUpdate, VoiceUnavailable> {
        let recognizer = self.recognizer.ok_or(VoiceUnavailable)?.as_ptr();
        let len = c_int::try_from(pcm.len()).map_err(|_| VoiceUnavailable)?;
        let api = &self.model.api;
        unsafe {
            match (api.accept)(recognizer, pcm.as_ptr(), len) {
                0 => text_field((api.partial)(recognizer), "partial").map(DecodeUpdate::Partial),
                1 => text_field((api.segment)(recognizer), "text").map(DecodeUpdate::Segment),
                _ => Err(VoiceUnavailable),
            }
        }
    }

    fn finish(&mut self) -> Result<String, VoiceUnavailable> {
        let recognizer = self.recognizer.ok_or(VoiceUnavailable)?.as_ptr();
        unsafe { text_field((self.model.api.finish)(recognizer), "text") }
    }

    fn discard(&mut self) {
        if let Some(recognizer) = self.recognizer.take() {
            unsafe { (self.model.api.recognizer_free)(recognizer.as_ptr()) };
        }
    }
}

impl Vosk {
    /// Accept audio; when a segment ends, its text and when its first word began.
    fn accept_words(
        &mut self,
        pcm: &[i16],
    ) -> Result<Option<(String, Option<u64>)>, VoiceUnavailable> {
        let recognizer = self.recognizer.ok_or(VoiceUnavailable)?.as_ptr();
        let len = c_int::try_from(pcm.len()).map_err(|_| VoiceUnavailable)?;
        let api = &self.model.api;
        unsafe {
            match (api.accept)(recognizer, pcm.as_ptr(), len) {
                0 => {
                    text_field((api.partial)(recognizer), "partial")?;
                    Ok(None)
                }
                1 => {
                    let json = (api.segment)(recognizer);
                    let text = text_field(json, "text")?;
                    Ok(Some((text, first_word_ms(json))))
                }
                _ => Err(VoiceUnavailable),
            }
        }
    }
}

/// The stop check on the loaded model: an open-vocabulary recognizer whose whole
/// utterance must be a stop phrase. Word timings say when its last word began, so a
/// segment that began inside the startup window is dropped.
pub struct StopCheck {
    open: Vosk,
}

impl StopCheck {
    pub fn new(engine: &Vosk) -> Self {
        Self {
            open: engine.open_vocabulary(),
        }
    }
}

impl StopDecoder for StopCheck {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        self.open.start()
    }

    fn accept(&mut self, pcm: &[i16]) -> Result<Option<StopHearing>, VoiceUnavailable> {
        let Some((open, started_ms)) = self.open.accept_words(pcm)? else {
            return Ok(None);
        };
        Ok(Some(StopHearing { open, started_ms }))
    }

    fn finish(&mut self) -> Result<Option<StopHearing>, VoiceUnavailable> {
        let open = self.open.finish()?;
        if open.is_empty() {
            return Ok(None);
        }
        Ok(Some(StopHearing {
            open,
            started_ms: None,
        }))
    }

    fn discard(&mut self) {
        self.open.discard();
    }
}

impl Drop for Vosk {
    fn drop(&mut self) {
        self.discard();
    }
}

/// When the first word of a Vosk result began, in ms: where the segment's sound
/// started, so a segment holding Howl's reply and words after it still overlaps the
/// reply. The last word's start would let the echo through.
fn first_word_ms(json: *const c_char) -> Option<u64> {
    if json.is_null() {
        return None;
    }
    // Vosk owns the result until the next call.
    let json = unsafe { CStr::from_ptr(json) };
    let value: Value = serde_json::from_slice(json.to_bytes()).ok()?;
    let words = value["result"].as_array()?;
    let start = words.first()?["start"].as_f64()?;
    Some((start * 1000.0).round() as u64)
}

unsafe fn text_field(json: *const c_char, key: &str) -> Result<String, VoiceUnavailable> {
    if json.is_null() {
        return Err(VoiceUnavailable);
    }
    // Vosk owns the result until the next call; copy out only the text.
    let json = unsafe { CStr::from_ptr(json) };
    let value: Value = serde_json::from_slice(json.to_bytes()).map_err(|_| VoiceUnavailable)?;
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or(VoiceUnavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    /// A segment is stamped where its sound began, not where its last word did: a
    /// segment that holds Howl's reply and the user's words after it must still be
    /// seen as overlapping the reply.
    #[test]
    fn a_segment_is_stamped_by_its_first_word() {
        let json = CString::new(
            r#"{"result":[{"start":1.17,"word":"this"},{"start":2.6,"word":"then"},{"start":4.2,"word":"save"}]}"#,
        )
        .unwrap();
        assert_eq!(first_word_ms(json.as_ptr()), Some(1170));
        let empty = CString::new(r#"{"result":[]}"#).unwrap();
        assert_eq!(first_word_ms(empty.as_ptr()), None);
    }
}
