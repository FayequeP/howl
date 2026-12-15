use std::collections::VecDeque;
#[cfg(windows)]
use std::{env, fs, path::PathBuf};
use zipline::commands::speech::is_dictation;
#[cfg(windows)]
use zipline::voice::windows::{Vosk, Zipformer};
use zipline::voice::{
    DecodeUpdate::{self, Partial, Segment},
    PcmCapture, PhraseBiased, PushToTalk, SAMPLE_RATE, SpeechDecoder,
    contract::{VoiceInput, VoiceUnavailable},
};
#[cfg(windows)]
use zipline::{
    commands::vocabulary,
    uia::contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
};

#[derive(Default)]
struct Capture {
    waiting: VecDeque<Vec<i16>>,
    tail: Option<Vec<i16>>,
    stopped: bool,
}

impl PcmCapture for Capture {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        assert!(!self.stopped);
        Ok(())
    }

    fn read(&mut self) -> Result<Option<Vec<i16>>, VoiceUnavailable> {
        Ok(self
            .waiting
            .pop_front()
            .or_else(|| if self.stopped { self.tail.take() } else { None }))
    }

    fn stop(&mut self) -> Result<(), VoiceUnavailable> {
        self.stopped = true;
        Ok(())
    }

    fn discard(&mut self) {
        self.waiting.clear();
        self.tail = None;
    }
}

#[derive(Default)]
struct Decoder {
    updates: VecDeque<Result<DecodeUpdate, VoiceUnavailable>>,
    final_text: String,
    active: bool,
}

impl SpeechDecoder for Decoder {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        assert!(!self.active, "key repeat must not reset the decoder");
        self.active = true;
        Ok(())
    }

    fn accept(&mut self, _: &[i16]) -> Result<DecodeUpdate, VoiceUnavailable> {
        assert!(self.active);
        self.updates.pop_front().expect("unexpected audio")
    }

    fn finish(&mut self) -> Result<String, VoiceUnavailable> {
        assert!(self.active);
        assert!(self.updates.is_empty(), "release must decode the tail");
        Ok(self.final_text.clone())
    }

    fn discard(&mut self) {
        self.active = false;
    }
}

#[test]
fn changed_hypotheses_are_available_before_release_and_final_text_is_authoritative() {
    let capture = Capture {
        waiting: [(); 6].map(|()| vec![1]).into(),
        tail: Some(vec![2]),
        ..Capture::default()
    };
    let decoder = Decoder {
        updates: [
            Ok(Partial(" click ".into())),
            Ok(Partial("click".into())),
            Ok(Partial(String::new())),
            Ok(Partial("click sail".into())),
            Ok(Segment("click".into())),
            Ok(Partial("sail".into())),
            Ok(Partial("save".into())),
        ]
        .into(),
        final_text: " save ".into(),
        ..Decoder::default()
    };
    let mut voice = PushToTalk::new(capture, decoder);
    assert_eq!(voice.poll_partial(), Ok(None));
    voice.press_to_talk().unwrap();
    let mut planning = Vec::new();
    for _ in 0..6 {
        voice.press_to_talk().unwrap();
        if let Some(partial) = voice.poll_partial().unwrap() {
            planning.push(partial);
        }
    }
    assert_eq!(planning, ["click", "", "click sail", "click", "click sail"]);
    assert_eq!(
        voice.release_and_transcribe(),
        Ok(Some("click save".into()))
    );
    assert_eq!(voice.poll_partial(), Ok(None));
    assert_eq!(voice.release_and_transcribe(), Ok(None));
}

#[test]
fn silence_and_cancellation_do_not_produce_a_command() {
    let mut voice = PushToTalk::new(Capture::default(), Decoder::default());
    voice.press_to_talk().unwrap();
    assert_eq!(voice.release_and_transcribe(), Ok(None));

    let mut voice = PushToTalk::new(
        Capture {
            waiting: [vec![1]].into(),
            ..Capture::default()
        },
        Decoder {
            updates: [Ok(Partial("click save".into()))].into(),
            ..Decoder::default()
        },
    );
    voice.press_to_talk().unwrap();
    assert_eq!(voice.poll_partial(), Ok(Some("click save".into())));
    voice.cancel();
    assert_eq!(voice.release_and_transcribe(), Ok(None));
    voice.press_to_talk().unwrap();
    assert_eq!(voice.poll_partial(), Ok(None));
    assert_eq!(voice.release_and_transcribe(), Ok(None));
}

#[test]
fn oversized_audio_or_decoder_error_aborts_without_a_final_command() {
    for (pcm, updates) in [
        (vec![0; SAMPLE_RATE as usize * 30 + 1], [].into()),
        (vec![0], [Err(VoiceUnavailable)].into()),
    ] {
        let mut voice = PushToTalk::new(
            Capture {
                waiting: [pcm].into(),
                ..Capture::default()
            },
            Decoder {
                updates,
                ..Decoder::default()
            },
        );
        voice.press_to_talk().unwrap();
        assert_eq!(voice.poll_partial(), Err(VoiceUnavailable));
        assert_eq!(voice.release_and_transcribe(), Ok(None));
    }
}

fn capture(chunks: usize) -> Capture {
    Capture {
        waiting: (0..chunks).map(|_| vec![1]).collect(),
        ..Capture::default()
    }
}

fn decoder(updates: impl IntoIterator<Item = DecodeUpdate>, final_text: &str) -> Decoder {
    Decoder {
        updates: updates.into_iter().map(Ok).collect(),
        final_text: final_text.into(),
        ..Decoder::default()
    }
}

fn hear(phrases: Decoder, open: Decoder) -> (Vec<String>, Option<String>) {
    let chunks = phrases.updates.len();
    let mut voice = PushToTalk::new(
        capture(chunks),
        PhraseBiased::new(phrases, open, is_dictation),
    );
    voice.press_to_talk().unwrap();
    let partials = (0..chunks)
        .filter_map(|_| voice.poll_partial().unwrap())
        .collect();
    (partials, voice.release_and_transcribe().unwrap())
}

#[test]
fn a_command_within_the_phrases_is_not_replaced_by_a_similar_sounding_one() {
    let (partials, heard) = hear(
        decoder(
            [Partial("click".into()), Segment("click delete".into())],
            "",
        ),
        decoder(
            [Partial("click".into()), Partial("click to".into())],
            "click to leave",
        ),
    );
    assert_eq!(partials, ["click", "click delete"]);
    assert_eq!(heard.as_deref(), Some("click delete"));
}

#[test]
fn dictated_text_comes_from_the_open_transcript_even_when_the_phrases_fit_it() {
    let (_, heard) = hear(
        decoder([Partial("type save".into())], "type save in search"),
        decoder([Partial("type hello".into())], "type hello in search"),
    );
    assert_eq!(heard.as_deref(), Some("type hello in search"));
}

#[test]
fn speech_outside_the_phrases_uses_the_open_transcript() {
    let (partials, heard) = hear(
        decoder(
            [
                Partial("type [unk]".into()),
                Partial("type [unk] in search".into()),
            ],
            "type [unk] in search",
        ),
        decoder(
            [Segment("type hello".into()), Partial("world".into())],
            "world in search",
        ),
    );
    assert_eq!(partials, ["type", "type in search"]);
    assert_eq!(heard.as_deref(), Some("type hello world in search"));

    let (_, heard) = hear(
        decoder([Partial("[unk]".into())], "[unk]"),
        decoder([Partial(String::new())], ""),
    );
    assert_eq!(heard, None);
}

#[cfg(windows)]
fn pcm_chunks(key: &str) -> VecDeque<Vec<i16>> {
    let path = PathBuf::from(env::var_os(key).unwrap_or_else(|| panic!("missing {key}")));
    fs::read(path)
        .unwrap()
        .chunks(SAMPLE_RATE as usize * 2 / 10)
        .map(|chunk| {
            chunk
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(i16::from_le_bytes)
                .collect()
        })
        .collect()
}

#[cfg(windows)]
#[test]
#[ignore = "requires local Vosk runtime, model, and a spoken \"click delete\" clip"]
fn vosk_hears_an_on_screen_command_with_phrase_bias() {
    let path = |key| PathBuf::from(env::var_os(key).unwrap_or_else(|| panic!("missing {key}")));
    let snapshot = Snapshot {
        version: 1,
        quality: TreeQuality::Usable,
        elements: ["Save", "Delete", "Run as administrator"]
            .into_iter()
            .zip(1..)
            .map(|(name, id)| Element {
                reference: ElementRef { snapshot: 1, id },
                role: Role::Button,
                name: name.into(),
            })
            .collect(),
    };
    let open = Vosk::load(&path("VOSK_DLL"), &path("VOSK_MODEL")).unwrap();
    let decoder = PhraseBiased::new(
        open.with_phrases(&vocabulary(&snapshot)).unwrap(),
        open,
        is_dictation,
    );
    let waiting = pcm_chunks("VOSK_COMMAND_PCM");
    let chunks = waiting.len();
    let mut voice = PushToTalk::new(
        Capture {
            waiting,
            ..Capture::default()
        },
        decoder,
    );
    voice.press_to_talk().unwrap();
    for _ in 0..chunks {
        voice.poll_partial().unwrap();
    }
    assert_eq!(
        voice.release_and_transcribe().unwrap().as_deref(),
        Some("click delete")
    );
}

#[cfg(windows)]
#[test]
#[ignore = "requires local Vosk runtime, model, and sample audio"]
fn decodes_vosk_sample_offline() {
    let path = |key| PathBuf::from(env::var_os(key).unwrap_or_else(|| panic!("missing {key}")));
    let decoder = Vosk::load(&path("VOSK_DLL"), &path("VOSK_MODEL")).unwrap();
    let waiting = pcm_chunks("VOSK_TEST_PCM");
    let chunks = waiting.len();
    let mut voice = PushToTalk::new(
        Capture {
            waiting,
            ..Capture::default()
        },
        decoder,
    );
    voice.press_to_talk().unwrap();
    let mut partials = Vec::new();
    for _ in 0..chunks {
        if let Some(partial) = voice.poll_partial().unwrap() {
            partials.push(partial);
        }
    }
    let result = voice.release_and_transcribe().unwrap().unwrap();
    assert!(partials.iter().any(|text| !text.is_empty()));
    assert!(result.starts_with("one zero zero zero one"), "{result}");
}

#[cfg(windows)]
#[test]
fn missing_zipformer_model_is_reported_before_loading_native_code() {
    let not_a_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let error = Zipformer::load(&not_a_directory, &not_a_directory)
        .err()
        .expect("missing model should be reported");
    let error = error.to_string();
    assert!(
        error.starts_with("Zipformer model file is missing:"),
        "{error}"
    );
    assert!(
        error.ends_with("encoder-epoch-99-avg-1-chunk-16-left-64.int8.onnx"),
        "{error}"
    );
}

#[cfg(windows)]
#[test]
#[ignore = "requires local sherpa-onnx runtime, model, and sample audio"]
fn streams_zipformer_command_offline() {
    let path = |key| PathBuf::from(env::var_os(key).unwrap_or_else(|| panic!("missing {key}")));
    let decoder = Zipformer::load(&path("SHERPA_DLL"), &path("SHERPA_MODEL")).unwrap();
    let pcm = fs::read(path("SHERPA_TEST_PCM")).unwrap();
    let waiting: VecDeque<_> = pcm
        .as_chunks::<2>()
        .0
        .chunks(SAMPLE_RATE as usize / 10)
        .map(|chunk| chunk.iter().copied().map(i16::from_le_bytes).collect())
        .collect();
    let chunks = waiting.len();
    let mut voice = PushToTalk::new(
        Capture {
            waiting,
            ..Capture::default()
        },
        decoder,
    );
    voice.press_to_talk().unwrap();
    assert!((0..chunks).any(|_| voice.poll_partial().unwrap().is_some_and(|p| !p.is_empty())));
    assert_eq!(
        voice.release_and_transcribe().unwrap().as_deref(),
        Some("open calculator")
    );
}
