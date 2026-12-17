//! What Howl says aloud when a request ends or waits for an answer, and the "Speak
//! replies" setting that turns it off.
//!
//! A reply is one short sentence in Howl's own words. Names follow the activity log's
//! masking: a control is named as the log names it, and only a button's or checkbox's
//! label survives as itself, so typed text, a field's content and anything from a
//! password field are never spoken. Speaking is output only: a spoken question is
//! answered in the question box, never by voice, and adds no way to approve.

use crate::{
    activity_log::{self, Answer},
    shell::ConfirmationDetail,
};
use howlpc::{
    actions::contract::Operation, core::contract::StepOutcome, migrate::DATA_DIR,
    overlay::contract::WolfState, safety::contract::Impact, uia::contract::Role,
    verification::contract::Verification,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
};

/// Present while "Speak replies" is off. Replies are spoken by default.
const OFF_MARKER: &str = "speak-replies-off";
/// Longest control name spoken, in characters; a longer one is cut at a word.
const NAME_LIMIT: usize = 40;
/// Said in place of a control whose name could hold typed text or a field's content.
const UNNAMED: &str = "this control";

/// Says a sentence aloud. A new sentence cuts off the one being spoken.
pub trait Speaker {
    fn speak(&mut self, text: &str);
    fn stop(&mut self);
}

/// The tray's spoken replies: each new reply cuts off the last, and with "Speak
/// replies" off nothing is spoken.
pub struct ReplyVoice<S: Speaker> {
    speaker: S,
    on: bool,
}

impl<S: Speaker> ReplyVoice<S> {
    pub fn new(speaker: S, on: bool) -> Self {
        Self { speaker, on }
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    /// A new reply: stop the one still being spoken, then say `sentence`, if any.
    pub fn reply(&mut self, sentence: Option<&str>) {
        if !self.on {
            return;
        }
        self.speaker.stop();
        if let Some(sentence) = sentence {
            self.speaker.speak(sentence);
        }
    }

    /// Turning replies off stops the one being spoken.
    pub fn set_on(&mut self, on: bool) {
        if self.on && !on {
            self.speaker.stop();
        }
        self.on = on;
    }
}

/// What to say when a request ends or stops to ask. `wolf` is the wolf the request chose
/// for itself, such as a saved-task command's; it says how it ended more truly than the
/// outcome does. Nothing is said for a request that ended without acting or asking.
pub fn finished(
    outcome: Option<StepOutcome>,
    wolf: Option<WolfState>,
    model_question: bool,
    confirmation: Option<&ConfirmationDetail>,
) -> Option<String> {
    if let Some(detail) = confirmation {
        return confirmation_question(detail);
    }
    if model_question {
        return Some("I have a question for you. It's on screen.".into());
    }
    let sentence = match (wolf, outcome) {
        (Some(wolf), _) => match wolf {
            WolfState::Done => "Done.",
            WolfState::Error => "That didn't work.",
            WolfState::Stopped => "Stopped.",
            WolfState::NotConfirmed => "Canceled.",
            WolfState::Idle
            | WolfState::Listening
            | WolfState::Working
            | WolfState::Targeting
            | WolfState::Asking => return None,
        },
        (None, Some(outcome)) => outcome_sentence(outcome),
        (None, None) => return None,
    };
    Some(sentence.into())
}

fn outcome_sentence(outcome: StepOutcome) -> &'static str {
    match outcome {
        StepOutcome::Completed(Verification::Verified) => "Done.",
        StepOutcome::Completed(Verification::Unknown) => {
            "I did it, but I couldn't confirm that it worked."
        }
        StepOutcome::Unmatched => "I couldn't find that control.",
        StepOutcome::Ambiguous => "More than one control matches. Which one did you mean?",
        StepOutcome::NeedsConfirmation(_) => "I need your answer before I go on.",
        StepOutcome::Blocked => "I never run administrator actions.",
        StepOutcome::ActionFailed(_) => "That didn't work.",
        StepOutcome::Stopped => "Stopped.",
        StepOutcome::Shown => "It's outlined on screen.",
        StepOutcome::PasswordField => "I don't type into password fields.",
    }
}

/// What to say once the question box is answered. A yes says nothing: the action's own
/// result follows. A no cancels only the step asked about, since earlier steps of the
/// same request may already have run.
pub fn answered(answer: Answer) -> Option<&'static str> {
    match answer {
        Answer::Approved => None,
        Answer::Declined => Some("Canceled."),
        Answer::TimedOut => Some("No answer, so I canceled it."),
        Answer::Stopped => Some("Stopped."),
    }
}

/// The spoken form of a question about one step of a multi-step task or saved task.
/// `reason` is Howl's own fixed wording of why it asks, never the step's description,
/// which can quote the text the step types.
pub fn step_question(reason: &'static str) -> String {
    join(reason, "Should I go ahead?")
}

/// Howl's fixed wording of why it asks about an action of this impact.
pub fn impact_reason(impact: Impact) -> &'static str {
    match impact {
        Impact::Routine => "",
        Impact::Send => "This may send something.",
        Impact::Delete => "This may delete something.",
        Impact::Pay => "This may spend money.",
        Impact::Permissions => "This may change permissions or settings.",
        Impact::Install => "This may install or remove software.",
        Impact::Unknown => "I can't tell what this control does.",
        Impact::AdminOrUac => "This needs administrator rights.",
    }
}

/// The question box's question, spoken. `None` when the tray shows no box for it.
fn confirmation_question(detail: &ConfirmationDetail) -> Option<String> {
    let reason = impact_reason(detail.impact);
    if detail.gesture.is_some() {
        return Some(join(reason, "Should I go ahead?"));
    }
    let verb = match &detail.operation {
        Operation::Invoke => "click",
        Operation::SetValue(text) if text.is_empty() => "clear",
        Operation::SetValue(_) => "type into",
        Operation::Append(_) | Operation::AppendSpoken(_) => "add text to",
        Operation::Toggle => "toggle",
        Operation::Select => "select",
        Operation::Scroll { .. } => "scroll",
        Operation::Explorer(_) => return None,
    };
    Some(join(
        reason,
        &format!("Should I {verb} {}?", spoken_control(detail)),
    ))
}

/// The control a question is about, as the activity log names it. A text field is
/// named by its kind, and any name that could hold typed text or a value is not said.
fn spoken_control(detail: &ConfirmationDetail) -> String {
    let instruction = activity_log::instruction_text(&detail.clause, Some(&detail.operation));
    let logged = activity_log::control_text(
        &detail.target,
        detail.role,
        Some(&detail.operation),
        &instruction,
    );
    match detail.role {
        Role::Edit => return "the edit box".into(),
        Role::Document => return "the document".into(),
        Role::Button | Role::Checkbox | Role::Other => {}
    }
    let name = words(&logged);
    let masked = detail.role == Role::Other && name == "control";
    if name.is_empty() || masked || logged.contains(activity_log::HIDDEN_TEXT) {
        UNNAMED.into()
    } else {
        name
    }
}

/// `name` on one line of plain words, cut at a word when it is long.
fn words(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut spoken = String::new();
    for word in clean.split_whitespace() {
        let length = spoken.chars().count() + usize::from(!spoken.is_empty());
        if length + word.chars().count() > NAME_LIMIT {
            if spoken.is_empty() {
                spoken.extend(word.chars().take(NAME_LIMIT));
            }
            break;
        }
        if !spoken.is_empty() {
            spoken.push(' ');
        }
        spoken.push_str(word);
    }
    spoken
}

fn join(reason: &str, question: &str) -> String {
    if reason.is_empty() {
        question.to_owned()
    } else {
        format!("{reason} {question}")
    }
}

/// Where the "Speak replies" setting is kept.
pub fn setting_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|root| PathBuf::from(root).join(DATA_DIR).join(OFF_MARKER))
}

/// Whether replies are spoken: on unless the user turned them off.
pub fn load_setting(path: Option<&Path>) -> bool {
    !path.is_some_and(Path::exists)
}

pub fn save_setting(path: &Path, on: bool) -> io::Result<()> {
    if on {
        match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    } else {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, "off\n")
    }
}

/// Plays audio that [`serve`] made.
pub trait Player {
    fn play(&mut self, audio: Vec<u8>);
    fn stop(&mut self);
}

/// A [`Speaker`] that hands each sentence to a speech thread running [`serve`], so the
/// tray never waits for a voice. Only the newest request is ever played.
pub struct Queued {
    requests: Sender<Option<String>>,
    latest: Arc<AtomicU64>,
}

/// The speech thread's side of [`Queued`].
pub struct Line {
    requests: Receiver<Option<String>>,
    latest: Arc<AtomicU64>,
    seen: u64,
}

pub fn queued() -> (Queued, Line) {
    let (requests, received) = mpsc::channel();
    let latest = Arc::new(AtomicU64::new(0));
    (
        Queued {
            requests,
            latest: latest.clone(),
        },
        Line {
            requests: received,
            latest,
            seen: 0,
        },
    )
}

impl Queued {
    fn send(&mut self, request: Option<String>) {
        self.latest.fetch_add(1, Ordering::SeqCst);
        let _ = self.requests.send(request);
    }
}

impl Speaker for Queued {
    fn speak(&mut self, text: &str) {
        self.send(Some(text.to_owned()));
    }

    fn stop(&mut self) {
        self.send(None);
    }
}

impl Line {
    /// Whether a request newer than the one being handled has been made.
    fn overtaken(&self) -> bool {
        self.latest.load(Ordering::SeqCst) != self.seen
    }
}

/// Speak each request until the [`Queued`] side is dropped. Every request first stops
/// what is playing. A sentence is played only while it is still the newest request,
/// checked again after `synthesize`, which takes a while.
pub fn serve(
    mut line: Line,
    mut synthesize: impl FnMut(&str) -> Option<Vec<u8>>,
    player: &mut impl Player,
) {
    while let Ok(request) = line.requests.recv() {
        line.seen += 1;
        player.stop();
        let Some(text) = request else { continue };
        if line.overtaken() {
            continue;
        }
        let Some(audio) = synthesize(&text) else {
            continue;
        };
        if !line.overtaken() {
            player.play(audio);
        }
    }
    player.stop();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::{ConfirmationDetail, GestureApproval};
    use howlpc::{
        actions::{
            contract::{ActionError, ExplorerCommand},
            gesture::{Click, Gesture},
        },
        uia::contract::{Element, ElementRef, Snapshot, TreeQuality},
    };
    use std::{
        cell::RefCell,
        rc::Rc,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[derive(Clone, Default)]
    struct FakeSpeaker(Rc<RefCell<Vec<String>>>);

    impl Speaker for FakeSpeaker {
        fn speak(&mut self, text: &str) {
            self.0.borrow_mut().push(format!("say {text}"));
        }

        fn stop(&mut self) {
            self.0.borrow_mut().push("stop".into());
        }
    }

    fn detail(
        impact: Impact,
        target: &str,
        role: Role,
        operation: Operation,
    ) -> ConfirmationDetail {
        ConfirmationDetail {
            impact,
            target: target.into(),
            role,
            operation,
            clause: format!("click {target}"),
            remaining: String::new(),
            clarification: None,
            gesture: None,
        }
    }

    #[test]
    fn each_way_a_request_ends_is_one_short_sentence() {
        let cases = [
            (StepOutcome::Completed(Verification::Verified), "Done."),
            (
                StepOutcome::Completed(Verification::Unknown),
                "I did it, but I couldn't confirm that it worked.",
            ),
            (StepOutcome::Unmatched, "I couldn't find that control."),
            (
                StepOutcome::Ambiguous,
                "More than one control matches. Which one did you mean?",
            ),
            (
                StepOutcome::NeedsConfirmation(Impact::Send),
                "I need your answer before I go on.",
            ),
            (StepOutcome::Blocked, "I never run administrator actions."),
            (
                StepOutcome::ActionFailed(ActionError::Unavailable),
                "That didn't work.",
            ),
            (StepOutcome::Stopped, "Stopped."),
            (StepOutcome::Shown, "It's outlined on screen."),
            (
                StepOutcome::PasswordField,
                "I don't type into password fields.",
            ),
        ];
        for (outcome, sentence) in cases {
            assert_eq!(
                finished(Some(outcome), None, false, None).as_deref(),
                Some(sentence),
                "{outcome:?}"
            );
        }
        assert_eq!(finished(None, None, false, None), None);
    }

    /// A saved-task command's wolf says how it ended; its outcome alone would call a
    /// failed replay "stopped".
    #[test]
    fn a_request_s_own_wolf_decides_what_is_said() {
        let failed = Some(StepOutcome::Stopped);
        let cases = [
            (WolfState::Done, Some("Done.")),
            (WolfState::Error, Some("That didn't work.")),
            (WolfState::Stopped, Some("Stopped.")),
            (WolfState::NotConfirmed, Some("Canceled.")),
            (WolfState::Idle, None),
            (WolfState::Asking, None),
        ];
        for (wolf, sentence) in cases {
            assert_eq!(
                finished(failed, Some(wolf), false, None).as_deref(),
                sentence,
                "{wolf:?}"
            );
        }
    }

    #[test]
    fn a_question_from_the_model_is_announced_not_read_out() {
        assert_eq!(
            finished(Some(StepOutcome::Unmatched), None, true, None).as_deref(),
            Some("I have a question for you. It's on screen.")
        );
    }

    #[test]
    fn an_approval_question_says_why_and_what_it_would_do() {
        let cases = [
            (
                detail(Impact::Send, "Send", Role::Button, Operation::Invoke),
                Some("This may send something. Should I click Send?"),
            ),
            (
                detail(
                    Impact::Delete,
                    "Delete draft",
                    Role::Button,
                    Operation::Invoke,
                ),
                Some("This may delete something. Should I click Delete draft?"),
            ),
            (
                detail(Impact::Pay, "Pay now", Role::Button, Operation::Invoke),
                Some("This may spend money. Should I click Pay now?"),
            ),
            (
                detail(Impact::Install, "Install", Role::Button, Operation::Invoke),
                Some("This may install or remove software. Should I click Install?"),
            ),
            (
                detail(
                    Impact::Permissions,
                    "Allow",
                    Role::Checkbox,
                    Operation::Toggle,
                ),
                Some("This may change permissions or settings. Should I toggle Allow?"),
            ),
            (
                detail(Impact::Unknown, "Go", Role::Button, Operation::Invoke),
                Some("I can't tell what this control does. Should I click Go?"),
            ),
            (
                detail(Impact::AdminOrUac, "Yes", Role::Button, Operation::Invoke),
                Some("This needs administrator rights. Should I click Yes?"),
            ),
            (
                detail(Impact::Routine, "Next", Role::Button, Operation::Invoke),
                Some("Should I click Next?"),
            ),
            (
                detail(
                    Impact::Delete,
                    "Body",
                    Role::Edit,
                    Operation::SetValue(String::new()),
                ),
                Some("This may delete something. Should I clear the edit box?"),
            ),
            (
                detail(
                    Impact::Send,
                    "Notes",
                    Role::Document,
                    Operation::Append("hi".into()),
                ),
                Some("This may send something. Should I add text to the document?"),
            ),
            (
                detail(
                    Impact::Delete,
                    "Archive",
                    Role::Other,
                    Operation::Explorer(ExplorerCommand::CreateFolder("Archive".into())),
                ),
                None,
            ),
        ];
        for (asked, sentence) in cases {
            for outcome in [None, Some(StepOutcome::NeedsConfirmation(asked.impact))] {
                assert_eq!(
                    finished(outcome, None, false, Some(&asked)).as_deref(),
                    sentence,
                    "{asked:?}"
                );
            }
        }
    }

    #[test]
    fn a_gesture_question_names_no_control() {
        let element = Element {
            reference: ElementRef { snapshot: 1, id: 2 },
            role: Role::Edit,
            name: "meet me at 5, code 4417".into(),
        };
        let snapshot = Snapshot {
            version: 1,
            quality: TreeQuality::Usable,
            elements: vec![element.clone()],
        };
        let gesture = Gesture::Click {
            target: element.reference,
            click: Click::Right,
        };
        let asked = ConfirmationDetail {
            gesture: Some(GestureApproval {
                words: gesture.words(&snapshot),
                gesture,
                touched: vec![(element.name.clone(), Role::Edit)],
                identities: vec![None],
                approved: Vec::new(),
            }),
            ..detail(Impact::Delete, &element.name, Role::Edit, Operation::Invoke)
        };
        assert_eq!(
            finished(None, None, false, Some(&asked)).as_deref(),
            Some("This may delete something. Should I go ahead?")
        );
    }

    /// The same secrets as the activity log's masking tests: a typed password, a field that
    /// reports its content as its name, a value control and a label that holds the typed
    /// value, in any case.
    #[test]
    fn typed_text_field_content_and_passwords_are_never_spoken() {
        let secret = "Hunter2-Correct-Horse";
        let echoed = "meet me at 5, code 4417";
        let value = "Confidential: Q3 layoffs";
        let asked = |target: &str, role, operation, clause: &str| ConfirmationDetail {
            clause: clause.into(),
            ..detail(Impact::Send, target, role, operation)
        };
        let cases = [
            asked(
                "Password",
                Role::Edit,
                Operation::SetValue(secret.into()),
                &format!("type {secret} into the password box"),
            ),
            asked(
                "PIN",
                Role::Edit,
                Operation::Append(secret.to_lowercase()),
                &format!("ADD {} TO PIN", secret.to_uppercase()),
            ),
            asked(
                "Password",
                Role::Edit,
                Operation::SetValue("hunter 2".into()),
                "type hunter two in password",
            ),
            asked(
                echoed,
                Role::Edit,
                Operation::SetValue(echoed.into()),
                &format!("type {echoed} into {echoed}"),
            ),
            asked(echoed, Role::Document, Operation::Invoke, "click the note"),
            asked(
                value,
                Role::Other,
                Operation::Select,
                "select the label list",
            ),
            asked(value, Role::Other, Operation::Invoke, "open the label list"),
            asked(
                &format!("Send \"{}\" now", secret.to_uppercase()),
                Role::Button,
                Operation::SetValue(secret.into()),
                &format!("write {secret} in message"),
            ),
            asked(
                &format!("Search: {secret}"),
                Role::Button,
                Operation::Append(secret.to_lowercase()),
                &format!("add {secret} to search"),
            ),
            asked(echoed, Role::Other, Operation::Toggle, "toggle it"),
        ];
        for case in &cases {
            let spoken = finished(None, None, false, Some(case)).unwrap();
            let lower = spoken.to_lowercase();
            for leak in [
                secret.to_lowercase().as_str(),
                "hunter",
                "horse",
                "meet",
                "4417",
                "layoffs",
                "typed text hidden",
            ] {
                assert!(!lower.contains(leak), "{leak} spoken in: {spoken}");
            }
            assert!(spoken.ends_with('?'), "{spoken}");
        }
        assert_eq!(
            finished(None, None, false, Some(&cases[0])).as_deref(),
            Some("This may send something. Should I type into the edit box?")
        );
        assert_eq!(
            finished(None, None, false, Some(&cases[5])).as_deref(),
            Some("This may send something. Should I select this control?")
        );
        assert_eq!(
            finished(None, None, false, Some(&cases[7])).as_deref(),
            Some("This may send something. Should I type into this control?")
        );
    }

    /// A value control's name is said only when the user's own words already said it,
    /// as the log writes it.
    #[test]
    fn a_value_control_is_named_only_when_the_instruction_names_it() {
        let named = ConfirmationDetail {
            clause: "select High priority".into(),
            ..detail(
                Impact::Send,
                "High priority",
                Role::Other,
                Operation::Select,
            )
        };
        assert_eq!(
            finished(None, None, false, Some(&named)).as_deref(),
            Some("This may send something. Should I select High priority?")
        );
    }

    #[test]
    fn a_control_name_is_spoken_as_one_short_line() {
        let cases = [
            ("  Send\r\nnow\t", "Send now"),
            ("\"Save\" as…", "\"Save\" as…"),
            ("Dr. Smith's report.docx", "Dr. Smith's report.docx"),
            (
                "Send the quarterly report to everyone in finance and legal today",
                "Send the quarterly report to everyone in",
            ),
            (
                "Supercalifragilisticexpialidocious-and-then-some-more",
                "Supercalifragilisticexpialidocious-and-t",
            ),
            ("Café ✓", "Café ✓"),
            ("   ", "this control"),
        ];
        for (name, spoken) in cases {
            let asked = detail(Impact::Routine, name, Role::Button, Operation::Invoke);
            assert_eq!(
                finished(None, None, false, Some(&asked)),
                Some(format!("Should I click {spoken}?")),
                "{name:?}"
            );
        }
    }

    #[test]
    fn each_answer_to_the_question_box_is_said_truly() {
        assert_eq!(answered(Answer::Approved), None);
        assert_eq!(answered(Answer::Declined), Some("Canceled."));
        assert_eq!(
            answered(Answer::TimedOut),
            Some("No answer, so I canceled it.")
        );
        assert_eq!(answered(Answer::Stopped), Some("Stopped."));
    }

    #[test]
    fn a_step_question_speaks_only_howl_s_own_reason() {
        assert_eq!(
            step_question(impact_reason(Impact::Pay)),
            "This may spend money. Should I go ahead?"
        );
        assert_eq!(step_question(""), "Should I go ahead?");
    }

    #[test]
    fn a_new_reply_stops_the_one_being_spoken() {
        let speaker = FakeSpeaker::default();
        let mut voice = ReplyVoice::new(speaker.clone(), true);
        voice.reply(Some("This may send something. Should I click Send?"));
        voice.reply(Some("Done."));
        voice.reply(None);
        assert_eq!(
            *speaker.0.borrow(),
            [
                "stop",
                "say This may send something. Should I click Send?",
                "stop",
                "say Done.",
                "stop",
            ]
        );
    }

    #[test]
    fn with_speak_replies_off_nothing_is_spoken() {
        let speaker = FakeSpeaker::default();
        let mut voice = ReplyVoice::new(speaker.clone(), false);
        voice.reply(Some("Done."));
        voice.reply(None);
        assert!(!voice.is_on());
        assert!(speaker.0.borrow().is_empty());

        let mut voice = ReplyVoice::new(speaker.clone(), true);
        voice.reply(Some("Should I click Send?"));
        voice.set_on(false);
        voice.reply(Some("Done."));
        voice.set_on(false);
        assert_eq!(
            *speaker.0.borrow(),
            ["stop", "say Should I click Send?", "stop"]
        );
        voice.set_on(true);
        voice.reply(Some("Done."));
        assert_eq!(speaker.0.borrow().last().unwrap(), "say Done.");
    }

    #[test]
    fn speak_replies_is_on_by_default_and_remembered_when_turned_off() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "howlpc-speak-replies-{}-{nanos}",
            std::process::id()
        ));
        let path = dir.join("HowlPC").join(OFF_MARKER);
        assert!(load_setting(None));
        assert!(load_setting(Some(&path)));
        save_setting(&path, true).unwrap();
        assert!(load_setting(Some(&path)));
        save_setting(&path, false).unwrap();
        assert!(!load_setting(Some(&path)));
        save_setting(&path, false).unwrap();
        assert!(!load_setting(Some(&path)));
        save_setting(&path, true).unwrap();
        assert!(load_setting(Some(&path)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[derive(Default)]
    struct FakePlayer(Vec<String>);

    impl Player for FakePlayer {
        fn play(&mut self, audio: Vec<u8>) {
            self.0
                .push(format!("play {}", String::from_utf8(audio).unwrap()));
        }

        fn stop(&mut self) {
            self.0.push("stop".into());
        }
    }

    /// Requests made while the thread was busy leave only the newest to be played.
    #[test]
    fn the_speech_thread_plays_only_the_newest_reply() {
        let (mut speaker, line) = queued();
        speaker.speak("Should I click Send?");
        speaker.stop();
        speaker.speak("Done.");
        drop(speaker);
        let mut player = FakePlayer::default();
        let mut synthesized = Vec::new();
        serve(
            line,
            |text| {
                synthesized.push(text.to_owned());
                Some(text.as_bytes().to_vec())
            },
            &mut player,
        );
        assert_eq!(synthesized, ["Done."]);
        assert_eq!(player.0, ["stop", "stop", "stop", "play Done.", "stop"]);
    }

    /// A reply that arrives while the last one is still being made into audio stops that
    /// one from ever playing.
    #[test]
    fn a_reply_made_while_the_last_was_synthesized_cuts_it_off() {
        let (mut speaker, line) = queued();
        speaker.speak("Should I click Send?");
        let mut newer = Some(speaker);
        let mut player = FakePlayer::default();
        serve(
            line,
            |text| {
                if let Some(mut speaker) = newer.take() {
                    speaker.speak("Stopped.");
                }
                Some(text.as_bytes().to_vec())
            },
            &mut player,
        );
        assert_eq!(player.0, ["stop", "stop", "play Stopped.", "stop"]);
    }

    #[test]
    fn audio_that_could_not_be_made_is_skipped() {
        let (mut speaker, line) = queued();
        speaker.speak("Done.");
        drop(speaker);
        let mut player = FakePlayer::default();
        serve(line, |_| None, &mut player);
        assert_eq!(player.0, ["stop", "stop"]);
    }
}
