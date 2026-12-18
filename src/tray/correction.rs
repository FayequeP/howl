//! Corrections the user gives while a task runs.
//!
//! A running task takes them: the text goes to its inbox and the model sees it on its
//! next turn, so it can replace or cancel steps that have not played yet. Nothing
//! already played is undone, and a correction never answers a question: while one is
//! open, the text answers it as before.
//!
//! One line is shared by the tray window, which pushes what the user types or says,
//! and the command thread, which reads it. A line takes corrections only while a task
//! that reads it runs, so text given too late is refused instead of running with the
//! next command.

use howlpc::planner::Inbox;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// What the box says when a command that has no planner is running: it reads no
/// corrections, so the text cannot go to it.
pub const QUICK_COMMAND: &str = "Still running a quick command. Try again in a moment.";

/// Where a notice about a correction is shown: the tray's overlay hint, or a test's.
pub trait Hints {
    /// Show `text`, and hide it after `hide` when there is a deadline. While a command
    /// runs there is none: its window's timer polls the request then, and a hint's
    /// deadline would replace that timer and keep the tray from seeing it finish.
    fn hint(&mut self, text: &str, hide: Option<Duration>);
}

/// A press of the talk shortcut while a command runs and no box is open: listen for a
/// correction when the task takes one, or show why it cannot. Returns whether to
/// listen. The command window is hidden while a command runs, so a refusal has to go to
/// the overlay hint to be seen at all, and it stays until the command finishes.
pub fn pressed(takes: bool, hints: &mut dyn Hints) -> bool {
    if takes {
        return true;
    }
    hints.hint(QUICK_COMMAND, None);
    false
}

/// The correction line of one request, shared between the tray window and its task.
#[derive(Clone, Default)]
pub struct CorrectionLine(Arc<Inner>);

#[derive(Default)]
struct Inner {
    queued: Mutex<VecDeque<String>>,
    /// A task that takes corrections is running.
    taking: AtomicBool,
}

/// What came of a push-to-talk capture for a correction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CorrectionEnd {
    /// The task took the line that was heard.
    Took,
    /// Nothing was heard.
    Silent,
    /// A line was heard, but the task had ended.
    Late,
    /// Listening failed, with why.
    Failed(String),
}

impl CorrectionLine {
    /// A task that takes corrections started: anything left from before is dropped.
    pub fn begin(&self) {
        self.clear();
        self.0.taking.store(true, Ordering::SeqCst);
    }

    /// The task ended: later text is refused, and queued text it did not read is
    /// dropped.
    pub fn end(&self) {
        self.0.taking.store(false, Ordering::SeqCst);
        self.clear();
    }

    fn clear(&self) {
        self.0
            .queued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Whether a running task would take a correction now.
    pub fn takes(&self) -> bool {
        self.0.taking.load(Ordering::SeqCst)
    }

    /// Give `text` to the running task, typed in the box or heard as speech. False, and
    /// nothing kept, when no task is taking corrections.
    pub fn push(&self, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() || !self.takes() {
            return false;
        }
        self.0
            .queued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(text.to_owned());
        true
    }

    /// What a push-to-talk capture heard: a line goes to the running task, and the end
    /// says whether it took it. The text itself is never returned, so it reaches only
    /// the task and the activity log's masked line.
    pub fn heard(&self, heard: Result<Option<String>, String>) -> CorrectionEnd {
        match heard {
            Ok(Some(text)) if !text.trim().is_empty() => {
                if self.push(&text) {
                    CorrectionEnd::Took
                } else {
                    CorrectionEnd::Late
                }
            }
            Ok(_) => CorrectionEnd::Silent,
            Err(problem) => CorrectionEnd::Failed(problem),
        }
    }

    /// Whether a correction waits to be read, without taking it.
    pub fn waiting(&self) -> bool {
        !self
            .0
            .queued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }

    /// What a capture heard, unless it was cancelled for the typed box: a tap never
    /// submits speech, so nothing goes to the task without Enter.
    pub fn captured(
        &self,
        cancelled: bool,
        heard: Result<Option<String>, String>,
    ) -> Option<CorrectionEnd> {
        (!cancelled).then(|| self.heard(heard))
    }

    /// The next correction for the task to read.
    pub fn next(&self) -> Option<String> {
        self.0
            .queued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }
}

impl Inbox for CorrectionLine {
    fn poll(&mut self) -> Option<String> {
        self.next()
    }
}

/// A task taking corrections while it runs; dropping it ends the line.
pub struct Taking<'a>(&'a CorrectionLine);

impl CorrectionLine {
    /// Take corrections until the returned guard is dropped.
    pub fn taking(&self) -> Taking<'_> {
        self.begin();
        Taking(self)
    }
}

impl Drop for Taking<'_> {
    fn drop(&mut self) {
        self.0.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_takes_a_correction_once_it_runs() {
        let line = CorrectionLine::default();
        assert!(!line.takes());
        assert!(
            !line.push("actually, use the other file"),
            "nothing runs yet"
        );

        line.begin();
        assert!(line.takes());
        assert!(line.push("  actually, use the other file  "));
        assert_eq!(
            line.next().as_deref(),
            Some("actually, use the other file"),
            "trimmed, and read once"
        );
        assert_eq!(line.next(), None);
        assert!(!line.push("   "), "empty text is nothing to correct");
    }

    #[test]
    fn a_finished_task_takes_nothing_more_and_drops_what_it_did_not_read() {
        let line = CorrectionLine::default();
        line.begin();
        assert!(line.push("wait, not that one"));
        line.end();

        assert!(!line.takes());
        assert!(!line.push("too late"));
        assert_eq!(line.next(), None, "the unread correction is dropped");
    }

    #[test]
    fn a_new_task_does_not_read_an_old_tasks_correction() {
        let line = CorrectionLine::default();
        line.begin();
        assert!(line.push("for the old task"));
        line.begin();
        assert_eq!(line.next(), None);
        assert!(line.push("for the new task"));
        assert_eq!(line.next().as_deref(), Some("for the new task"));
    }

    #[test]
    fn clones_share_one_line() {
        let line = CorrectionLine::default();
        let task = line.clone();
        line.begin();
        assert!(task.push("shared"));
        assert_eq!(line.next().as_deref(), Some("shared"));
    }

    #[test]
    fn the_line_takes_corrections_only_while_the_task_runs() {
        let line = CorrectionLine::default();
        {
            let _taking = line.taking();
            assert!(line.push("while it runs"));
        }
        assert!(!line.takes(), "the guard ended it");
        assert!(!line.push("after it ran"));
        assert_eq!(line.next(), None);
    }

    #[test]
    fn spoken_text_during_a_task_becomes_a_correction() {
        let line = CorrectionLine::default();
        line.begin();
        assert_eq!(
            line.heard(Ok(Some("use the second button".into()))),
            CorrectionEnd::Took
        );
        assert_eq!(line.next().as_deref(), Some("use the second button"));
    }

    #[test]
    fn a_correction_during_a_grammar_command_is_politely_refused() {
        // A grammar command is not a planner task, so nothing takes the line.
        let line = CorrectionLine::default();
        assert!(!line.push("change that"));
        assert_eq!(
            line.heard(Ok(Some("change that".into()))),
            CorrectionEnd::Late
        );
        assert_eq!(line.next(), None);
        assert!(QUICK_COMMAND.contains("quick command"));
    }

    /// A tap that opens the typed box cancels the capture: what the microphone
    /// decoded meanwhile is never queued as a correction without Enter.
    #[test]
    fn a_tap_to_type_never_submits_speech() {
        let line = CorrectionLine::default();
        line.begin();
        assert_eq!(
            line.captured(true, Ok(Some("blue".into()))),
            None,
            "a tap submits nothing"
        );
        assert_eq!(line.next(), None, "nothing was queued without Enter");
        assert_eq!(
            line.captured(false, Ok(Some("blue".into()))),
            Some(CorrectionEnd::Took),
            "a hold submits what it heard"
        );
        assert_eq!(line.next().as_deref(), Some("blue"));
    }

    /// During a quick command the shortcut shows exactly why it cannot correct, as a
    /// hint the user can see: the command window is hidden while a command runs.
    #[test]
    fn the_quick_command_refusal_is_shown_as_a_hint() {
        #[derive(Default)]
        struct Shown(Vec<(String, Option<Duration>)>);
        impl Hints for Shown {
            fn hint(&mut self, text: &str, hide: Option<Duration>) {
                self.0.push((text.to_owned(), hide));
            }
        }
        let mut shown = Shown::default();
        assert!(
            !pressed(false, &mut shown),
            "a quick command takes no correction"
        );
        assert_eq!(
            shown.0,
            [(
                "Still running a quick command. Try again in a moment.".to_owned(),
                None
            )],
            "the user sees it on the overlay"
        );
        let mut shown = Shown::default();
        assert!(pressed(true, &mut shown), "a planner task listens");
        assert!(shown.0.is_empty(), "there is nothing to refuse");
    }

    /// A refusal while a quick command runs gets no hide deadline, so the command
    /// window's timer keeps polling the request and its finish is still seen. (The
    /// tray's window cannot run in a test here; this checks what the hint path is
    /// given, and that the finish is the update that leaves Working.)
    #[test]
    fn a_quick_command_refusal_does_not_stop_the_command_finishing() {
        #[derive(Default)]
        struct Shown(Vec<(String, Option<Duration>)>);
        impl Hints for Shown {
            fn hint(&mut self, text: &str, hide: Option<Duration>) {
                self.0.push((text.to_owned(), hide));
            }
        }
        let mut shown = Shown::default();
        assert!(!pressed(false, &mut shown));
        assert_eq!(
            shown.0,
            [(
                "Still running a quick command. Try again in a moment.".to_owned(),
                None
            )],
            "no deadline: the poll timer is never replaced"
        );
        // Once the poll reads the worker's finish, Working is left: Dismissed is not
        // what does it, which is what a stuck hide deadline would have sent.
        let mut status = crate::push_to_talk::Status::Working;
        assert!(!status.update(crate::push_to_talk::Event::Dismissed));
        assert!(status.update(crate::push_to_talk::Event::Finished(None)));
        assert_ne!(status, crate::push_to_talk::Status::Working);
    }

    #[test]
    fn a_finished_task_hears_nothing_more() {
        let line = CorrectionLine::default();
        line.begin();
        line.end();
        assert_eq!(line.heard(Ok(None)), CorrectionEnd::Silent);
        assert_eq!(line.heard(Ok(Some("too late".into()))), CorrectionEnd::Late);
        assert_eq!(
            line.heard(Err("no microphone".into())),
            CorrectionEnd::Failed("no microphone".into())
        );
    }
}
