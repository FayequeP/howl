use howlpc::commands::speech::is_dictation;
#[cfg(windows)]
use howlpc::voice::windows::Vosk;
use howlpc::voice::{
    DecodeUpdate::{self, Partial, Segment},
    PcmCapture, PhraseBiased, PushToTalk, SAMPLE_RATE, SpeechDecoder,
    contract::{VoiceInput, VoiceUnavailable},
};
#[cfg(windows)]
use howlpc::{
    commands::vocabulary,
    uia::contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
};
use std::collections::VecDeque;
#[cfg(windows)]
use std::{env, fs, path::PathBuf};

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

#[test]
fn the_open_words_follow_the_open_reading_as_it_changes() {
    let mut voice = PushToTalk::new(
        capture(3),
        PhraseBiased::new(
            decoder(
                [
                    Partial("open".into()),
                    Partial("open".into()),
                    Partial("open".into()),
                ],
                "",
            ),
            decoder(
                [
                    Partial("open".into()),
                    Partial("open note".into()),
                    Segment("open notepad".into()),
                ],
                "",
            ),
            is_dictation,
        ),
    );
    voice.press_to_talk().unwrap();
    voice.poll_partial().unwrap();
    assert_eq!(voice.decoder().open_words(), "open");
    voice.poll_partial().unwrap();
    assert_eq!(
        voice.decoder().open_words(),
        "open note",
        "a partial replaces the last one"
    );
    voice.poll_partial().unwrap();
    assert_eq!(
        voice.decoder().open_words(),
        "open notepad",
        "a segment settles it"
    );
    voice.release_and_transcribe().unwrap();
    assert_eq!(voice.decoder().open_words(), "", "nothing is left open");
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

mod spoken_confirmation {
    use howlpc::voice::{
        confirm::{SpokenAnswer, answer_from, hear_answer, spoken_answer},
        contract::{VoiceInput, VoiceUnavailable},
    };

    #[test]
    fn a_clear_yes_approves() {
        for transcript in [
            "yes",
            "Yes.",
            "YES!",
            "yeah",
            "yep",
            "go ahead",
            "Go ahead.",
            "do it",
            "confirm",
            "yes please",
            "please do it",
            "yeah, go ahead",
            "yes yes",
            "  yes  ",
        ] {
            assert_eq!(
                spoken_answer(transcript),
                SpokenAnswer::Yes,
                "{transcript:?}"
            );
            assert!(spoken_answer(transcript).approves());
        }
    }

    #[test]
    fn mixed_answers_are_no() {
        for transcript in [
            "yes, no wait",
            "yes no",
            "no yes",
            "yeah no",
            "go ahead, actually stop",
            "do it, wait",
            "yes but not now",
            "confirm cancel",
        ] {
            assert_eq!(
                spoken_answer(transcript),
                SpokenAnswer::No,
                "{transcript:?}"
            );
        }
    }

    #[test]
    fn silence_and_unclear_speech_are_no() {
        for transcript in [
            "",
            "   ",
            ".",
            "please",
            "[unk]",
            "yes [unk]",
            "uh yes",
            "um",
            "yes?",
            "do it?",
            "no",
            "nope",
            "don't",
            "don't do it",
            "do not do it",
            "not yet",
            "yesterday",
            "eyes",
            "go",
            "ahead",
            "do",
            "it",
            "sure",
            "okay",
            "open notepad",
            "send it",
            "I guess",
            "maybe",
            "do it later",
            "confirmation",
        ] {
            assert_eq!(
                spoken_answer(transcript),
                SpokenAnswer::No,
                "{transcript:?}"
            );
            assert!(!spoken_answer(transcript).approves());
        }
    }

    #[test]
    fn a_missing_transcript_or_voice_is_no() {
        assert_eq!(answer_from(Ok(None)), SpokenAnswer::No);
        assert_eq!(answer_from(Err(VoiceUnavailable)), SpokenAnswer::No);
        assert_eq!(answer_from(Ok(Some(String::new()))), SpokenAnswer::No);
        assert_eq!(answer_from(Ok(Some("go ahead".into()))), SpokenAnswer::Yes);
    }

    struct Heard {
        partial: Option<String>,
        last: Result<Option<String>, VoiceUnavailable>,
    }

    impl VoiceInput for Heard {
        fn press_to_talk(&mut self) -> Result<(), VoiceUnavailable> {
            Ok(())
        }

        fn poll_partial(&mut self) -> Result<Option<String>, VoiceUnavailable> {
            Ok(self.partial.take())
        }

        fn release_and_transcribe(&mut self) -> Result<Option<String>, VoiceUnavailable> {
            std::mem::replace(&mut self.last, Ok(None))
        }
    }

    #[test]
    fn only_the_final_transcript_answers() {
        let mut voice = Heard {
            partial: Some("yes".into()),
            last: Ok(Some("yes, no wait".into())),
        };
        voice.press_to_talk().unwrap();
        assert_eq!(voice.poll_partial().unwrap().as_deref(), Some("yes"));
        assert_eq!(hear_answer(&mut voice), SpokenAnswer::No);

        let mut silent = Heard {
            partial: Some("yes".into()),
            last: Ok(None),
        };
        assert_eq!(hear_answer(&mut silent), SpokenAnswer::No);

        let mut broken = Heard {
            partial: None,
            last: Err(VoiceUnavailable),
        };
        assert_eq!(hear_answer(&mut broken), SpokenAnswer::No);

        let mut clear = Heard {
            partial: None,
            last: Ok(Some("Yeah, do it.".into())),
        };
        assert_eq!(hear_answer(&mut clear), SpokenAnswer::Yes);
    }
}
