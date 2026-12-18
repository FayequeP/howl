//! Hands-free listening behaviour, through the public voice API with a fake
//! microphone and fake recognizers.

use howlpc::voice::{
    DecodeUpdate, PcmCapture, SAMPLE_RATE, SpeechDecoder,
    contract::VoiceUnavailable,
    handsfree::{FRAME, IDLE_SECONDS, Listen, ListenEvent, Mode},
};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

/// A microphone the test feeds.
#[derive(Default, Clone)]
struct Capture {
    waiting: Rc<RefCell<VecDeque<Vec<i16>>>>,
}

impl Capture {
    fn with(chunks: impl IntoIterator<Item = Vec<i16>>) -> Self {
        let capture = Self::default();
        for chunk in chunks {
            capture.feed(chunk);
        }
        capture
    }

    fn feed(&self, chunk: Vec<i16>) {
        self.waiting.borrow_mut().push_back(chunk);
    }
}

impl PcmCapture for Capture {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        Ok(())
    }

    fn read(&mut self) -> Result<Option<Vec<i16>>, VoiceUnavailable> {
        Ok(self.waiting.borrow_mut().pop_front())
    }

    fn stop(&mut self) -> Result<(), VoiceUnavailable> {
        Ok(())
    }

    fn discard(&mut self) {
        self.waiting.borrow_mut().clear();
    }
}

#[derive(Default)]
struct Decoder {
    updates: VecDeque<DecodeUpdate>,
    final_text: String,
    started: usize,
    finished: usize,
    discarded: usize,
    accepted: Vec<i16>,
    count: bool,
}

impl Decoder {
    fn saying(final_text: &str) -> Self {
        Self {
            final_text: final_text.into(),
            ..Self::default()
        }
    }

    /// Reports how much audio it was fed instead of words, so a test can see it.
    fn counting() -> Self {
        Self {
            count: true,
            ..Self::default()
        }
    }

    fn answering(updates: impl IntoIterator<Item = DecodeUpdate>) -> Self {
        Self {
            updates: updates.into_iter().collect(),
            ..Self::default()
        }
    }
}

impl SpeechDecoder for Decoder {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        self.started += 1;
        Ok(())
    }

    fn accept(&mut self, pcm: &[i16]) -> Result<DecodeUpdate, VoiceUnavailable> {
        self.accepted.extend_from_slice(pcm);
        Ok(self
            .updates
            .pop_front()
            .unwrap_or(DecodeUpdate::Partial(String::new())))
    }

    fn finish(&mut self) -> Result<String, VoiceUnavailable> {
        self.finished += 1;
        Ok(if self.count {
            format!("{} samples", self.accepted.len())
        } else {
            self.final_text.clone()
        })
    }

    fn discard(&mut self) {
        self.discarded += 1;
    }
}

/// Loud speech, as the detector hears it.
fn speech(ms: usize) -> Vec<i16> {
    vec![12_000; SAMPLE_RATE as usize * ms / 1000]
}

/// Quiet room tone.
fn silence(ms: usize) -> Vec<i16> {
    vec![0; SAMPLE_RATE as usize * ms / 1000]
}

/// The settle window after the microphone opens, then room tone.
/// The settle window after the microphone opens, plus room tone.
fn settled() -> Vec<i16> {
    silence(500)
}

/// A stop decoder's answers: five quiet partials, one per 100 ms chunk of the settle
/// window, then `updates`.
fn after_settle(updates: impl IntoIterator<Item = DecodeUpdate>) -> Decoder {
    Decoder::answering(
        (0..5)
            .map(|_| DecodeUpdate::Partial(String::new()))
            .chain(updates),
    )
}

fn drain(listen: &mut Listen<Capture, Decoder, Decoder>) -> Vec<ListenEvent> {
    let mut events = Vec::new();
    while let Some(event) = listen.poll().expect("the fake microphone never fails") {
        events.push(event);
    }
    events
}

#[test]
fn an_open_microphone_sends_each_utterance_it_hears() {
    let capture = Capture::with([
        settled(),
        silence(100),
        speech(300),
        silence(1000),
        speech(300),
        silence(1000),
    ]);
    let open = Decoder::saying("click save");
    let mut listen = Listen::new(capture, open, Decoder::default());
    listen.start().unwrap();
    listen.set_mode(Mode::Open);

    assert_eq!(
        drain(&mut listen),
        [
            ListenEvent::Utterance("click save".into()),
            ListenEvent::Utterance("click save".into()),
        ]
    );
}

#[test]
fn audio_right_after_the_microphone_opens_is_not_an_instruction() {
    let capture = Capture::with([speech(250), silence(1000)]);
    let open = Decoder::saying("click save");
    let mut listen = Listen::new(capture, open, Decoder::default());
    listen.start().unwrap();
    listen.set_mode(Mode::Open);

    assert_eq!(drain(&mut listen), []);
}

#[test]
fn the_start_of_an_utterance_is_kept_from_just_before_it_was_heard() {
    let capture = Capture::with([settled(), silence(400), speech(300), silence(1000)]);
    let open = Decoder::counting();
    let mut listen = Listen::new(capture, open, Decoder::default());
    listen.start().unwrap();
    listen.set_mode(Mode::Open);

    let events = drain(&mut listen);
    let [ListenEvent::Utterance(report)] = &events[..] else {
        panic!("one utterance, got {events:?}");
    };
    let fed: usize = report.trim_end_matches(" samples").parse().unwrap();
    assert!(
        fed >= speech(300).len() + 10 * FRAME,
        "kept the 300 ms before the onset, fed {fed}"
    );
}

#[test]
fn the_tail_of_the_instruction_that_started_the_task_is_not_a_stop() {
    // The microphone opens for the stop watch right after the user let go of the
    // shortcut; what they were still saying must not stop the task it just started.
    let stop = after_settle([
        DecodeUpdate::Segment("stop".into()),
        DecodeUpdate::Segment("stop".into()),
    ]);
    let capture = Capture::default();
    let mut listen = Listen::new(capture.clone(), Decoder::default(), stop);
    listen.start().unwrap();
    listen.set_mode(Mode::Stop);
    for _ in 0..4 {
        capture.feed(silence(100));
    }
    assert_eq!(drain(&mut listen), [], "the first half second is dropped");

    for _ in 0..3 {
        capture.feed(silence(100));
    }
    assert_eq!(drain(&mut listen), [ListenEvent::Stop]);
}

#[test]
fn a_segment_cut_by_the_tail_discard_is_dropped_whole() {
    // The first segment began inside the half second thrown away after the mode
    // changed, so it is dropped whole rather than cut down to its second half, which
    // could turn "don't stop" into "stop".
    let stop = Decoder::answering((0..6).map(|n| match n {
        4 | 5 => DecodeUpdate::Segment("stop".into()),
        _ => DecodeUpdate::Partial(String::new()),
    }));
    let capture = Capture::default();
    let mut listen = Listen::new(capture.clone(), Decoder::default(), stop);
    listen.start().unwrap();
    listen.set_mode(Mode::Stop);
    // Speech in the discard window: the segment it runs into is dropped whole.
    for _ in 0..4 {
        capture.feed(speech(100));
    }
    // This chunk straddles the end of the discard window.
    capture.feed(silence(200));
    assert_eq!(drain(&mut listen), [], "a cut segment is no stop");
    capture.feed(silence(100));
    assert_eq!(drain(&mut listen), [ListenEvent::Stop]);
}

#[test]
fn saying_stop_while_a_task_runs_stops_it() {
    let stop = after_settle([
        DecodeUpdate::Partial("stop".into()),
        DecodeUpdate::Segment("stop the music".into()),
        DecodeUpdate::Segment("howl".into()),
        DecodeUpdate::Segment("howl stop".into()),
    ]);
    let capture = Capture::default();
    let mut listen = Listen::new(capture.clone(), Decoder::default(), stop);
    listen.start().unwrap();
    listen.set_mode(Mode::Stop);
    for _ in 0..10 {
        capture.feed(silence(100));
    }

    // Only the whole stop phrase stops; "stop the music" and "howl" do not.
    assert_eq!(drain(&mut listen), [ListenEvent::Stop]);
}

#[test]
fn stop_is_ignored_when_no_task_runs() {
    // With no command running the microphone, if open at all, hears instructions:
    // "stop" is just a word it sends on, never a stop.
    let capture = Capture::with([settled(), speech(300), silence(800)]);
    let open = Decoder::saying("stop");
    let mut listen = Listen::new(capture, open, Decoder::default());
    listen.start().unwrap();
    listen.set_mode(Mode::Open);

    assert_eq!(drain(&mut listen), [ListenEvent::Utterance("stop".into())]);
}

#[test]
fn an_utterance_ends_after_700ms_of_silence() {
    let capture = Capture::with([settled(), speech(300), silence(690)]);
    let mut listen = Listen::new(
        capture.clone(),
        Decoder::saying("click save"),
        Decoder::default(),
    );
    listen.start().unwrap();
    listen.set_mode(Mode::Open);
    assert_eq!(drain(&mut listen), [], "690 ms is not yet 700");

    capture.feed(silence(30));
    assert_eq!(
        drain(&mut listen),
        [ListenEvent::Utterance("click save".into())]
    );
}

#[test]
fn the_open_mic_closes_after_30s_idle() {
    let quiet: Vec<Vec<i16>> = [settled()]
        .into_iter()
        .chain((0..30).map(|_| silence(1000)))
        .chain([silence(1000)])
        .collect();
    let capture = Capture::with(quiet);
    let mut listen = Listen::new(capture, Decoder::saying("unused"), Decoder::default());
    listen.start().unwrap();
    listen.set_mode(Mode::Open);

    assert_eq!(drain(&mut listen), [ListenEvent::Idle]);
    assert_eq!(IDLE_SECONDS, 30);
}

#[test]
fn changing_mode_forgets_the_utterance_it_was_hearing() {
    let capture = Capture::with([settled(), speech(300), silence(100)]);
    let open = Decoder::saying("half a sentence");
    let stop = after_settle([DecodeUpdate::Segment("stop".into())]);
    let mut listen = Listen::new(capture.clone(), open, stop);
    listen.start().unwrap();
    listen.set_mode(Mode::Open);
    assert_eq!(drain(&mut listen), []);

    listen.set_mode(Mode::Stop);
    for _ in 0..6 {
        capture.feed(silence(100));
    }
    assert_eq!(drain(&mut listen), [ListenEvent::Stop]);
}

#[test]
fn an_utterance_cut_at_thirty_seconds_is_still_sent() {
    let long: Vec<Vec<i16>> = [settled()]
        .into_iter()
        .chain((0..31).map(|_| speech(1000)))
        .collect();
    let capture = Capture::with(long);
    let open = Decoder::saying("a long instruction");
    let mut listen = Listen::new(capture, open, Decoder::default());
    listen.start().unwrap();
    listen.set_mode(Mode::Open);

    assert_eq!(
        drain(&mut listen),
        [ListenEvent::Utterance("a long instruction".into())]
    );
}

/// The real recognizer, as the roundtable probe ran it: a whole stop phrase stops, and
/// a sentence with a stop word in it does not.
#[cfg(windows)]
mod real_vosk {
    use super::*;
    use howlpc::voice::{
        pcm::{AudioFormat, PcmResampler, parse_wave_format},
        windows::Vosk,
    };
    use std::{env, path::PathBuf, process::Command};

    fn path(key: &str) -> PathBuf {
        PathBuf::from(env::var_os(key).unwrap_or_else(|| panic!("missing {key}")))
    }

    /// The PCM of a WAV written by espeak-ng, resampled to the microphone's rate.
    fn speech(text: &str) -> Vec<i16> {
        let wav = Command::new("espeak-ng")
            .args(["-v", "en-us", "-s", "150", "--stdout", text])
            .output()
            .expect("espeak-ng is installed")
            .stdout;
        let (format, data) = wav_pcm(&wav).expect("a WAV from espeak-ng");
        PcmResampler::new(format, SAMPLE_RATE).convert_bytes(data)
    }

    fn wav_pcm(wav: &[u8]) -> Option<(AudioFormat, &[u8])> {
        if wav.get(..4)? != b"RIFF" || wav.get(8..12)? != b"WAVE" {
            return None;
        }
        let mut format = None;
        let mut at = 12;
        while at + 8 <= wav.len() {
            let id = wav.get(at..at + 4)?;
            let size = u32::from_le_bytes(wav.get(at + 4..at + 8)?.try_into().ok()?) as usize;
            let body = wav.get(at + 8..at + 8 + size)?;
            let field = |n: usize| body.get(n..n + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
            match id {
                b"fmt " => {
                    format = parse_wave_format(
                        field(0)?,
                        field(2)?,
                        u32::from_le_bytes(body.get(4..8)?.try_into().ok()?),
                        field(14)?,
                        field(12)?,
                        None,
                    );
                }
                b"data" => return format.map(|format| (format, body)),
                _ => {}
            }
            at += 8 + size + (size & 1);
        }
        None
    }

    #[test]
    #[ignore = "requires the local Vosk runtime and model (VOSK_DLL, VOSK_MODEL) and espeak-ng"]
    fn the_real_recognizer_only_stops_on_a_whole_stop_phrase() {
        let open = Vosk::load(&path("VOSK_DLL"), &path("VOSK_MODEL")).unwrap();
        let silence = vec![0; SAMPLE_RATE as usize];
        for (text, stops) in [("stop", true), ("stop the music", false)] {
            let mut audio = silence.clone();
            audio.extend(speech(text));
            audio.extend(&silence);
            audio.extend(&silence);
            let capture = Capture::with(audio.chunks(FRAME).map(<[i16]>::to_vec));
            let mut listen = Listen::new(capture, open.open_vocabulary(), open.open_vocabulary());
            listen.start().unwrap();
            listen.set_mode(Mode::Stop);
            let mut events = Vec::new();
            while let Some(event) = listen.poll().unwrap() {
                events.push(event);
            }
            assert_eq!(
                events.contains(&ListenEvent::Stop),
                stops,
                "{text:?} -> {events:?}"
            );
        }
    }
}
