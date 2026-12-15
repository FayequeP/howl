use std::{
    error::Error,
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::Path,
    ptr::NonNull,
};

use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library,
};
use serde_json::Value;

use super::super::{DecodeUpdate, SAMPLE_RATE, SpeechDecoder, contract::VoiceUnavailable};

type NewModel = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type NewRecognizer = unsafe extern "C" fn(*mut c_void, f32) -> *mut c_void;
type Free = unsafe extern "C" fn(*mut c_void);
type Accept = unsafe extern "C" fn(*mut c_void, *const i16, c_int) -> c_int;
type ResultJson = unsafe extern "C" fn(*mut c_void) -> *const c_char;

struct Api {
    _library: Library,
    model_free: Free,
    recognizer_new: NewRecognizer,
    recognizer_free: Free,
    accept: Accept,
    partial: ResultJson,
    segment: ResultJson,
    finish: ResultJson,
}

pub struct Vosk {
    api: Api,
    model: NonNull<c_void>,
    recognizer: Option<NonNull<c_void>>,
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
                recognizer_free: *library.get(b"vosk_recognizer_free\0")?,
                accept: *library.get(b"vosk_recognizer_accept_waveform_s\0")?,
                partial: *library.get(b"vosk_recognizer_partial_result\0")?,
                segment: *library.get(b"vosk_recognizer_result\0")?,
                finish: *library.get(b"vosk_recognizer_final_result\0")?,
                _library: library,
            };
            let model = NonNull::new(model_new(model_path.as_ptr()))
                .ok_or("Vosk could not load the model")?;
            Ok(Self {
                api,
                model,
                recognizer: None,
            })
        }
    }
}

impl SpeechDecoder for Vosk {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        self.discard();
        let recognizer =
            unsafe { (self.api.recognizer_new)(self.model.as_ptr(), SAMPLE_RATE as f32) };
        self.recognizer = Some(NonNull::new(recognizer).ok_or(VoiceUnavailable)?);
        Ok(())
    }

    fn accept(&mut self, pcm: &[i16]) -> Result<DecodeUpdate, VoiceUnavailable> {
        let recognizer = self.recognizer.ok_or(VoiceUnavailable)?.as_ptr();
        let len = c_int::try_from(pcm.len()).map_err(|_| VoiceUnavailable)?;
        unsafe {
            match (self.api.accept)(recognizer, pcm.as_ptr(), len) {
                0 => {
                    text_field((self.api.partial)(recognizer), "partial").map(DecodeUpdate::Partial)
                }
                1 => text_field((self.api.segment)(recognizer), "text").map(DecodeUpdate::Segment),
                _ => Err(VoiceUnavailable),
            }
        }
    }

    fn finish(&mut self) -> Result<String, VoiceUnavailable> {
        let recognizer = self.recognizer.ok_or(VoiceUnavailable)?.as_ptr();
        unsafe { text_field((self.api.finish)(recognizer), "text") }
    }

    fn discard(&mut self) {
        if let Some(recognizer) = self.recognizer.take() {
            unsafe { (self.api.recognizer_free)(recognizer.as_ptr()) };
        }
    }
}

impl Drop for Vosk {
    fn drop(&mut self) {
        self.discard();
        unsafe { (self.api.model_free)(self.model.as_ptr()) };
    }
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
