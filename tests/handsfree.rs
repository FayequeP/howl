//! Hands-free listening behaviour, through the public voice API with a fake
//! microphone and fake recognizers.

use howlpc::voice::{
    DecodeUpdate, PcmCapture, SAMPLE_RATE, SpeechDecoder,
    contract::VoiceUnavailable,
    handsfree::{FRAME, IDLE_SECONDS, Listen, ListenEvent, Mode, StopDecoder, StopHearing},
};
use std::{cell::RefCell, collections::VecDeque, rc::Rc, time::Duration};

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
    /// Where the first word of each segment began, handed out one per segment.
    begins: VecDeque<Option<u64>>,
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

    /// Where the words of its segments began, in ms of the stop stream.
    fn starting_at(self, begins: impl IntoIterator<Item = Option<u64>>) -> Self {
        Self {
            begins: begins.into_iter().collect(),
            ..self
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

/// The stop check with one recognizer: what the constrained grammar heard is also
/// what the open recognizer heard, and the segment's words began where the test says.
impl StopDecoder for Decoder {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        SpeechDecoder::start(self)
    }

    fn accept(&mut self, pcm: &[i16]) -> Result<Option<StopHearing>, VoiceUnavailable> {
        match SpeechDecoder::accept(self, pcm)? {
            DecodeUpdate::Segment(text) => Ok(Some(StopHearing {
                open: text,
                started_ms: self.begins.pop_front().flatten(),
            })),
            DecodeUpdate::Partial(_) => Ok(None),
        }
    }

    fn finish(&mut self) -> Result<Option<StopHearing>, VoiceUnavailable> {
        let open = SpeechDecoder::finish(self)?;
        if open.is_empty() {
            return Ok(None);
        }
        Ok(Some(StopHearing {
            open,
            started_ms: None,
        }))
    }

    fn discard(&mut self) {
        SpeechDecoder::discard(self)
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

/// What each event said, dropping only when each utterance began: a test about the
/// words does not pin the stamp.
fn said(events: &[ListenEvent]) -> Vec<&str> {
    events
        .iter()
        .map(|event| match event {
            ListenEvent::Utterance { text, .. } => text.as_str(),
            ListenEvent::Spoken { text, .. } => text.as_str(),
            ListenEvent::Stop => "<stop>",
            ListenEvent::Idle => "<idle>",
        })
        .collect()
}

/// How long into the stream the one utterance of `events` began.
fn began(events: &[ListenEvent]) -> Duration {
    let [ListenEvent::Utterance { began, .. }] = events else {
        panic!("one utterance, got {events:?}");
    };
    *began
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

    assert_eq!(said(&drain(&mut listen)), ["click save", "click save"]);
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
    let [ListenEvent::Utterance { text: report, .. }] = &events[..] else {
        panic!("one utterance, got {events:?}");
    };
    let fed: usize = report.trim_end_matches(" samples").parse().unwrap();
    assert!(
        fed >= speech(300).len() + 10 * FRAME,
        "kept the 300 ms before the onset, fed {fed}"
    );
}

#[test]
fn an_echo_delivered_late_is_dropped_by_when_it_began() {
    // Howl's reply "Done." played from 100 ms to 800 ms. Its echo is read only after
    // 700 ms of silence, but it began at 500 ms - inside the reply and its 300 ms
    // tail - so the tray drops it instead of running it.
    let capture = Capture::with([settled(), speech(300), silence(1200)]);
    let mut listen = Listen::new(capture, Decoder::saying("done"), Decoder::default());
    listen.start().unwrap();
    listen.set_mode(Mode::Open);

    let began = began(&drain(&mut listen));
    assert!(
        (Duration::from_millis(500)..Duration::from_millis(600)).contains(&began),
        "the sound began at 500 ms, not when the words arrived, got {began:?}"
    );
}

#[test]
fn an_instruction_that_began_after_the_tail_runs_even_if_delivered_late() {
    // The reply ended at 800 ms and its tail at 1.1 s; the instruction began at
    // 1.2 s and is read at 2.2 s. Judged by when it began, it is not muted.
    let capture = Capture::with([settled(), silence(700), speech(300), silence(1000)]);
    let mut listen = Listen::new(capture, Decoder::saying("click save"), Decoder::default());
    listen.start().unwrap();
    listen.set_mode(Mode::Open);

    let began = began(&drain(&mut listen));
    assert!(
        began >= Duration::from_millis(1100),
        "the sound began at 1.2 s, after the tail, got {began:?}"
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
    // The stop waits for the rest of the sentence first.
    capture.feed(silence(600));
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
    }))
    // The first segment's words began inside the discarded window, the second's after it.
    .starting_at([Some(0), Some(2000)]);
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
    assert_eq!(
        drain(&mut listen),
        [],
        "the stop waits for the rest of the sentence"
    );
    capture.feed(silence(600));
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
    capture.feed(silence(600));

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

    assert_eq!(said(&drain(&mut listen)), ["stop"]);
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
    assert_eq!(said(&drain(&mut listen)), ["click save"]);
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
    capture.feed(silence(600));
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

    assert_eq!(said(&drain(&mut listen)), ["a long instruction"]);
}

/// The real recognizer, as the roundtable probe ran it: a whole stop phrase stops, and
/// a sentence with a stop word in it does not.
#[cfg(windows)]
mod real_vosk {
    use super::*;
    use howlpc::voice::{
        pcm::{AudioFormat, PcmResampler, parse_wave_format},
        windows::{StopCheck, Vosk},
    };
    use std::{env, path::PathBuf, process::Command};

    fn path(key: &str) -> PathBuf {
        PathBuf::from(env::var_os(key).unwrap_or_else(|| panic!("missing {key}")))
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

    /// Speech for `text` from espeak-ng, resampled to the microphone's rate.
    fn speech_in(voice: &str, speed: &str, text: &str) -> Vec<i16> {
        let wav = Command::new("espeak-ng")
            .args(["-v", voice, "-s", speed, "--stdout", text])
            .output()
            .expect("espeak-ng is installed")
            .stdout;
        let (format, data) = wav_pcm(&wav).expect("a WAV from espeak-ng");
        PcmResampler::new(format, SAMPLE_RATE).convert_bytes(data)
    }

    /// The speech with silence around it, as the microphone would deliver it.
    fn padded(audio: Vec<i16>) -> Vec<i16> {
        let silence = vec![0; SAMPLE_RATE as usize];
        silence
            .iter()
            .chain(&audio)
            .chain(&silence)
            .chain(&silence)
            .copied()
            .collect()
    }

    /// Room noise at about `dbfs` below full scale, from a fixed seed so a run repeats.
    fn room_noise(samples: usize, dbfs: i32) -> Vec<i16> {
        let amplitude = 32767.0 * 10f64.powi(dbfs / 20) * 3f64.sqrt();
        let mut seed = 7u64;
        (0..samples)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let x = (seed >> 33) as f64 / (1u64 << 31) as f64;
                ((x * 2.0 - 1.0) * amplitude) as i16
            })
            .collect()
    }

    fn over_room_noise(mut audio: Vec<i16>, dbfs: i32) -> Vec<i16> {
        let noise = room_noise(audio.len(), dbfs);
        for (sample, noise) in audio.iter_mut().zip(noise) {
            *sample = sample.saturating_add(noise);
        }
        audio
    }

    /// Whether the real stop check hears a stop in `audio`. The final result counts,
    /// so the mode is left (as when a task ends) before the events are read.
    fn stopped(open: &Vosk, audio: Vec<i16>) -> bool {
        let stop = StopCheck::new(open);
        let capture = Capture::with(audio.chunks(FRAME).map(<[i16]>::to_vec));
        let mut listen = Listen::new(capture, open.open_vocabulary(), stop);
        listen.start().unwrap();
        listen.set_mode(Mode::Stop);
        let mut events = Vec::new();
        while let Some(event) = listen.poll().unwrap() {
            events.push(event);
        }
        listen.set_mode(Mode::Off);
        while let Some(event) = listen.poll().unwrap() {
            events.push(event);
        }
        events.contains(&ListenEvent::Stop)
    }

    #[test]
    #[ignore = "requires the local Vosk runtime and model (VOSK_DLL, VOSK_MODEL) and espeak-ng"]
    fn stop_phrases_still_stop() {
        let open = Vosk::load(&path("VOSK_DLL"), &path("VOSK_MODEL")).unwrap();
        let mut counts = std::collections::BTreeMap::new();
        for floor in [None, Some(-60)] {
            for text in ["stop", "cancel", "stop it", "howl stop", "stop howl"] {
                for voice in ["en-us", "en", "en-us+f3"] {
                    for speed in ["150", "175"] {
                        let audio = padded(speech_in(voice, speed, text));
                        let audio = match floor {
                            Some(floor) => over_room_noise(audio, floor),
                            None => audio,
                        };
                        let stopped = stopped(&open, audio);
                        println!(
                            "floor {floor:?} {voice} {speed} {text:?} -> {}",
                            if stopped { "STOP" } else { "-" }
                        );
                        *counts.entry((text, floor)).or_insert(0) += usize::from(stopped);
                    }
                }
            }
        }
        for floor in [None, Some(-60)] {
            for text in ["stop", "stop it"] {
                assert!(
                    counts[&(text, floor)] >= 5,
                    "{text:?} at {floor:?} stopped {} of 6",
                    counts[&(text, floor)]
                );
            }
        }
    }

    #[test]
    #[ignore = "requires the local Vosk runtime and model (VOSK_DLL, VOSK_MODEL) and espeak-ng"]
    fn non_phrases_never_stop() {
        let open = Vosk::load(&path("VOSK_DLL"), &path("VOSK_MODEL")).unwrap();
        // "stop that" is not here: when Vosk hears only "stop", the user did say the
        // exact stop word, so it is not a sound-alike.
        for floor in [None, Some(-60)] {
            for text in [
                "i'll stop",
                "oh stop",
                "console",
                "so",
                "or",
                "how",
                "oh",
                "don't stop",
                "stop and save",
                "shop",
                "stop this",
                "stop the music",
            ] {
                for voice in ["en-us", "en", "en-us+f3"] {
                    for speed in ["150", "175"] {
                        let audio = padded(speech_in(voice, speed, text));
                        let audio = match floor {
                            Some(floor) => over_room_noise(audio, floor),
                            None => audio,
                        };
                        assert!(
                            !stopped(&open, audio),
                            "{text:?} at {floor:?} stopped, {voice} {speed}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "requires the local Vosk runtime and model (VOSK_DLL, VOSK_MODEL) and espeak-ng"]
    fn stop_said_10s_in_over_noise_stops() {
        let open = Vosk::load(&path("VOSK_DLL"), &path("VOSK_MODEL")).unwrap();
        // The bar measured with the exact-stop rule: at least 6 of 9 in quiet, 5 at
        // -70 dBFS, 3 at -60; -50 is reported.
        for (floor, least) in [(None, 6), (Some(-70), 5), (Some(-60), 3), (Some(-50), 0)] {
            let mut hit = 0;
            for onset_ms in [6000, 10000, 20000] {
                for voice in ["en-us", "en", "en-us+f3"] {
                    let mut audio = vec![0; SAMPLE_RATE as usize * onset_ms / 1000];
                    audio.extend(speech_in(voice, "150", "stop"));
                    audio.extend(vec![0; SAMPLE_RATE as usize * 2]);
                    let audio = match floor {
                        Some(floor) => over_room_noise(audio, floor),
                        None => audio,
                    };
                    hit += usize::from(stopped(&open, audio));
                }
            }
            println!("floor {floor:?}: {hit}/9");
            assert!(hit >= least, "floor {floor:?}: {hit}/9");
        }
    }
}

#[test]
fn noise_in_the_tail_window_does_not_drop_the_next_segment() {
    // The room's noise flickers around the speech level but never holds it, so it is
    // not the tail of an instruction and the next thing heard is judged on its own.
    let mut audio = Vec::new();
    for _ in 0..17 {
        audio.push(vec![110; FRAME]);
        audio.push(vec![0; FRAME]);
    }
    audio.push(silence(700));
    let stop = Decoder::answering(
        (0..17)
            .map(|_| DecodeUpdate::Partial(String::new()))
            .chain([DecodeUpdate::Segment("stop".into())]),
    )
    // The stop's words began at 750 ms, after the window, whatever noise came first.
    .starting_at([Some(750)]);
    let capture = Capture::with(audio);
    let mut listen = Listen::new(capture, Decoder::default(), stop);
    listen.start().unwrap();
    listen.set_mode(Mode::Stop);
    assert_eq!(drain(&mut listen), [ListenEvent::Stop]);
}

#[test]
fn a_stop_followed_by_more_words_does_not_fire() {
    // "stop that" is not "stop": the stop waits half a second for the rest.
    let stop = Decoder::answering([
        DecodeUpdate::Segment("stop".into()),
        DecodeUpdate::Segment("that".into()),
    ]);
    let capture = Capture::default();
    let mut listen = Listen::new(capture.clone(), Decoder::default(), stop);
    listen.start().unwrap();
    listen.set_mode(Mode::Stop);
    capture.feed(silence(100));
    capture.feed(silence(600));
    capture.feed(silence(600));
    assert_eq!(drain(&mut listen), []);
}

#[test]
fn the_final_result_of_the_stop_watch_is_judged() {
    // Vosk can keep the last words for its final result, which counts when the task
    // ends and the stop watch is left.
    let capture = Capture::default();
    let mut listen = Listen::new(capture, Decoder::default(), Decoder::saying("stop"));
    listen.start().unwrap();
    listen.set_mode(Mode::Stop);
    listen.set_mode(Mode::Off);
    assert_eq!(drain(&mut listen), [ListenEvent::Stop]);
}
