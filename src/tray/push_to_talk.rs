use howlpc::{
    core::contract::StepOutcome,
    overlay::contract::{Hint, HintKind},
    verification::contract::Verification,
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Hidden,
    Starting,
    Listening,
    /// The typed box is open and nothing is running.
    Typing,
    Working,
    Done,
    NeedsInput,
}

pub enum Event {
    Pressed,
    CaptureStarted,
    Released,
    /// The typed box opened, on its own or in place of listening.
    TypingOpened,
    /// Speech could not be captured or transcribed, even after the shortcut was
    /// released, so the request ends and the typed box takes its place.
    VoiceFailed,
    /// A typed instruction was sent to run.
    Submitted,
    /// The user approved the action that was waiting for confirmation.
    Approved,
    Finished(Option<StepOutcome>),
    /// The user stopped a command that had not started to act.
    Stopped,
    Dismissed,
}

impl Status {
    pub fn update(&mut self, event: Event) -> bool {
        let next = match (*self, event) {
            (Self::Hidden | Self::Done | Self::NeedsInput | Self::Typing, Event::Pressed) => {
                Self::Starting
            }
            (Self::Starting, Event::CaptureStarted) => Self::Listening,
            (Self::Listening, Event::Released) => Self::Working,
            (
                Self::Hidden | Self::Done | Self::NeedsInput | Self::Starting | Self::Listening,
                Event::TypingOpened,
            ) => Self::Typing,
            (Self::Starting | Self::Listening | Self::Working, Event::VoiceFailed) => Self::Typing,
            (Self::Typing, Event::Submitted) | (Self::NeedsInput, Event::Approved) => Self::Working,
            (
                Self::Working,
                Event::Finished(Some(StepOutcome::Completed(Verification::Verified))),
            ) => Self::Done,
            (
                Self::Starting | Self::Listening | Self::Working,
                Event::Finished(_) | Event::Stopped,
            ) => Self::NeedsInput,
            (Self::Done | Self::NeedsInput | Self::Typing, Event::Dismissed) => Self::Hidden,
            _ => return false,
        };
        *self = next;
        true
    }

    /// A command is listening or running, so the stop key applies.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Starting | Self::Listening | Self::Working)
    }

    /// Whether Stop (Esc twice and the Stop bar) applies: a command is active, or a step
    /// question it asked is still open although the command itself has finished.
    pub fn stop_applies(self, asking: bool) -> bool {
        self.is_active() || asking
    }

    /// [`Status::hint`], saying "Press Esc again to stop" while `esc` waits for its
    /// second press during a running command.
    pub fn hint_waiting<'a>(&self, detail: Option<&'a str>, esc: bool) -> Option<Hint<'a>> {
        let hint = self.hint(detail)?;
        Some(match esc && self.is_active() {
            true => Hint {
                kind: hint.kind,
                text: ESC_AGAIN,
            },
            false => hint,
        })
    }

    pub fn hint<'a>(self, detail: Option<&'a str>) -> Option<Hint<'a>> {
        let detail = detail.filter(|text| !text.is_empty());
        match self {
            Self::Hidden | Self::Typing => None,
            Self::Starting => detail.map(|text| Hint {
                kind: HintKind::Progress,
                text,
            }),
            Self::Listening => Some(Hint {
                kind: HintKind::Progress,
                text: "Listening",
            }),
            Self::Working => Some(Hint {
                kind: HintKind::Progress,
                text: detail.unwrap_or("Working"),
            }),
            Self::Done => Some(Hint {
                kind: HintKind::Result,
                text: detail.unwrap_or("Done"),
            }),
            Self::NeedsInput => Some(Hint {
                kind: HintKind::ConfirmationRequired,
                text: detail.unwrap_or("Needs your input"),
            }),
        }
    }
}

/// The push-to-talk recogniser, dropped once push-to-talk has gone unused for `idle`.
/// Only loading it and listening count as use, so typed commands, replays and
/// approvals never keep it loaded.
pub struct IdleVoice<T> {
    voice: Option<T>,
    used: Instant,
    idle: Duration,
}

impl<T> IdleVoice<T> {
    pub fn new(idle: Duration) -> Self {
        Self {
            voice: None,
            used: Instant::now(),
            idle,
        }
    }

    /// How long the next wait for a request may last before the voice is due to unload,
    /// or `None` when nothing is loaded. A voice whose idle time has passed is dropped.
    pub fn wait(&mut self, now: Instant) -> Option<Duration> {
        self.voice.as_ref()?;
        let left = self
            .idle
            .saturating_sub(now.saturating_duration_since(self.used));
        if left.is_zero() {
            self.voice = None;
            return None;
        }
        Some(left)
    }

    /// The voice, loaded first when it is not, counted as used at `now`.
    pub fn get_or_load<E>(
        &mut self,
        now: Instant,
        load: impl FnOnce() -> Result<T, E>,
    ) -> Result<&mut T, E> {
        self.used = now;
        match &mut self.voice {
            Some(voice) => Ok(voice),
            slot @ None => Ok(slot.insert(load()?)),
        }
    }

    /// Listening ended at `now`.
    pub fn listened(&mut self, now: Instant) {
        self.used = now;
    }

    pub fn unload(&mut self) {
        self.voice = None;
    }
}

/// What the pill says while the first Esc waits for its second.
pub const ESC_AGAIN: &str = "Press Esc again to stop";

/// What a key-down did to the stop key's double tap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// The key is held: an auto-repeat, not a new press.
    Repeat,
    /// The first press of a pair: it waits for its second.
    First,
    /// The second press within the window: this is the stop.
    Second,
}

/// The stop key is Esc pressed twice within a second. Each press still reaches the app
/// in front, and the repeats of a held key are not a second press.
#[derive(Debug, Default)]
pub struct DoubleTap {
    last: Option<u32>,
    held: bool,
}

impl DoubleTap {
    pub const WINDOW_MS: u32 = 1_000;

    pub const fn new() -> Self {
        Self {
            last: None,
            held: false,
        }
    }

    /// A key-down at `at` milliseconds, saying whether it is the pair's first or
    /// second press, or a repeat of a held key.
    pub fn press(&mut self, at: u32) -> Press {
        if std::mem::replace(&mut self.held, true) {
            return Press::Repeat;
        }
        match self.last.take() {
            Some(last) if at.wrapping_sub(last) <= Self::WINDOW_MS => Press::Second,
            _ => {
                self.last = Some(at);
                Press::First
            }
        }
    }

    /// A key-down at `at` milliseconds; true when it completes a double tap.
    #[cfg(test)]
    pub fn key_down(&mut self, at: u32) -> bool {
        self.press(at) == Press::Second
    }

    pub fn key_up(&mut self) {
        self.held = false;
    }

    /// How much of the window is left for a first tap at `now`, or none when no
    /// first tap waits or its window has passed.
    pub fn window_left(&self, now: u32) -> Option<u32> {
        let elapsed = now.wrapping_sub(self.last?);
        (elapsed <= Self::WINDOW_MS).then(|| Self::WINDOW_MS - elapsed)
    }

    /// Whether a first tap at or before `now` could still become a double tap.
    pub fn waiting(&self, now: u32) -> bool {
        self.window_left(now).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use howlpc::safety::contract::Impact;

    fn begin(status: &mut Status) {
        assert!(status.update(Event::Pressed));
        assert!(!status.update(Event::Pressed));
        assert!(status.update(Event::CaptureStarted));
        assert_eq!(status.hint(None).unwrap().text, "Listening");
        assert!(status.update(Event::Released));
        assert_eq!(status.hint(None).unwrap().text, "Working");
        assert!(!status.update(Event::Pressed));
    }

    const IDLE: Duration = Duration::from_secs(300);

    fn minutes(n: u64) -> Duration {
        Duration::from_secs(n * 60)
    }

    #[test]
    fn typed_commands_do_not_keep_the_voice_loaded() {
        let start = Instant::now();
        let mut voice = IdleVoice::new(IDLE);
        let mut loads = 0;
        let mut load = || {
            loads += 1;
            Ok::<_, ()>(())
        };
        voice.get_or_load(start, &mut load).unwrap();
        voice.listened(start);
        // A typed command every four minutes only waits between jobs.
        assert_eq!(voice.wait(start + minutes(4)), Some(minutes(1)));
        assert_eq!(voice.wait(start + minutes(5)), None, "unloaded");
        assert_eq!(voice.wait(start + minutes(8)), None);
        voice.get_or_load(start + minutes(8), &mut load).unwrap();
        assert_eq!(loads, 2, "push-to-talk loads it again");
        voice.unload();
        assert_eq!(
            voice.wait(start + minutes(8)),
            None,
            "a voice re-download drops it"
        );
    }

    #[test]
    fn push_to_talk_keeps_the_voice_loaded_from_its_last_use() {
        let start = Instant::now();
        let mut voice = IdleVoice::new(IDLE);
        let mut loads = 0;
        let mut load = || {
            loads += 1;
            Ok::<_, ()>(())
        };
        voice.get_or_load(start, &mut load).unwrap();
        voice.get_or_load(start + minutes(4), &mut load).unwrap();
        voice.listened(start + minutes(4) + Duration::from_secs(30));
        assert_eq!(
            voice.wait(start + minutes(9)),
            Some(Duration::from_secs(30))
        );
        assert_eq!(voice.wait(start + minutes(10)), None);
        assert_eq!(loads, 1);
    }

    #[test]
    fn starting_shows_a_hint_only_while_something_loads() {
        let mut status = Status::default();
        assert!(status.update(Event::Pressed));
        assert!(status.hint(None).is_none());
        let loading = status.hint(Some("Loading voice...")).unwrap();
        assert_eq!(loading.kind, HintKind::Progress);
        assert_eq!(loading.text, "Loading voice...");
        assert!(status.update(Event::CaptureStarted));
        assert_eq!(
            status.hint(Some("Loading voice...")).unwrap().text,
            "Listening"
        );
    }

    #[test]
    fn a_verified_voice_command_is_done_and_can_be_dismissed() {
        let mut status = Status::default();
        begin(&mut status);
        assert!(status.update(Event::Finished(Some(StepOutcome::Completed(
            Verification::Verified
        )))));
        assert_eq!(status.hint(None).unwrap().text, "Done");
        assert!(status.update(Event::Dismissed));
        assert!(status.hint(None).is_none());
    }

    #[test]
    fn only_verified_commands_complete_without_input() {
        for outcome in [
            None,
            Some(StepOutcome::NeedsConfirmation(Impact::Delete)),
            Some(StepOutcome::Unmatched),
            Some(StepOutcome::Ambiguous),
            Some(StepOutcome::Shown),
            Some(StepOutcome::Completed(Verification::Unknown)),
        ] {
            let mut status = Status::default();
            begin(&mut status);
            assert!(status.update(Event::Finished(outcome)));
            assert_eq!(status.hint(None).unwrap().text, "Needs your input");
            assert_eq!(
                status
                    .hint(Some("Which one: \"A\" or \"B\"?"))
                    .unwrap()
                    .text,
                "Which one: \"A\" or \"B\"?"
            );
            assert!(status.update(Event::Pressed));
        }
    }

    #[test]
    fn a_typed_command_shows_what_it_is_doing_and_ends_done_only_when_verified() {
        let mut status = Status::default();
        assert!(status.update(Event::TypingOpened));
        assert!(status.hint(None).is_none());
        assert!(!status.is_active());
        assert!(status.update(Event::Submitted));
        assert!(status.is_active());
        assert_eq!(status.hint(None).unwrap().text, "Working");
        let preview = status.hint(Some("Clicking \"Save\"")).unwrap();
        assert_eq!(preview.kind, HintKind::Progress);
        assert_eq!(preview.text, "Clicking \"Save\"");
        assert!(status.update(Event::Finished(Some(StepOutcome::Completed(
            Verification::Verified
        )))));
        let done = status.hint(Some("Done: clicked \"Save\".")).unwrap();
        assert_eq!(done.kind, HintKind::Result);
        assert_eq!(done.text, "Done: clicked \"Save\".");

        let mut status = Status::Typing;
        assert!(status.update(Event::Submitted));
        assert!(status.update(Event::Finished(Some(StepOutcome::Completed(
            Verification::Unknown
        )))));
        let unconfirmed = status
            .hint(Some("Sent to \"Save\", but no change was confirmed."))
            .unwrap();
        assert_eq!(unconfirmed.kind, HintKind::ConfirmationRequired);
    }

    #[test]
    fn an_approved_action_goes_back_to_working_and_can_end_done() {
        let mut status = Status::default();
        begin(&mut status);
        assert!(
            status.update(Event::Finished(Some(StepOutcome::NeedsConfirmation(
                Impact::Delete
            ))))
        );
        assert!(status.update(Event::Approved));
        assert_eq!(status.hint(None).unwrap().text, "Working");
        assert!(status.update(Event::Finished(Some(StepOutcome::Completed(
            Verification::Verified
        )))));
        assert_eq!(status.hint(None).unwrap().text, "Done");
        assert!(!status.update(Event::Approved));
    }

    #[test]
    fn stop_ends_listening_or_working_and_does_nothing_at_rest() {
        for reach in [0, 1, 2] {
            let mut status = Status::default();
            assert!(status.update(Event::Pressed));
            if reach > 0 {
                assert!(status.update(Event::CaptureStarted));
            }
            if reach > 1 {
                assert!(status.update(Event::Released));
            }
            assert!(status.is_active());
            assert!(status.update(Event::Stopped));
            assert!(!status.is_active());
            assert_eq!(status.hint(Some("Stopped.")).unwrap().text, "Stopped.");
            assert!(status.update(Event::Dismissed));
        }
        for mut status in [Status::Hidden, Status::Typing, Status::Done] {
            assert!(!status.update(Event::Stopped));
        }
    }

    #[test]
    fn a_tap_or_missing_voice_opens_typing_but_a_running_command_does_not() {
        for reach in [0, 1] {
            let mut status = Status::default();
            assert!(status.update(Event::Pressed));
            if reach > 0 {
                assert!(status.update(Event::CaptureStarted));
            }
            assert!(status.update(Event::TypingOpened));
            assert_eq!(status, Status::Typing);
        }
        let mut status = Status::Working;
        assert!(!status.update(Event::TypingOpened));
        for mut status in [Status::Starting, Status::Listening, Status::Working] {
            assert!(status.update(Event::VoiceFailed));
            assert_eq!(status, Status::Typing);
            assert!(!status.is_active(), "the stop keys are released");
        }
        let mut status = Status::Typing;
        assert!(status.update(Event::Pressed));
        assert_eq!(status, Status::Starting);
        let mut status = Status::Typing;
        assert!(status.update(Event::Dismissed));
        assert_eq!(status, Status::Hidden);
    }

    #[test]
    fn unavailable_capture_offers_input_without_claiming_to_listen() {
        let mut status = Status::default();
        assert!(status.update(Event::Pressed));
        assert!(status.hint(None).is_none());
        assert!(status.update(Event::Finished(None)));
        assert_eq!(status.hint(None).unwrap().text, "Needs your input");
    }

    #[test]
    fn only_two_separate_presses_within_a_second_stop() {
        let mut tap = DoubleTap::new();
        assert!(!tap.key_down(10_000));
        tap.key_up();
        assert!(tap.key_down(10_400));
        tap.key_up();

        assert!(!tap.key_down(20_000));
        assert!(!tap.key_down(20_030), "a held key repeats");
        assert!(!tap.key_down(20_060));
        tap.key_up();
        assert!(tap.key_down(20_900));
        tap.key_up();

        assert!(!tap.key_down(30_000));
        tap.key_up();
        assert!(
            !tap.key_down(31_001),
            "too slow: this press starts a new pair"
        );
        tap.key_up();
        assert!(tap.key_down(31_500));
        tap.key_up();
        assert!(!tap.key_down(31_700), "a third press starts over");
    }

    #[test]
    fn stop_still_applies_while_a_finished_command_asks_its_step_question() {
        let mut status = Status::default();
        begin(&mut status);
        assert!(status.stop_applies(false));
        assert!(
            status.update(Event::Finished(Some(StepOutcome::NeedsConfirmation(
                Impact::Delete
            ))))
        );
        assert!(!status.is_active());
        assert!(status.stop_applies(true), "the question is open");
        assert!(!status.stop_applies(false), "the question has closed");
    }

    #[test]
    fn a_first_tap_waits_for_its_second_for_one_window() {
        let mut tap = DoubleTap::new();
        assert!(!tap.waiting(5_000), "no tap yet");
        assert!(!tap.key_down(10_000));
        tap.key_up();
        assert!(tap.waiting(10_000));
        assert!(tap.waiting(10_000 + DoubleTap::WINDOW_MS));
        assert!(!tap.waiting(10_001 + DoubleTap::WINDOW_MS));
        assert!(tap.key_down(10_600));
        tap.key_up();
        assert!(!tap.waiting(10_600), "the pair is complete");
    }

    #[test]
    fn the_first_esc_shows_press_esc_again_to_stop() {
        for status in [Status::Starting, Status::Listening, Status::Working] {
            let detail = Some("Step 2 of 4: Click 'Save'");
            let waiting = status.hint_waiting(detail, true).unwrap();
            assert_eq!(waiting.text, "Press Esc again to stop", "{status:?}");
            assert_eq!(waiting.kind, HintKind::Progress, "{status:?}");
            assert_eq!(
                status.hint_waiting(detail, false).unwrap().text,
                status.hint(detail).unwrap().text,
                "{status:?}: no waiting press, no change"
            );
        }
        for status in [
            Status::Done,
            Status::NeedsInput,
            Status::Typing,
            Status::Hidden,
        ] {
            let detail = Some("Done: clicked \"Save\".");
            assert_eq!(
                status.hint_waiting(detail, true).map(|hint| hint.text),
                status.hint(detail).map(|hint| hint.text),
                "{status:?}: only a running command shows the hint"
            );
        }
        let mut tap = DoubleTap::new();
        assert_eq!(tap.press(1_000), Press::First);
        assert_eq!(tap.window_left(1_000), Some(DoubleTap::WINDOW_MS));
        assert_eq!(tap.window_left(1_250), Some(750));
        assert_eq!(tap.window_left(2_001), None, "the window has passed");
        tap.key_up();
        assert_eq!(tap.press(2_500), Press::First, "a late press starts over");
    }

    #[test]
    fn the_second_esc_stops_as_before() {
        fn press(tap: &mut DoubleTap, old: &mut DoubleTap, at: u32, up: bool, expected: Press) {
            let got = tap.press(at);
            assert_eq!(got, expected, "{at}");
            assert_eq!(
                old.key_down(at),
                got == Press::Second,
                "{at}: key_down is unchanged"
            );
            if up {
                tap.key_up();
                old.key_up();
            }
        }
        let (mut tap, mut old) = (DoubleTap::new(), DoubleTap::new());
        press(&mut tap, &mut old, 10_000, true, Press::First);
        press(&mut tap, &mut old, 10_400, true, Press::Second);
        press(&mut tap, &mut old, 20_000, false, Press::First);
        press(&mut tap, &mut old, 20_030, false, Press::Repeat);
        press(&mut tap, &mut old, 20_060, false, Press::Repeat);
        tap.key_up();
        old.key_up();
        press(&mut tap, &mut old, 20_900, true, Press::Second);
        press(&mut tap, &mut old, 30_000, true, Press::First);
        press(&mut tap, &mut old, 31_001, true, Press::First);
        press(&mut tap, &mut old, 31_500, true, Press::Second);
        press(&mut tap, &mut old, 31_700, false, Press::First);
    }
}
