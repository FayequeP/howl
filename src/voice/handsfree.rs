//! Hands-free listening: an open microphone that sends each utterance it hears, and a
//! spoken stop for a command that is already running.
//!
//! Audio is decoded offline on this PC. Nothing here records to a file or sends audio
//! anywhere: frames live in memory until they are decoded.

use std::{collections::VecDeque, mem, time::Duration};

use super::{
    contract::VoiceUnavailable,
    mic_check::{SPEECH_LEVEL_THRESHOLD, pcm_level_percent},
    streaming::{MAX_SECONDS, PcmCapture, SAMPLE_RATE, SpeechDecoder},
};

/// What stops a running command when it is said on its own. The stop check runs on an
/// open-vocabulary transcript and compares the whole utterance with these, so a stop
/// word inside a longer sentence never matches.
pub const STOP_PHRASES: [&str; 5] = ["stop", "cancel", "howl stop", "stop howl", "stop it"];

/// A frame of audio the level is measured over: 30 ms.
pub const FRAME: usize = SAMPLE_RATE as usize * 30 / 1000;
/// Voice this long starts an utterance, so a click or a cough does not.
const ONSET_SAMPLES: usize = SAMPLE_RATE as usize * 90 / 1000;
/// Silence this long ends one.
const END_SAMPLES: usize = SAMPLE_RATE as usize * 700 / 1000;
/// Audio kept from just before an utterance starts, so its first sound is not cut.
const PRE_ROLL_FRAMES: usize = 10;
/// Audio ignored right after the microphone starts for a new mode, so the tail of
/// whatever was being said when it opened is not taken as a new instruction. The stop
/// check keeps it, but drops a segment whose words began inside it.
const SETTLE_SAMPLES: usize = SAMPLE_RATE as usize * 500 / 1000;
/// Quiet this long closes the open microphone.
pub const IDLE_SECONDS: u64 = 30;
/// A heard stop waits this long for more words before it fires, so "stop that" is
/// not taken for "stop".
const STOP_HOLD_SAMPLES: usize = SAMPLE_RATE as usize / 2;

/// Whether `utterance`, one complete thing heard while a command runs, is a stop
/// command and nothing else. It is compared whole, after lowercasing and trimming
/// spaces and `. , ! ?`, so a stop word inside a longer sentence ("stop the music",
/// "don't stop") never stops.
pub fn is_stop_phrase(utterance: &str) -> bool {
    let heard = utterance
        .trim()
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ',' | '!' | '?'));
    let heard = heard.to_lowercase();
    !heard.is_empty() && STOP_PHRASES.contains(&heard.as_str())
}

/// What the stop check heard in one segment of open-vocabulary speech.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StopHearing {
    /// The whole utterance the open recognizer heard.
    pub open: String,
    /// When its first word began, in ms of the stop stream.
    pub started_ms: Option<u64>,
}

impl StopHearing {
    /// A stop: the open transcript is exactly one of the stop phrases. Sound-alikes
    /// never stop, so some real stops are missed.
    pub fn is_stop(&self) -> bool {
        is_stop_phrase(&self.open)
    }
}

/// The stop check's decoder: an open-vocabulary recognizer, in the platform's words.
pub trait StopDecoder {
    fn start(&mut self) -> Result<(), VoiceUnavailable>;
    fn accept(&mut self, pcm: &[i16]) -> Result<Option<StopHearing>, VoiceUnavailable>;
    fn finish(&mut self) -> Result<Option<StopHearing>, VoiceUnavailable>;
    fn discard(&mut self);
}

/// An exact stop phrase heard, waiting to see whether more words follow during the
/// hold: "stop" then "the music" is one utterance, not a stop.
#[derive(Clone, Debug, PartialEq, Eq)]
struct HeldStop {
    /// The stream position when it was heard.
    at: usize,
    text: String,
    began: Duration,
}

/// What the listener should do with the audio it hears.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// The microphone is closed.
    #[default]
    Off,
    /// The hands-free microphone is open: each utterance is decoded as an instruction.
    Open,
    /// A command runs: only a stop phrase matters.
    Stop,
    /// A hands-free session with a command running: the stop watch, and every other
    /// word is offered to the task as a correction.
    Live,
}

/// How the voice activity detector reads one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speech {
    /// Nothing is being said.
    Quiet,
    /// An utterance just began; feed the kept audio and this frame to the decoder.
    Start,
    /// An utterance goes on, speech or the short silence that may end it.
    Continue,
    /// Silence long enough ended the utterance.
    End,
}

/// Loudness-based voice activity detection. It counts samples, so any frame size
/// reads the same: 90 ms of voice starts an utterance and 700 ms of silence ends it.
#[derive(Debug, Default)]
pub struct VoiceActivity {
    voiced: usize,
    silent: usize,
    speaking: bool,
}

impl VoiceActivity {
    pub fn push(&mut self, frame: &[i16]) -> Speech {
        let voiced = pcm_level_percent(frame) >= SPEECH_LEVEL_THRESHOLD;
        match (self.speaking, voiced) {
            (false, true) => {
                self.voiced += frame.len();
                if self.voiced < ONSET_SAMPLES {
                    return Speech::Quiet;
                }
                self.speaking = true;
                self.silent = 0;
                Speech::Start
            }
            (false, false) => {
                self.voiced = 0;
                Speech::Quiet
            }
            (true, true) => {
                self.silent = 0;
                Speech::Continue
            }
            (true, false) => {
                self.silent += frame.len();
                if self.silent < END_SAMPLES {
                    Speech::Continue
                } else {
                    self.reset();
                    Speech::End
                }
            }
        }
    }

    pub fn speaking(&self) -> bool {
        self.speaking
    }

    /// The voiced samples that started the current utterance: its sound began this
    /// many samples before the end of the frame that started it.
    pub fn voiced(&self) -> usize {
        self.voiced
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// One complete thing heard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListenEvent {
    /// A complete instruction utterance, ready to send like push-to-talk's, and how
    /// long into the stream its sound began: the words arrive later than the sound.
    Utterance { text: String, began: Duration },
    /// A stop phrase was said on its own.
    Stop,
    /// What was said while a command runs, when it was not a stop phrase: the words
    /// a hands-free session offers the running task as a correction, and how long
    /// into the stream their sound began.
    Spoken { text: String, began: Duration },
    /// Nothing was said for [`IDLE_SECONDS`] while the microphone was open.
    Idle,
}

/// Listens on one microphone, in one [`Mode`] at a time.
///
/// In [`Mode::Open`] the voice activity detector cuts the audio into utterances and
/// each one is decoded as an instruction. In [`Mode::Stop`] every frame goes to an
/// open-vocabulary recognizer, and a segment that is exactly one of the stop phrases
/// stops the command. The microphone stays open across modes; the caller changes
/// the mode when the tray's state changes.
pub struct Listen<C, O, S> {
    capture: C,
    open: O,
    stop: S,
    vad: VoiceActivity,
    mode: Mode,
    carry: Vec<i16>,
    pre_roll: VecDeque<Vec<i16>>,
    events: VecDeque<ListenEvent>,
    /// Samples of the open microphone still to drop before listening.
    settle: usize,
    /// Quiet samples since the last speech with the microphone open.
    idle: usize,
    /// Samples fed to the stop recognizer since the mode changed, and the stop it
    /// last heard, waiting on the rest of the sentence.
    fed: usize,
    pending_stop: Option<HeldStop>,
    /// Samples fed to the open recognizer for this utterance.
    utterance: usize,
    /// Samples taken in this mode, dropped or heard, so an utterance can be stamped
    /// with where its sound began in the stream.
    heard: usize,
    /// Where the sound of the utterance being heard began, in samples.
    utterance_began: usize,
    /// The open microphone's session: it changes when the mic closed and reopened.
    session: u64,
    stop_started: bool,
    stopped: bool,
    idle_sent: bool,
}

impl<C: PcmCapture, O: SpeechDecoder, S: StopDecoder> Listen<C, O, S> {
    pub fn new(capture: C, open: O, stop: S) -> Self {
        Self {
            capture,
            open,
            stop,
            vad: VoiceActivity::default(),
            mode: Mode::Off,
            carry: Vec::new(),
            pre_roll: VecDeque::new(),
            events: VecDeque::new(),
            settle: 0,
            idle: 0,
            fed: 0,
            pending_stop: None,
            utterance: 0,
            heard: 0,
            utterance_began: 0,
            session: 0,
            stop_started: false,
            stopped: false,
            idle_sent: false,
        }
    }

    /// Open the microphone.
    pub fn start(&mut self) -> Result<(), VoiceUnavailable> {
        self.capture.start()
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Listen for `mode` from now on. A change forgets what the other mode heard,
    /// settling a stop that was still waiting or only in the recognizer's final result.
    pub fn set_mode(&mut self, mode: Mode) {
        if mode == self.mode {
            return;
        }
        let settled = self.settle_stop();
        self.mode = mode;
        self.forget();
        if let Some(event) = settled {
            self.events.push_back(event);
        }
        if mode != Mode::Off {
            self.settle = SETTLE_SAMPLES;
        }
    }

    /// The open microphone's session. It changes when the microphone closes and
    /// reopens, even when the mode looks the same both times: words heard under the
    /// old session belong to a microphone that is gone, so the segment in progress
    /// is dropped rather than delivered as the new session's.
    pub fn set_session(&mut self, session: u64) {
        if std::mem::replace(&mut self.session, session) == session {
            return;
        }
        self.open.discard();
        self.vad.reset();
        self.carry.clear();
        self.pre_roll.clear();
        self.utterance = 0;
        self.utterance_began = 0;
        self.events
            .retain(|event| !matches!(event, ListenEvent::Utterance { .. }));
    }

    /// Leaving the stop watch: the recognizer's final result is judged, and a stop
    /// still waiting for the rest of its sentence is forgotten with the mode.
    fn settle_stop(&mut self) -> Option<ListenEvent> {
        if !matches!(self.mode, Mode::Stop | Mode::Live) {
            return None;
        }
        self.pending_stop = None;
        let hearing = self.stop.finish().ok().flatten()?;
        hearing.is_stop().then_some(ListenEvent::Stop)
    }

    fn forget(&mut self) {
        self.vad.reset();
        self.carry.clear();
        self.pre_roll.clear();
        self.events.clear();
        self.settle = 0;
        self.idle = 0;
        self.fed = 0;
        self.pending_stop = None;
        self.utterance = 0;
        self.heard = 0;
        self.utterance_began = 0;
        self.stop_started = false;
        self.stopped = false;
        self.idle_sent = false;
        self.open.discard();
        self.stop.discard();
    }

    /// Reads what the microphone has and reports at most one event, keeping the rest
    /// for the next call. Reads nothing more once it has one.
    pub fn poll(&mut self) -> Result<Option<ListenEvent>, VoiceUnavailable> {
        if let Some(event) = self.events.pop_front() {
            return Ok(Some(event));
        }
        while let Some(pcm) = self.capture.read()? {
            match self.mode {
                Mode::Off => {}
                Mode::Stop | Mode::Live => self.accept_stop(&pcm)?,
                Mode::Open => {
                    let pcm = self.after_settle(&pcm);
                    self.accept_open(pcm)?;
                }
            }
            if let Some(event) = self.events.pop_front() {
                return Ok(Some(event));
            }
        }
        Ok(None)
    }

    /// The audio left once the settle window after a mode change has passed.
    fn after_settle<'a>(&mut self, pcm: &'a [i16]) -> &'a [i16] {
        let drop = self.settle.min(pcm.len());
        self.settle -= drop;
        // The settle window is part of the stream too: the stamp must count it.
        self.heard += drop;
        &pcm[drop..]
    }

    fn accept_stop(&mut self, pcm: &[i16]) -> Result<(), VoiceUnavailable> {
        if pcm.is_empty() {
            return Ok(());
        }
        if !self.stop_started {
            self.stop.start()?;
            self.stop_started = true;
        }
        self.settle = self.settle.saturating_sub(pcm.len());
        self.fed += pcm.len();
        if let Some(hearing) = self.stop.accept(pcm)? {
            // More words settle a stop that was waiting: "stop that" is not "stop".
            // In Live they are kept with it, as the one utterance that was heard.
            let held = if hearing.open.is_empty() {
                None
            } else {
                self.pending_stop.take()
            };
            // Only a segment that actually overlaps the settle window is dropped: its
            // words began before the window ended, so it may hold the tail of what was
            // said before. A segment whose words begin later is judged on its own,
            // whatever noise came before it.
            let settled_ms = (SETTLE_SAMPLES * 1000 / SAMPLE_RATE as usize) as u64;
            let cut = hearing.started_ms.is_some_and(|ms| ms < settled_ms);
            if !cut && !self.stopped {
                // Without word timings, the segment's end is the only time known,
                // and it errs late, never early.
                let began = Duration::from_millis(
                    hearing
                        .started_ms
                        .unwrap_or((self.fed * 1000 / SAMPLE_RATE as usize) as u64),
                );
                if hearing.is_stop() {
                    self.pending_stop = Some(HeldStop {
                        at: self.fed,
                        text: hearing.open,
                        began,
                    });
                } else if self.mode == Mode::Live && !hearing.open.is_empty() {
                    // Not a stop: a hands-free session hands it to the running task
                    // as a correction, with the stop it followed, if any.
                    let (text, began) = match held {
                        Some(held) => (format!("{} {}", held.text, hearing.open), held.began),
                        None => (hearing.open, began),
                    };
                    self.events.push_back(ListenEvent::Spoken { text, began });
                }
            }
        }
        let held_too_long = self
            .pending_stop
            .as_ref()
            .is_some_and(|held| self.fed > held.at + STOP_HOLD_SAMPLES);
        if held_too_long {
            self.pending_stop = None;
            self.stopped = true;
            self.events.push_back(ListenEvent::Stop);
        }
        Ok(())
    }

    fn accept_open(&mut self, pcm: &[i16]) -> Result<(), VoiceUnavailable> {
        self.carry.extend_from_slice(pcm);
        while self.carry.len() >= FRAME {
            let frame: Vec<i16> = self.carry.drain(..FRAME).collect();
            self.heard += frame.len();
            match self.vad.push(&frame) {
                Speech::Quiet => {
                    self.idle = self.idle.saturating_add(frame.len());
                    if self.idle >= SAMPLE_RATE as usize * IDLE_SECONDS as usize && !self.idle_sent
                    {
                        self.idle_sent = true;
                        self.events.push_back(ListenEvent::Idle);
                    }
                    self.keep(frame);
                }
                Speech::Start => {
                    self.idle = 0;
                    self.idle_sent = false;
                    self.open.start()?;
                    self.utterance = 0;
                    // The voiced run that started this utterance is contiguous, so
                    // its first sample is where the sound began.
                    self.utterance_began = self.heard - self.vad.voiced();
                    for buffered in mem::take(&mut self.pre_roll) {
                        self.feed_open(&buffered)?;
                    }
                    self.feed_open(&frame)?;
                }
                Speech::Continue => self.feed_open(&frame)?,
                Speech::End => {
                    self.feed_open(&frame)?;
                    self.finish_open()?;
                }
            }
        }
        Ok(())
    }

    fn keep(&mut self, frame: Vec<i16>) {
        if self.pre_roll.len() == PRE_ROLL_FRAMES {
            self.pre_roll.pop_front();
        }
        self.pre_roll.push_back(frame);
    }

    fn feed_open(&mut self, frame: &[i16]) -> Result<(), VoiceUnavailable> {
        self.utterance += frame.len();
        self.open.accept(frame)?;
        if self.utterance >= SAMPLE_RATE as usize * MAX_SECONDS as usize {
            self.finish_open()?;
        }
        Ok(())
    }

    fn finish_open(&mut self) -> Result<(), VoiceUnavailable> {
        let text = self.open.finish()?;
        self.open.discard();
        self.vad.reset();
        self.idle = 0;
        self.idle_sent = false;
        self.utterance = 0;
        self.pre_roll.clear();
        let began = Duration::from_secs_f64(self.utterance_began as f64 / SAMPLE_RATE as f64);
        self.utterance_began = 0;
        let text = text.trim();
        if !text.is_empty() {
            self.events.push_back(ListenEvent::Utterance {
                text: text.to_owned(),
                began,
            });
        }
        Ok(())
    }

    /// Forget how long it has been quiet: the automatic close of an open microphone
    /// starts over. A session that keeps listening consumes the idle report this
    /// way, so the ordinary close works again once it ends.
    pub fn reset_idle(&mut self) {
        self.idle = 0;
        self.idle_sent = false;
    }

    /// Release the microphone and forget what was heard.
    pub fn cancel(&mut self) {
        self.capture.discard();
        self.forget();
        self.mode = Mode::Off;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::DecodeUpdate;

    #[test]
    fn only_an_exact_stop_phrase_stops() {
        for heard in [
            "stop",
            "Stop!",
            "cancel.",
            "howl stop",
            "stop howl",
            "stop it",
        ] {
            let hearing = StopHearing {
                open: heard.into(),
                started_ms: Some(2000),
            };
            assert!(hearing.is_stop(), "{heard:?}");
        }
        for heard in [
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
            "stop that",
            "stop the music",
            "how old",
            "stop out",
        ] {
            let hearing = StopHearing {
                open: heard.into(),
                started_ms: Some(2000),
            };
            assert!(!hearing.is_stop(), "{heard:?}");
        }
    }

    #[test]
    fn stop_inside_a_longer_sentence_never_stops() {
        for phrase in [
            "stop",
            "Stop!",
            "cancel.",
            "howl stop",
            "stop howl",
            "stop it",
        ] {
            assert!(is_stop_phrase(phrase), "{phrase:?}");
        }
        for longer in [
            "stop the music",
            "don't stop",
            "stop and save",
            "please stop",
            "howl stop the timer",
            "stopwatch",
            "howl",
            "cancellation",
            "stop, it",
            "",
        ] {
            assert!(!is_stop_phrase(longer), "{longer:?}");
        }
    }

    #[test]
    fn an_utterance_starts_after_voice_and_ends_after_700_ms_of_silence() {
        // 10 ms frames, so the exact limits show.
        let frame = SAMPLE_RATE as usize / 100;
        let loud = vec![12_000; frame];
        let quiet = vec![0; frame];
        let mut vad = VoiceActivity::default();
        for _ in 0..8 {
            assert_eq!(vad.push(&loud), Speech::Quiet);
        }
        assert_eq!(vad.push(&loud), Speech::Start, "90 ms of voice starts it");
        assert!(vad.speaking());
        for _ in 0..69 {
            assert_eq!(vad.push(&quiet), Speech::Continue);
        }
        assert!(vad.speaking(), "690 ms of silence is not yet 700");
        assert_eq!(vad.push(&quiet), Speech::End);
        assert!(!vad.speaking());
    }

    #[test]
    fn a_click_is_not_speech_but_a_cough_long_enough_is() {
        let mut vad = VoiceActivity::default();
        assert_eq!(vad.push(&vec![12_000; FRAME]), Speech::Quiet);
        assert_eq!(vad.push(&vec![0; FRAME]), Speech::Quiet);
        assert_eq!(vad.push(&vec![12_000; FRAME]), Speech::Quiet);
        assert!(!vad.speaking());
    }

    /// A microphone that hands out the frames it was given, one read each.
    struct Frames(Vec<Vec<i16>>);

    impl PcmCapture for Frames {
        fn start(&mut self) -> Result<(), VoiceUnavailable> {
            Ok(())
        }
        fn read(&mut self) -> Result<Option<Vec<i16>>, VoiceUnavailable> {
            Ok(if self.0.is_empty() {
                None
            } else {
                Some(self.0.remove(0))
            })
        }
        fn stop(&mut self) -> Result<(), VoiceUnavailable> {
            Ok(())
        }
        fn discard(&mut self) {}
    }

    /// An instruction decoder that is never used in the stop watch.
    struct NoWords;

    impl SpeechDecoder for NoWords {
        fn start(&mut self) -> Result<(), VoiceUnavailable> {
            Ok(())
        }
        fn accept(&mut self, _pcm: &[i16]) -> Result<DecodeUpdate, VoiceUnavailable> {
            Ok(DecodeUpdate::Partial(String::new()))
        }
        fn finish(&mut self) -> Result<String, VoiceUnavailable> {
            Ok(String::new())
        }
        fn discard(&mut self) {}
    }

    /// An instruction decoder that names each utterance it finishes, in order.
    #[derive(Default)]
    struct Words(usize);

    impl SpeechDecoder for Words {
        fn start(&mut self) -> Result<(), VoiceUnavailable> {
            Ok(())
        }
        fn accept(&mut self, _pcm: &[i16]) -> Result<DecodeUpdate, VoiceUnavailable> {
            Ok(DecodeUpdate::Partial(String::new()))
        }
        fn finish(&mut self) -> Result<String, VoiceUnavailable> {
            self.0 += 1;
            Ok(format!("utterance {}", self.0))
        }
        fn discard(&mut self) {}
    }

    /// The stop check with one scripted hearing per frame fed to it.
    struct Script(VecDeque<Option<StopHearing>>);

    impl StopDecoder for Script {
        fn start(&mut self) -> Result<(), VoiceUnavailable> {
            Ok(())
        }
        fn accept(&mut self, _pcm: &[i16]) -> Result<Option<StopHearing>, VoiceUnavailable> {
            Ok(self.0.pop_front().flatten())
        }
        fn finish(&mut self) -> Result<Option<StopHearing>, VoiceUnavailable> {
            Ok(None)
        }
        fn discard(&mut self) {}
    }

    /// Half a second of audio per frame, so the stop hold settles in a few frames.
    fn half_second() -> Vec<i16> {
        vec![0; SAMPLE_RATE as usize / 2]
    }

    fn events<O: SpeechDecoder>(listen: &mut Listen<Frames, O, Script>) -> Vec<ListenEvent> {
        let mut events = Vec::new();
        while let Ok(Some(event)) = listen.poll() {
            events.push(event);
        }
        events
    }

    #[test]
    fn live_stop_phrase_during_a_task_stops_it() {
        let hearing = |text: &str| {
            Some(StopHearing {
                open: text.into(),
                started_ms: Some(600),
            })
        };
        let mut listen = Listen::new(
            Frames(vec![half_second(), half_second(), half_second()]),
            NoWords,
            Script(VecDeque::from([hearing("stop"), None, None])),
        );
        listen.set_mode(Mode::Live);
        let events = events(&mut listen);
        assert_eq!(
            events,
            [ListenEvent::Stop],
            "the stop phrase stops the task, and is never offered as a correction"
        );
    }

    #[test]
    fn the_plain_stop_watch_reports_no_other_words() {
        let mut listen = Listen::new(
            Frames(vec![half_second()]),
            NoWords,
            Script(VecDeque::from([Some(StopHearing {
                open: "click save".into(),
                started_ms: Some(600),
            })])),
        );
        listen.set_mode(Mode::Stop);
        assert_eq!(
            events(&mut listen),
            [],
            "without a Live session, a running command hears nothing but stops"
        );
    }

    #[test]
    fn a_quick_close_and_reopen_moves_the_listener_to_the_new_session() {
        let loud = || vec![12_000; SAMPLE_RATE as usize / 2];
        let quiet = || vec![0; SAMPLE_RATE as usize / 2];
        let mut listen = Listen::new(
            Frames(Vec::new()),
            Words::default(),
            Script(VecDeque::new()),
        );
        listen.set_mode(Mode::Open);
        listen.set_session(1);
        // The settle window after the mode change.
        listen.capture.0.push(quiet());
        assert_eq!(events(&mut listen), []);
        // A segment begins under session 1...
        listen.capture.0.extend([loud(), quiet()]);
        assert_eq!(events(&mut listen), [], "it is still being heard");
        // ...and the microphone closes and reopens before it ends. The mode looks
        // the same both times, but the session changed.
        listen.set_session(2);
        // Silence now belongs to the new session: the old segment never ends, so it
        // is never delivered.
        listen.capture.0.extend([quiet(), quiet()]);
        assert_eq!(
            events(&mut listen),
            [],
            "the segment that began before the change is dropped"
        );
        // The three utterances after the reopen are delivered, in order.
        for n in 1..=3 {
            listen.capture.0.extend([loud(), quiet(), quiet()]);
            let heard = events(&mut listen);
            assert_eq!(heard.len(), 1, "{heard:?}");
            let ListenEvent::Utterance { text, .. } = &heard[0] else {
                panic!("{heard:?}")
            };
            assert_eq!(text, &format!("utterance {n}"));
        }
    }

    #[test]
    fn the_restored_open_mic_closes_after_30s_of_silence() {
        let quiet = || vec![0; SAMPLE_RATE as usize / 2];
        let mut listen = Listen::new(Frames(vec![quiet(); 61]), NoWords, Script(VecDeque::new()));
        listen.set_mode(Mode::Open);
        assert_eq!(events(&mut listen), [ListenEvent::Idle]);
        // Live consumed that report by starting the count over; once it ends the
        // ordinary 30-second close comes back.
        listen.reset_idle();
        listen.capture.0.extend(vec![quiet(); 61]);
        assert_eq!(
            events(&mut listen),
            [ListenEvent::Idle],
            "the automatic close works again after Live"
        );
    }

    #[test]
    fn a_held_stop_followed_by_words_is_kept_whole() {
        let hearing = |text: &str, ms: u64| {
            Some(StopHearing {
                open: text.into(),
                started_ms: Some(ms),
            })
        };
        let mut listen = Listen::new(
            Frames(vec![half_second(), half_second()]),
            NoWords,
            Script(VecDeque::from([
                hearing("stop", 600),
                hearing("the music", 1300),
            ])),
        );
        listen.set_mode(Mode::Live);
        assert_eq!(
            events(&mut listen),
            [ListenEvent::Spoken {
                text: "stop the music".into(),
                began: Duration::from_millis(600),
            }],
            "the held stop is part of the correction, not dropped, and nothing stopped"
        );
    }

    #[test]
    fn other_words_while_a_task_runs_are_reported_for_a_correction() {
        let mut listen = Listen::new(
            Frames(vec![half_second()]),
            NoWords,
            Script(VecDeque::from([Some(StopHearing {
                open: "click save".into(),
                started_ms: Some(600),
            })])),
        );
        listen.set_mode(Mode::Live);
        let events = events(&mut listen);
        assert_eq!(
            events,
            [ListenEvent::Spoken {
                text: "click save".into(),
                began: Duration::from_millis(600),
            }],
            "what is not a stop is handed over as the running task's correction"
        );
    }
}
