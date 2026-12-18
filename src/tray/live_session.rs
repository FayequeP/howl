//! Live: one switch for an always-on hands-free session.
//!
//! While it is on, the hands-free microphone listens all the time: an utterance
//! with nothing running starts a task, and with a task running it is the running
//! task's correction (or a stop, which the listener hears itself). Spoken replies
//! are on too, so the session talks back. Nothing waiting on a question is ever
//! answered by voice. Turning it off puts the microphone and spoken-replies
//! settings back exactly as they were.

use crate::{activity_log::Entry, correction::CorrectionLine};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// How long Live lasts with no accepted utterance.
pub const QUIET_LIMIT: Duration = Duration::from_secs(10 * 60);

/// The tray tip while Live is on.
pub const LISTENING: &str = "Howl Live: listening";

/// What is shown, and said when replies stay on, when Live ends by itself.
pub const ENDED: &str = "Live ended.";

/// What dropped speech is told while a question waits on screen.
pub const ANSWER_ON_SCREEN: &str = "Answer on screen, or say stop";

/// The fixed lines Live may write. What was said is never one of them.
pub const LIVE_ON: &str = "Live on";
pub const LIVE_OFF: &str = "Live off";
pub const CORRECTION_FROM_LIVE: &str = "correction from Live";

/// The settings Live takes over, and puts back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Session {
    /// The hands-free mic setting.
    pub mic: bool,
    /// The hands-free microphone is open.
    pub mic_open: bool,
    /// Spoken replies.
    pub speak: bool,
}

/// The Live switch and the session it keeps.
#[derive(Debug, Default)]
pub struct Live {
    on: bool,
    taken: Session,
    last: Option<Instant>,
}

impl Live {
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// Start a session, remembering `before` to put back at its end. Returns what
    /// to turn on now.
    pub fn start(&mut self, now: Instant, before: Session) -> Session {
        self.on = true;
        self.taken = before;
        self.last = Some(now);
        Session {
            mic: true,
            mic_open: true,
            speak: true,
        }
    }

    /// End the session, returning what to put back, or None when it was off.
    pub fn end(&mut self) -> Option<Session> {
        let was_on = std::mem::take(&mut self.on);
        self.last = None;
        was_on.then_some(self.taken)
    }

    /// An accepted utterance: the quiet limit starts over. Returns whether Live
    /// is on.
    pub fn heard(&mut self, now: Instant) -> bool {
        if self.on {
            self.last = Some(now);
        }
        self.on
    }

    /// Whether the quiet limit has passed, ending the session if it has.
    pub fn quiet(&self, now: Instant) -> bool {
        self.on
            && self
                .last
                .is_some_and(|last| now.saturating_duration_since(last) >= QUIET_LIMIT)
    }

    /// How long until the quiet limit, for the timer, or None when Live is off.
    pub fn time_left(&self, now: Instant) -> Option<Duration> {
        let last = self.last.filter(|_| self.on)?;
        Some(QUIET_LIMIT.saturating_sub(now.saturating_duration_since(last)))
    }

    /// The tray tip: Live's while it is on, `otherwise` (the microphone's) else.
    pub fn tooltip<'a>(&self, otherwise: &'a str) -> &'a str {
        if self.on { LISTENING } else { otherwise }
    }
}

/// What an utterance heard while Live is on should do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// Nothing runs: it is a new task, as the open mic would run it.
    StartTask,
    /// A task runs and takes corrections: give it the words.
    Correction,
    /// A task runs that takes no corrections: say so, never start a second task.
    Refused,
    /// A question, approval, preview step or delete prompt waits: drop it.
    AnswerOnScreen,
    /// It is Howl's own spoken reply coming back: drop it.
    Echo,
    /// The task it was meant for has ended: drop it, saying nothing was sent.
    Late,
}

/// What the tray knows when words arrive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// A command is running.
    pub task: bool,
    /// A question, approval, preview step, delete prompt or the planner's question
    /// waits for an answer.
    pub question: bool,
    /// The running task reads corrections.
    pub takes: bool,
    /// The words overlap one of Howl's spoken replies.
    pub muted: bool,
}

impl State {
    /// What to do with words the open microphone heard while Live is on.
    pub fn instruction(self) -> Route {
        if self.muted {
            Route::Echo
        } else if self.question {
            Route::AnswerOnScreen
        } else {
            Route::StartTask
        }
    }

    /// What to do with words heard while a command runs, from its stop watch.
    pub fn while_running(self) -> Route {
        if self.muted {
            Route::Echo
        } else if self.question {
            Route::AnswerOnScreen
        } else if self.task {
            if self.takes {
                Route::Correction
            } else {
                Route::Refused
            }
        } else {
            Route::Late
        }
    }
}

/// Give the running task a spoken correction: the words go only to its line, and
/// the fixed entry is what may be logged. None when nothing takes corrections.
pub fn take_correction(text: &str, line: &CorrectionLine) -> Option<Entry> {
    line.push(text).then(|| Entry::note(CORRECTION_FROM_LIVE))
}

/// The times a question, approval, preview wait or delete prompt was open. Speech
/// heard during one is dropped even when it is delivered after it closed: a voice
/// must never answer what waits on screen.
#[derive(Debug, Default)]
pub struct Questions {
    windows: VecDeque<(Instant, Option<Instant>)>,
}

impl Questions {
    /// How many windows are kept: a delivered utterance lags the sound by seconds
    /// at most, and a Live session is far shorter than this many questions.
    const KEPT: usize = 16;

    pub fn opened(&mut self, now: Instant) {
        self.windows.push_back((now, None));
        while self.windows.len() > Self::KEPT {
            self.windows.pop_front();
        }
    }

    pub fn closed(&mut self, now: Instant) {
        if let Some((_, end)) = self.windows.back_mut()
            && end.is_none()
        {
            *end = Some(now);
        }
    }

    /// Whether `at` fell inside one of them.
    pub fn blocks(&self, at: Instant) -> bool {
        self.windows
            .iter()
            .any(|(start, end)| at >= *start && end.is_none_or(|end| at <= end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_turns_on_mic_and_replies_and_restores_them() {
        let now = Instant::now();
        for before in [
            Session {
                mic: false,
                mic_open: false,
                speak: false,
            },
            Session {
                mic: true,
                mic_open: true,
                speak: true,
            },
            Session {
                mic: true,
                mic_open: false,
                speak: false,
            },
        ] {
            let mut live = Live::default();
            assert_eq!(
                live.start(now, before),
                Session {
                    mic: true,
                    mic_open: true,
                    speak: true,
                },
                "Live turns the mic and spoken replies on"
            );
            assert!(live.is_on());
            assert_eq!(live.tooltip("Howl"), LISTENING);
            assert_eq!(live.end(), Some(before), "both settings go back exactly");
            assert!(!live.is_on());
            assert_eq!(live.tooltip("Howl"), "Howl", "the mic's tip is back");
            assert_eq!(live.end(), None, "ending twice changes nothing");
        }
    }

    #[test]
    fn live_idle_utterance_starts_a_task() {
        let idle = State::default();
        assert_eq!(idle.instruction(), Route::StartTask);
    }

    #[test]
    fn live_utterance_during_a_task_is_a_correction() {
        let running = State {
            task: true,
            takes: true,
            ..State::default()
        };
        assert_eq!(running.while_running(), Route::Correction);
        let line = CorrectionLine::default();
        line.begin();
        let entry = take_correction("actually, click Save", &line).expect("the task takes it");
        assert_eq!(line.next().as_deref(), Some("actually, click Save"));
        assert!(entry.line().contains(CORRECTION_FROM_LIVE));
        assert_eq!(
            State {
                takes: false,
                ..running
            }
            .while_running(),
            Route::Refused,
            "a task that reads no corrections is told so, never started anew"
        );
    }

    #[test]
    fn live_speech_never_answers_an_open_question() {
        let asked = State {
            question: true,
            takes: true,
            ..State::default()
        };
        assert_eq!(asked.instruction(), Route::AnswerOnScreen);
        assert_eq!(
            State {
                task: true,
                ..asked
            }
            .while_running(),
            Route::AnswerOnScreen
        );
        // What is heard during a question is still dropped after it closed.
        let open = Instant::now();
        let mut questions = Questions::default();
        questions.opened(open);
        let heard = open + Duration::from_millis(400);
        questions.closed(open + Duration::from_secs(2));
        assert!(questions.blocks(heard));
        assert_eq!(
            State {
                task: true,
                question: questions.blocks(heard),
                takes: true,
                muted: false,
            }
            .while_running(),
            Route::AnswerOnScreen
        );
        assert!(
            !questions.blocks(open + Duration::from_secs(3)),
            "a later utterance is heard normally"
        );
    }

    #[test]
    fn live_ignores_its_own_spoken_reply() {
        let echo = State {
            muted: true,
            task: true,
            takes: true,
            ..State::default()
        };
        assert_eq!(echo.while_running(), Route::Echo);
        assert_eq!(
            State {
                muted: true,
                ..State::default()
            }
            .instruction(),
            Route::Echo
        );
    }

    #[test]
    fn esc_twice_stops_the_task_and_ends_live() {
        // The tray ends the session on the same stop that stops the task.
        let now = Instant::now();
        let before = Session {
            mic: true,
            mic_open: true,
            speak: false,
        };
        let mut live = Live::default();
        live.start(now, before);
        assert!(live.heard(now + Duration::from_secs(30)));
        assert_eq!(
            live.end(),
            Some(before),
            "the stop ends Live and restores it"
        );
        assert!(!live.is_on());
    }

    #[test]
    fn live_ends_after_ten_minutes_of_silence() {
        let start = Instant::now();
        let mut live = Live::default();
        live.start(start, Session::default());
        assert!(!live.quiet(start + QUIET_LIMIT - Duration::from_secs(1)));
        assert!(live.quiet(start + QUIET_LIMIT));
        // An accepted utterance starts the limit over.
        let heard = start + Duration::from_secs(9 * 60);
        assert!(live.heard(heard));
        assert!(!live.quiet(heard + QUIET_LIMIT - Duration::from_secs(1)));
        assert!(live.quiet(heard + QUIET_LIMIT));
        // An ended session never times out again.
        assert!(live.end().is_some());
        assert!(!live.quiet(heard + QUIET_LIMIT * 2));
        assert_eq!(live.time_left(heard + QUIET_LIMIT * 2), None);
    }

    #[test]
    fn live_never_logs_what_was_said() {
        let secret = "SECRET-7731";
        let line = CorrectionLine::default();
        line.begin();
        let entry = take_correction(secret, &line).expect("the task takes it");
        assert!(
            !entry.line().contains(secret),
            "the log line holds none of the words: {}",
            entry.line()
        );
        assert_eq!(
            line.next().as_deref(),
            Some(secret),
            "the words reached the task, not the log"
        );
        for line in [LIVE_ON, LIVE_OFF, CORRECTION_FROM_LIVE] {
            assert!(!line.contains(secret));
        }
    }
}
