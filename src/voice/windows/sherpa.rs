use std::{
    error::Error,
    ffi::{CStr, CString, c_char, c_void},
    fs::{self, File},
    io::Read,
    path::Path,
    ptr::NonNull,
};

use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library,
};
use serde::Deserialize;

use super::super::{DecodeUpdate, SAMPLE_RATE, SpeechDecoder, contract::VoiceUnavailable};

const VERSION: &CStr = c"1.13.8";
const LEAD_SAMPLES: usize = SAMPLE_RATE as usize * 3 / 10;
const TAIL_SAMPLES: usize = SAMPLE_RATE as usize * 6 / 10;

// Layouts from sherpa-onnx v1.13.8's c-api.h; not an unversioned plugin ABI.
#[repr(C)]
#[derive(Default)]
struct OnlineConfig {
    sample_rate: i32,
    feature_dim: i32,
    model: ModelConfig,
    decoding_method: *const c_char,
    max_active_paths: i32,
    enable_endpoint: i32,
    rule1_min_trailing_silence: f32,
    rule2_min_trailing_silence: f32,
    rule3_min_utterance_length: f32,
    hotwords_file: *const c_char,
    hotwords_score: f32,
    ctc_fst: CtcFstConfig,
    rule_fsts: *const c_char,
    rule_fars: *const c_char,
    blank_penalty: f32,
    hotwords_buf: *const c_char,
    hotwords_buf_size: i32,
    homophone_replacer: [*const c_char; 3],
}

#[repr(C)]
#[derive(Default)]
struct ModelConfig {
    transducer: [*const c_char; 3],
    paraformer: [*const c_char; 2],
    zipformer2_ctc: *const c_char,
    tokens: *const c_char,
    num_threads: i32,
    provider: *const c_char,
    debug: i32,
    model_type: *const c_char,
    modeling_unit: *const c_char,
    bpe_vocab: *const c_char,
    tokens_buf: *const c_char,
    tokens_buf_size: i32,
    nemo_ctc: *const c_char,
    t_one_ctc: *const c_char,
}

#[repr(C)]
#[derive(Default)]
struct CtcFstConfig {
    graph: *const c_char,
    max_active: i32,
}

type Handle = *mut c_void;
type Destroy = unsafe extern "C" fn(Handle);
type Stream = unsafe extern "C" fn(Handle, Handle);

struct Api {
    _library: Library,
    create: unsafe extern "C" fn(*const OnlineConfig) -> Handle,
    destroy: Destroy,
    stream_new: unsafe extern "C" fn(Handle) -> Handle,
    stream_destroy: Destroy,
    accept: unsafe extern "C" fn(Handle, i32, *const f32, i32),
    ready: unsafe extern "C" fn(Handle, Handle) -> i32,
    decode: Stream,
    result: unsafe extern "C" fn(Handle, Handle) -> *const c_char,
    result_destroy: unsafe extern "C" fn(*const c_char),
    input_finished: unsafe extern "C" fn(Handle),
}

impl Api {
    fn load(dll: &Path) -> Result<Self, Box<dyn Error>> {
        unsafe {
            let library = Library::load_with_flags(
                dll.canonicalize()?,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )?;
            let version = library
                .get::<unsafe extern "C" fn() -> *const c_char>(b"SherpaOnnxGetVersionStr\0")?(
            );
            if version.is_null() || CStr::from_ptr(version) != VERSION {
                return Err("Zipformer requires the sherpa-onnx v1.13.8 runtime".into());
            }
            Ok(Self {
                create: *library.get(b"SherpaOnnxCreateOnlineRecognizer\0")?,
                destroy: *library.get(b"SherpaOnnxDestroyOnlineRecognizer\0")?,
                stream_new: *library.get(b"SherpaOnnxCreateOnlineStream\0")?,
                stream_destroy: *library.get(b"SherpaOnnxDestroyOnlineStream\0")?,
                accept: *library.get(b"SherpaOnnxOnlineStreamAcceptWaveform\0")?,
                ready: *library.get(b"SherpaOnnxIsOnlineStreamReady\0")?,
                decode: *library.get(b"SherpaOnnxDecodeOnlineStream\0")?,
                result: *library.get(b"SherpaOnnxGetOnlineStreamResultAsJson\0")?,
                result_destroy: *library.get(b"SherpaOnnxDestroyOnlineStreamResultJson\0")?,
                input_finished: *library.get(b"SherpaOnnxOnlineStreamInputFinished\0")?,
                _library: library,
            })
        }
    }
}

pub struct Zipformer {
    api: Api,
    recognizer: NonNull<c_void>,
    stream: Option<NonNull<c_void>>,
    pcm: Vec<f32>,
}

impl Zipformer {
    /// Use the trusted CPU-only release and its matching int8 English model.
    pub fn load(dll: &Path, model: &Path) -> Result<Self, Box<dyn Error>> {
        let encoder = model_file(model, "encoder-epoch-99-avg-1-chunk-16-left-64.int8.onnx")?;
        let decoder = model_file(model, "decoder-epoch-99-avg-1-chunk-16-left-64.int8.onnx")?;
        let joiner = model_file(model, "joiner-epoch-99-avg-1-chunk-16-left-64.int8.onnx")?;
        let tokens = load_tokens(&model.join("tokens.txt"))?;
        let config = OnlineConfig {
            sample_rate: SAMPLE_RATE as i32,
            feature_dim: 80,
            model: ModelConfig {
                transducer: [encoder.as_ptr(), decoder.as_ptr(), joiner.as_ptr()],
                tokens_buf: tokens.as_ptr().cast(),
                tokens_buf_size: i32::try_from(tokens.len())?,
                num_threads: 1,
                provider: c"cpu".as_ptr(),
                ..ModelConfig::default()
            },
            decoding_method: c"greedy_search".as_ptr(),
            ..OnlineConfig::default()
        };
        let api = Api::load(dll).map_err(|error| {
            format!("could not load sherpa-onnx from {}: {error}", dll.display())
        })?;
        let recognizer = NonNull::new(unsafe { (api.create)(&config) })
            .ok_or("sherpa-onnx could not load the Zipformer model")?;
        Ok(Self {
            api,
            recognizer,
            stream: None,
            pcm: Vec::new(),
        })
    }

    fn decode(&self, stream: Handle) -> Result<String, VoiceUnavailable> {
        let recognizer = self.recognizer.as_ptr();
        unsafe {
            while (self.api.ready)(recognizer, stream) != 0 {
                (self.api.decode)(recognizer, stream);
            }
            let json = (self.api.result)(recognizer, stream);
            if json.is_null() {
                return Err(VoiceUnavailable);
            }
            let transcript = serde_json::from_slice::<Transcript>(CStr::from_ptr(json).to_bytes());
            (self.api.result_destroy)(json);
            transcript
                .map(|result| result.text.to_ascii_lowercase())
                .map_err(|_| VoiceUnavailable)
        }
    }

    fn accept_silence(&mut self, stream: Handle, frames: usize) {
        self.pcm.clear();
        self.pcm.resize(frames, 0.0);
        unsafe { (self.api.accept)(stream, SAMPLE_RATE as i32, self.pcm.as_ptr(), frames as i32) };
    }
}

#[derive(Deserialize)]
struct Transcript {
    text: String,
}

fn model_file(model: &Path, name: &str) -> Result<CString, Box<dyn Error>> {
    let file = model.join(name);
    if !file.is_file() {
        return Err(format!("Zipformer model file is missing: {}", file.display()).into());
    }
    let mut prefix = [0; 2];
    // The supported exports start with the protobuf ir_version field, set to 7.
    if File::open(&file)?.read_exact(&mut prefix).is_err() || prefix != [0x08, 0x07] {
        return Err(format!(
            "Zipformer model file has an invalid ONNX header: {}",
            file.display()
        )
        .into());
    }
    let path = file
        .to_str()
        .ok_or("Zipformer model path must be valid UTF-8")?;
    Ok(CString::new(path)?)
}

fn load_tokens(path: &Path) -> Result<String, Box<dyn Error>> {
    let text = fs::read_to_string(path).map_err(|error| {
        format!(
            "could not read Zipformer token file {}: {error}",
            path.display()
        )
    })?;
    let mut tokens = String::with_capacity(text.len());
    for (index, line) in text.lines().enumerate() {
        let line = line.trim_ascii();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split_ascii_whitespace();
        if fields.next().is_none()
            || fields.next().is_none_or(|id| id.parse::<i32>().is_err())
            || fields.next().is_some()
        {
            return Err(format!(
                "Invalid Zipformer token file {} at line {}: expected a symbol and an integer ID",
                path.display(),
                index + 1
            )
            .into());
        }
        tokens.push_str(line);
        tokens.push('\n');
    }
    if tokens.is_empty() {
        return Err(format!("Zipformer token file is empty: {}", path.display()).into());
    }
    Ok(tokens)
}

impl SpeechDecoder for Zipformer {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        self.discard();
        let stream = NonNull::new(unsafe { (self.api.stream_new)(self.recognizer.as_ptr()) })
            .ok_or(VoiceUnavailable)?;
        self.stream = Some(stream);
        self.accept_silence(stream.as_ptr(), LEAD_SAMPLES);
        Ok(())
    }

    fn accept(&mut self, pcm: &[i16]) -> Result<DecodeUpdate, VoiceUnavailable> {
        let stream = self.stream.ok_or(VoiceUnavailable)?.as_ptr();
        let len = i32::try_from(pcm.len()).map_err(|_| VoiceUnavailable)?;
        self.pcm.clear();
        self.pcm
            .extend(pcm.iter().map(|&sample| f32::from(sample) / 32768.0));
        unsafe { (self.api.accept)(stream, SAMPLE_RATE as i32, self.pcm.as_ptr(), len) };
        self.decode(stream).map(DecodeUpdate::Partial)
    }

    fn finish(&mut self) -> Result<String, VoiceUnavailable> {
        let stream = self.stream.ok_or(VoiceUnavailable)?.as_ptr();
        self.accept_silence(stream, TAIL_SAMPLES);
        unsafe { (self.api.input_finished)(stream) };
        self.decode(stream)
    }

    fn discard(&mut self) {
        if let Some(stream) = self.stream.take() {
            unsafe { (self.api.stream_destroy)(stream.as_ptr()) };
        }
    }
}

impl Drop for Zipformer {
    fn drop(&mut self) {
        self.discard();
        unsafe { (self.api.destroy)(self.recognizer.as_ptr()) };
    }
}
