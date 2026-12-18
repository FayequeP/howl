//! Spoken replies: what Howl says aloud, and the speaker that says it.
//!
//! Speech is a closed set of fixed sentences. Nothing said here is read from a window,
//! a control's label, a model's answer or the instruction: a spoken reply names an
//! outcome, a risk class or a fixed reason, so text Howl typed, a field's contents, a
//! window caption or a mail draft can never reach the speaker. The activity log's rule,
//! that none of those are written down, is met here by never having them to mask.
//!
//! A reply is spoken only when the user turned spoken replies on (off by default). A
//! new reply replaces the one being spoken, and Stop silences it. Speaking is output
//! only: the speaker has no way to ask or answer, so every approval is still taken by
//! the existing box, click or typed answer.

use crate::shell::{Presenter, Preview};
use howlpc::{
    actions::contract::Operation,
    core::contract::{Proceed, Report, Scope, StepOutcome},
    safety::contract::Impact,
    skills::{record::Executed, task::WindowView},
    verification::contract::Verification,
};
use std::{
    fs, io,
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

/// A speaker the reply voice drives. It can only say or stop, never ask.
pub trait Speaker: Send {
    fn say(&mut self, text: &str);
    fn stop(&mut self);
}

/// The reply voice: one speaker, and whether the user turned spoken replies on.
#[derive(Clone)]
pub struct ReplyVoice {
    enabled: Arc<AtomicBool>,
    speaker: Arc<Mutex<Box<dyn Speaker>>>,
}

impl ReplyVoice {
    pub fn new(enabled: bool, speaker: impl Speaker + 'static) -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(enabled)),
            speaker: Arc::new(Mutex::new(Box::new(speaker))),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Turn spoken replies on or off. Turning them off silences the one being spoken.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
        if !enabled {
            self.stop();
        }
    }

    /// Say `text`, replacing any reply being spoken: the old one stops first, so two
    /// replies are never heard at once.
    pub fn reply(&self, text: &str) {
        if !self.enabled() || text.trim().is_empty() {
            return;
        }
        let mut speaker = self.speaker.lock().unwrap_or_else(PoisonError::into_inner);
        speaker.stop();
        speaker.say(text);
    }

    /// Silence the reply being spoken, and any waiting behind it. Works even when
    /// replies are off, in case the setting changed while one was playing.
    pub fn stop(&self) {
        self.speaker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stop();
    }
}

/// A presenter that says the fixed approval question when a step needs the user's OK.
/// Every other call goes to the presenter it wraps, and it forwards the run's state -
/// `stopped`, `paused` and `drive` - so wrapping never changes what runs.
pub struct Speaking<'a> {
    inner: &'a mut dyn Presenter,
    say: &'a dyn Fn(&'static str),
}

impl<'a> Speaking<'a> {
    pub fn new(inner: &'a mut dyn Presenter, say: &'a dyn Fn(&'static str)) -> Self {
        Self { inner, say }
    }
}

impl Speaking<'_> {
    /// Say the approval question for a step that will open one. An Explorer change asks
    /// no question at all, so it is not spoken either.
    fn ask_aloud(&self, report: &Report) {
        if let StepOutcome::NeedsConfirmation(impact) = report.outcome
            && !matches!(report.operation, Some(Operation::Explorer(_)))
        {
            (self.say)(approval(impact));
        }
    }
}

impl Presenter for Speaking<'_> {
    fn about_to_act(&mut self, preview: &Preview) -> Proceed {
        self.inner.about_to_act(preview)
    }

    fn step_done(&mut self, clause: &str, report: &Report, typed: &crate::activity_log::Typed) {
        self.ask_aloud(report);
        self.inner.step_done(clause, report, typed);
    }

    fn step_done_naming(&mut self, clause: &str, report: &Report, control: &str) {
        self.ask_aloud(report);
        self.inner.step_done_naming(clause, report, control);
    }

    fn acting_in(&mut self, window: Option<(WindowView, usize)>) {
        self.inner.acting_in(window);
    }

    fn reported(&mut self, scope: &mut dyn Scope, report: &Report) {
        self.inner.reported(scope, report);
    }

    fn desk_step(&mut self, step: &Executed, outcome: &StepOutcome, impact: Impact) {
        self.inner.desk_step(step, outcome, impact);
    }

    fn stopped(&self) -> bool {
        self.inner.stopped()
    }

    fn paused(&self) -> bool {
        self.inner.paused()
    }

    fn drive(&self) -> bool {
        self.inner.drive()
    }
}

/// Where the spoken-replies switch is saved: %LOCALAPPDATA%\HowlPC\speak-replies,
/// a marker file that is there only while the switch is on. Missing means off.
#[derive(Clone, Debug)]
pub struct SpeakSetting {
    path: Option<PathBuf>,
}

impl SpeakSetting {
    pub fn default_location() -> Self {
        Self {
            path: std::env::var_os("LOCALAPPDATA")
                .map(|root| PathBuf::from(root).join("HowlPC").join("speak-replies")),
        }
    }

    #[cfg(test)]
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
        }
    }

    pub fn load(&self) -> bool {
        self.path.as_ref().is_some_and(|path| path.is_file())
    }

    /// Save the switch. Off removes the marker, so a missing file always means off.
    pub fn save(&self, on: bool) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if on {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, b"on\n")
        } else {
            match fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        }
    }
}

/// What says an outcome the caller knows better than the outcome alone does, such as
/// a no-target failure: a fixed sentence from this module, never built from data.
pub fn sentence(outcome: Option<StepOutcome>, said: Option<&'static str>) -> &'static str {
    said.unwrap_or_else(|| outcome_sentence(outcome))
}

/// The short sentence for how a request ended, always true of that outcome whatever
/// caused it: it never names an administrator refusal, a missing control or a model
/// error the outcome does not distinguish.
pub fn outcome_sentence(outcome: Option<StepOutcome>) -> &'static str {
    match outcome {
        Some(StepOutcome::Completed(Verification::Verified)) => DONE,
        Some(StepOutcome::Completed(Verification::Unknown)) => UNCONFIRMED,
        Some(StepOutcome::NeedsConfirmation(_)) => "I need your approval.",
        Some(StepOutcome::Blocked) => "I stopped. Nothing was run.",
        Some(StepOutcome::PasswordField) => PASSWORD,
        Some(StepOutcome::ActionFailed(_)) => FAILED,
        Some(StepOutcome::Stopped) => STOPPED,
        Some(StepOutcome::Skipped) => "Skipped.",
        Some(StepOutcome::Shown) => "Here it is.",
        Some(StepOutcome::Unmatched) => "I couldn't do that.",
        Some(StepOutcome::Ambiguous) => "More than one control matched, so I asked which.",
        None => FAILED,
    }
}

/// The one-sentence question before a sensitive action, from its risk class alone.
pub fn approval(impact: Impact) -> &'static str {
    match impact {
        Impact::Routine => "This is routine, so may I go ahead?",
        Impact::Send => "This may send something, so may I go ahead?",
        Impact::Delete => "This may delete something, so may I go ahead?",
        Impact::Pay => "This may spend money, so may I go ahead?",
        Impact::Permissions => "This may change permissions or settings, so may I go ahead?",
        Impact::Install => "This may install or remove software, so may I go ahead?",
        Impact::Move => "This may move something, so may I go ahead?",
        Impact::Unknown => "I can't tell what this control does, so may I go ahead?",
        Impact::AdminOrUac => "This needs administrator rights. I can't do that.",
    }
}

/// The question for a task step that waits for yes or no, from its fixed reason.
pub fn step_question(reason: &'static str) -> String {
    let reason = reason.trim().trim_end_matches('.').trim();
    if reason.is_empty() {
        "May I go ahead?".to_owned()
    } else {
        format!("{reason}, so may I go ahead?")
    }
}

pub const DONE: &str = "Done.";
pub const UNCONFIRMED: &str = "Sent, but I couldn't confirm it.";
pub const FAILED: &str = "That didn't work.";
pub const STOPPED: &str = "Stopped.";
pub const CANCELED: &str = "Canceled.";
pub const NO_ANSWER: &str = "No answer, so I canceled it.";
pub const KEPT: &str = "Kept it.";
pub const PASSWORD: &str = "I don't type into password fields.";
pub const ADMIN: &str = "I never run administrator actions.";
pub const MODEL_OFF: &str = "The model is switched off.";
pub const MODEL_ERROR: &str = "The model couldn't answer.";
pub const DECLINED: &str = "You said no, so I stopped.";
pub const NO_ANSWER_STOP: &str = "You didn't answer in time, so I stopped.";
pub const ASKED: &str = "I need your answer in the box.";
pub const STUCK: &str = "The task got stuck, so I stopped.";
pub const NO_TARGET: &str = "No app window is in front. Click a window and try again.";
pub const NO_SPEECH: &str = "I didn't hear anything. Hold the shortcut until you finish speaking.";
pub const VOICE_UNAVAILABLE: &str =
    "I couldn't hear you. Check your microphone, or type the command.";
pub const NOT_STARTED: &str = "Howl couldn't start that. Try again.";
pub const DELETE_SAVED: &str = "Delete the saved task? This cannot be undone. Answer in the box.";
pub const REPLIES_ON: &str = "Spoken replies on.";

/// Windows' own offline voice is the tray's speaker.
#[cfg(windows)]
impl Speaker for howlpc::voice::windows::Speech {
    fn say(&mut self, text: &str) {
        let _ = howlpc::voice::windows::Speech::say(self, text);
    }

    fn stop(&mut self) {
        let _ = howlpc::voice::windows::Speech::stop(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity_log::Typed;
    use howlpc::{
        actions::contract::Operation,
        uia::contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
    };

    /// A presenter that records what the wrapper passes on, and reports the run state
    /// the wrapper must forward.
    struct Inner {
        stopped: bool,
        paused: bool,
        drive: bool,
        calls: Recorded,
    }

    impl Presenter for Inner {
        fn about_to_act(&mut self, preview: &Preview) -> Proceed {
            self.calls.note(&format!("act {}", preview.text));
            Proceed::Act
        }

        fn step_done(&mut self, clause: &str, report: &Report, _typed: &Typed) {
            self.calls
                .note(&format!("step {clause} {:?}", report.outcome));
        }

        fn step_done_naming(&mut self, clause: &str, report: &Report, control: &str) {
            self.calls
                .note(&format!("named {clause} {control} {:?}", report.outcome));
        }

        fn stopped(&self) -> bool {
            self.stopped
        }

        fn paused(&self) -> bool {
            self.paused
        }

        fn drive(&self) -> bool {
            self.drive
        }
    }

    impl Recorded {
        fn note(&self, line: &str) {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line.to_owned());
        }
    }

    fn report(outcome: StepOutcome, label: Option<&str>) -> Report {
        Report {
            outcome,
            before: Snapshot {
                version: 0,
                quality: TreeQuality::Usable,
                elements: Vec::new(),
            },
            target: label.map(|name| Element {
                reference: ElementRef { snapshot: 0, id: 1 },
                role: Role::Button,
                name: name.to_owned(),
            }),
            operation: label.map(|_| Operation::Invoke),
            gesture: None,
            impact: None,
            bounds: None,
            approved: false,
            suggested: false,
            dialog: None,
            menu_opened: false,
        }
    }

    #[test]
    fn a_step_that_needs_approval_asks_aloud_and_the_wrapper_forwards_the_run_state() {
        let said = Recorded::default();
        let mut inner = Inner {
            stopped: true,
            paused: true,
            drive: true,
            calls: Recorded::default(),
        };
        {
            let say = |text: &'static str| said.note(text);
            let mut speaking = Speaking::new(&mut inner, &say);
            assert!(speaking.stopped(), "stopped is forwarded");
            assert!(speaking.paused(), "paused is forwarded");
            assert!(speaking.drive(), "drive is forwarded");
            let preview = Preview {
                text: "Clicking \"Send\"".into(),
                bounds: None,
                approved: false,
            };
            assert_eq!(speaking.about_to_act(&preview), Proceed::Act);
            speaking.step_done(
                "click Send",
                &report(StepOutcome::NeedsConfirmation(Impact::Send), Some("Send")),
                &Typed::default(),
            );
            assert_eq!(said.take(), [approval(Impact::Send)]);
            speaking.step_done(
                "click Save",
                &report(StepOutcome::Completed(Verification::Verified), Some("Save")),
                &Typed::default(),
            );
            assert!(said.take().is_empty(), "a routine step says nothing");
            speaking.step_done_naming(
                "click Pay",
                &report(StepOutcome::NeedsConfirmation(Impact::Pay), Some("Pay")),
                "Pay",
            );
            assert_eq!(said.take(), [approval(Impact::Pay)]);
        }
        assert_eq!(
            inner.calls.take(),
            [
                "act Clicking \"Send\"".to_owned(),
                format!(
                    "step click Send {:?}",
                    StepOutcome::NeedsConfirmation(Impact::Send)
                ),
                format!(
                    "step click Save {:?}",
                    StepOutcome::Completed(Verification::Verified)
                ),
                format!(
                    "named click Pay Pay {:?}",
                    StepOutcome::NeedsConfirmation(Impact::Pay)
                ),
            ]
        );
    }

    /// A report whose button label echoes the typed text, as an app's Send button can.
    fn echoing(label: &str, typed_text: &str) -> (Report, Typed) {
        let mut typed = Typed::default();
        typed.note(Some(&Operation::SetValue(typed_text.to_owned())));
        (
            report(StepOutcome::NeedsConfirmation(Impact::Send), Some(label)),
            typed,
        )
    }

    #[test]
    fn confirmation_does_not_speak_typed_text_echoed_by_a_label() {
        let secret = "SECRET-7731";
        let (report, typed) = echoing(&format!("Send {secret}"), secret);
        let said = Recorded::default();
        let mut inner = Inner {
            stopped: false,
            paused: false,
            drive: false,
            calls: Recorded::default(),
        };
        let say = |text: &'static str| said.note(text);
        Speaking::new(&mut inner, &say).step_done("click Send", &report, &typed);
        let said = said.take();
        assert_eq!(said, [approval(Impact::Send)]);
        assert!(
            said.iter().all(|line| !line.contains(secret)),
            "the label's echo is never spoken: {said:?}"
        );
    }

    #[test]
    fn confirmation_does_not_speak_typed_text_echoed_with_other_spacing() {
        let secret = "SECRET-7731";
        let spaced = "Secret  7731";
        let (report, typed) = echoing(&format!("Send {spaced}"), secret);
        assert!(
            !typed.hide(&format!("Send {spaced}")).contains("7731"),
            "the log's masker hides it too"
        );
        let said = Recorded::default();
        let mut inner = Inner {
            stopped: false,
            paused: false,
            drive: false,
            calls: Recorded::default(),
        };
        let say = |text: &'static str| said.note(text);
        Speaking::new(&mut inner, &say).step_done("click Send", &report, &typed);
        assert_eq!(
            said.take(),
            [approval(Impact::Send)],
            "a different spacing or case never changes what is said"
        );
    }

    #[test]
    fn spoken_replies_never_contain_text_from_the_screen_or_the_user() {
        let secret = "SECRET-7731";
        let (report, typed) = echoing(&format!("Send {secret}"), secret);
        let said = Recorded::default();
        let mut inner = Inner {
            stopped: false,
            paused: false,
            drive: false,
            calls: Recorded::default(),
        };
        let say = |text: &'static str| said.note(text);
        Speaking::new(&mut inner, &say).step_done("click Send", &report, &typed);
        for text in said.take() {
            assert!(!text.contains(secret), "{text}");
        }
        let line = crate::activity_log::Entry::step_after("click Send", &report, &typed).line();
        assert!(
            !line.contains(secret),
            "the log masks the same text: {line}"
        );
        for impact in [
            Impact::Routine,
            Impact::Send,
            Impact::Delete,
            Impact::Pay,
            Impact::Permissions,
            Impact::Install,
            Impact::Move,
            Impact::Unknown,
            Impact::AdminOrUac,
        ] {
            assert!(!approval(impact).contains(secret));
        }
        for outcome in [
            StepOutcome::Unmatched,
            StepOutcome::Ambiguous,
            StepOutcome::Blocked,
            StepOutcome::Stopped,
        ] {
            assert!(!outcome_sentence(Some(outcome)).contains(secret));
        }
    }

    #[test]
    fn a_failure_with_no_target_is_spoken() {
        let said = sentence(None, Some(NO_TARGET));
        assert_eq!(said, NO_TARGET);
        assert!(
            said.contains("window"),
            "it says what to do about the missing target: {said}"
        );
        assert_ne!(
            said,
            outcome_sentence(None),
            "a known failure does not fall back to the generic sentence"
        );
    }

    #[test]
    fn planner_failures_speak_their_own_reason() {
        let named = [
            (PASSWORD, "password"),
            (ADMIN, "administrator"),
            (MODEL_OFF, "model"),
            (MODEL_ERROR, "model"),
            (DECLINED, "no"),
            (NO_ANSWER_STOP, "answer"),
            (ASKED, "answer"),
            (STUCK, "stuck"),
        ];
        for (reason, word) in named {
            assert!(reason.to_lowercase().contains(word), "{reason}");
        }
        assert!(!PASSWORD.contains("administrator"));
        assert!(!ADMIN.contains("password"));
        assert!(
            !MODEL_ERROR.contains("control"),
            "a model error is not a missing control"
        );
    }

    #[derive(Clone, Default)]
    struct Recorded(Arc<Mutex<Vec<String>>>);

    impl Recorded {
        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
        }
    }

    impl Speaker for Recorded {
        fn say(&mut self, text: &str) {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(format!("say {text}"));
        }
        fn stop(&mut self) {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push("stop".into());
        }
    }

    #[test]
    fn replies_are_off_until_turned_on_and_off_silences_the_one_playing() {
        let heard = Recorded::default();
        let speech = ReplyVoice::new(false, heard.clone());
        speech.reply(DONE);
        assert!(heard.take().is_empty(), "off says nothing");
        speech.set_enabled(true);
        speech.reply(DONE);
        assert_eq!(heard.take(), ["stop", "say Done."]);
        speech.set_enabled(false);
        assert_eq!(heard.take(), ["stop"], "turning it off cuts the reply off");
        speech.reply(DONE);
        assert!(heard.take().is_empty(), "off again says nothing");
    }

    #[test]
    fn a_new_reply_replaces_the_old_one() {
        let heard = Recorded::default();
        let speech = ReplyVoice::new(true, heard.clone());
        speech.reply(DONE);
        speech.reply(STOPPED);
        assert_eq!(
            heard.take(),
            ["stop", "say Done.", "stop", "say Stopped."],
            "the second reply stops the first before it speaks"
        );
        speech.reply("   ");
        assert!(heard.take().is_empty(), "nothing to say is no reply");
    }

    #[test]
    fn stopping_cuts_off_speech() {
        let heard = Recorded::default();
        let speech = ReplyVoice::new(true, heard.clone());
        speech.reply(DONE);
        speech.stop();
        assert_eq!(heard.take(), ["stop", "say Done.", "stop"]);
    }

    #[test]
    fn spoken_replies_are_off_on_a_fresh_install() {
        let dir = std::env::temp_dir().join(format!("howl-speak-{}", std::process::id()));
        let setting = SpeakSetting::at(dir.join("speak-replies"));
        let _ = fs::remove_dir_all(&dir);
        assert!(!setting.load(), "missing is off");
        setting.save(true).expect("saved");
        assert!(setting.load());
        setting.save(true).expect("saved twice");
        assert!(setting.load());
        setting.save(false).expect("cleared");
        assert!(!setting.load());
        setting.save(false).expect("clearing twice is fine");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_outcome_has_one_true_short_sentence() {
        let outcomes = [
            StepOutcome::Unmatched,
            StepOutcome::Ambiguous,
            StepOutcome::NeedsConfirmation(Impact::Send),
            StepOutcome::Blocked,
            StepOutcome::ActionFailed(howlpc::actions::contract::ActionError::Unavailable),
            StepOutcome::Completed(Verification::Verified),
            StepOutcome::Completed(Verification::Unknown),
            StepOutcome::Stopped,
            StepOutcome::Shown,
            StepOutcome::PasswordField,
            StepOutcome::Skipped,
        ];
        for outcome in outcomes {
            let said = outcome_sentence(Some(outcome));
            assert!(!said.is_empty(), "{outcome:?}");
            assert!(said.ends_with(['.', '?']), "{outcome:?}: {said}");
            assert!(
                said.split_whitespace().count() <= 12,
                "{outcome:?} is one short sentence: {said}"
            );
            assert_eq!(sentence(Some(outcome), None), said);
        }
        assert_eq!(outcome_sentence(None), FAILED);
        assert_eq!(
            sentence(None, Some(NO_TARGET)),
            NO_TARGET,
            "a known failure says its own reason, not the outcome's"
        );
    }

    #[test]
    fn an_approval_question_says_the_risk_and_asks_nothing_else() {
        let impacts = [
            Impact::Routine,
            Impact::Send,
            Impact::Delete,
            Impact::Pay,
            Impact::Permissions,
            Impact::Install,
            Impact::Move,
            Impact::Unknown,
            Impact::AdminOrUac,
        ];
        for impact in impacts {
            let said = approval(impact);
            assert!(said.ends_with(['.', '?']), "{impact:?}: {said}");
            assert!(
                said.split_whitespace().count() <= 14,
                "{impact:?} is short: {said}"
            );
            match impact {
                Impact::AdminOrUac => assert!(said.ends_with("can't do that.")),
                _ => assert!(said.contains("may I go ahead?"), "{impact:?}: {said}"),
            }
        }
        assert_eq!(
            approval(Impact::Send),
            "This may send something, so may I go ahead?"
        );
    }

    #[test]
    fn a_step_question_repeats_only_the_fixed_reason() {
        assert_eq!(
            step_question("This may send something."),
            "This may send something, so may I go ahead?"
        );
        assert_eq!(step_question(""), "May I go ahead?");
        assert_eq!(
            step_question("This may delete something"),
            "This may delete something, so may I go ahead?"
        );
    }

    #[test]
    fn the_fixed_reasons_are_distinct_and_never_claim_another_failure() {
        let reasons = [
            PASSWORD,
            ADMIN,
            MODEL_OFF,
            MODEL_ERROR,
            DECLINED,
            NO_ANSWER_STOP,
            ASKED,
            STUCK,
            NO_TARGET,
            NO_SPEECH,
            VOICE_UNAVAILABLE,
            NOT_STARTED,
            DELETE_SAVED,
        ];
        for (index, reason) in reasons.iter().enumerate() {
            assert!(!reason.is_empty());
            assert!(
                !reasons[index + 1..].contains(reason),
                "a reason is said once: {reason}"
            );
        }
        assert!(!PASSWORD.contains("administrator"), "{PASSWORD}");
        assert!(!MODEL_ERROR.contains("control"), "{MODEL_ERROR}");
    }
}
