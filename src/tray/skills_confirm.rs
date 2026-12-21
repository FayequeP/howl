//! A saved-task replay asks about a risky step with the same confirmation the live path
//! uses: the window thread shows the timed OK/Cancel box, where silence counts as no,
//! and writes the answer to the activity log. The replay waits on the command thread
//! for that answer.

use crate::{
    activity_log::{
        Answer, CHARACTER_KEY, Entry, HIDDEN_INSTRUCTION, STOPPED_ANSWER, Typed, control_text,
        types_a_character,
    },
    safety_controls::question::{Kind, Question},
    shell::brief,
};
use howlpc::{
    actions::{contract::Operation, open},
    safety::contract::Impact,
    skills::{replay::Confirmation, task::Part},
    uia::contract::Role,
};
use std::{sync::mpsc, time::SystemTime};

/// One replay step waiting for the person's answer.
pub struct SavedStepQuestion {
    pub task: String,
    pub request: Confirmation,
    /// The text the replay typed before this step.
    pub typed: Typed,
    pub reply: mpsc::Sender<Answer>,
}

impl SavedStepQuestion {
    /// The dialog's parts: which saved step, what it does, and what it would type.
    pub fn dialog(&self) -> Question {
        let class = match self.request.impact {
            Impact::Send => "sends something",
            Impact::Delete => "deletes something",
            Impact::Pay => "pays for something",
            Impact::Permissions => "changes permissions",
            Impact::Install => "installs something",
            _ => "may have an effect Howl cannot judge",
        };
        let mut note = format!(
            "Saved task \"{}\", step {}. Howl asks every time this step replays.",
            self.task,
            self.request.step + 1
        );
        if let Some(value) = &self.request.value {
            note.push_str(&format!(" It will type: {}", brief(value, 200)));
        }
        Question::of(Kind::of_product(self.request.impact))
            .action(self.request.description.to_string())
            .reason(format!("This step {class}."))
            .note(note)
    }

    /// The activity log's record of the answer. Text the step would type, or the replay
    /// typed before it, is never in it.
    pub fn entry(&self, answer: Answer, limit_seconds: u64) -> Entry {
        let description = logged(
            self.request.description.parts(),
            &self.typed,
            self.request.value.as_deref(),
        );
        Entry {
            at: SystemTime::now(),
            instruction: format!(
                "replay \"{}\", step {}: {description}",
                open::for_log(&self.task),
                self.request.step + 1
            ),
            control: "-".into(),
            action: format!("{:?} step", self.request.impact),
            result: match answer {
                Answer::Approved => "will run",
                Answer::Declined | Answer::TimedOut | Answer::Stopped => {
                    "canceled, nothing was run"
                }
            }
            .into(),
            approval: match answer {
                Answer::Approved => "approved by you".into(),
                Answer::Declined => "declined by you".into(),
                Answer::TimedOut => format!("no answer in {limit_seconds} s, counted as no"),
                Answer::Stopped => STOPPED_ANSWER.into(),
            },
        }
    }
}

/// The saved-task delete prompt, asked from the command thread in a spoken
/// "forget morning", but shown by the tray window: it watches Stop while it is
/// open, as the tray menu's delete prompt does.
pub struct DeleteQuestion {
    pub question: String,
    pub reply: mpsc::Sender<Answer>,
}

/// Ask the person to confirm deleting a saved task through the tray window, and
/// wait for its answer. A stop while the box is open is never a yes.
pub fn ask_delete_through(question: &str, post: &dyn Fn(Box<DeleteQuestion>)) -> bool {
    let (reply, answer) = mpsc::channel();
    post(Box::new(DeleteQuestion {
        question: question.to_owned(),
        reply,
    }));
    answer.recv() == Ok(Answer::Approved)
}

/// A step's description as the log writes it, built one part at a time: Howl's own
/// words as they are, each part the person or an app gave without the text in `typed`
/// or `value`, which the step types, and a control named as a step line names it. A
/// question about opening an app first keeps only the app, since the step after it can
/// hold the text it types; a character key is never named; and a step whose value is in
/// none of its given parts is hidden whole.
fn logged(parts: &[Part], typed: &Typed, value: Option<&str>) -> String {
    if let [Part::Words(open), Part::Given(app), Part::Words(then), ..] = parts
        && open == "open "
        && then == " for "
    {
        return format!("open {} first", typed.hide(app));
    }
    let keys = |part: &Part| matches!(part, Part::Keys(keys) if types_a_character(keys));
    if parts.iter().any(keys) {
        return CHARACTER_KEY.to_owned();
    }
    let holds = |part: &Part| match (part, value) {
        (Part::Given(text), Some(value)) => {
            Typed::default().hide_with(text, Some(value)) != Typed::default().hide(text)
        }
        _ => false,
    };
    if value.is_some() && !parts.iter().any(holds) {
        return HIDDEN_INSTRUCTION.to_owned();
    }
    let typing = value.map(|value| Operation::SetValue(value.to_owned()));
    parts
        .iter()
        .map(|part| match part {
            Part::Given(text) => typed.hide_with(text, value),
            Part::Words(text) | Part::Keys(text) => text.clone(),
            Part::Control { role, name } => {
                let label = control_text(name, *role, typing.as_ref(), typed, "");
                match role {
                    _ if typed.names_a_window(name) => label,
                    Role::Button => format!("button \"{label}\""),
                    Role::Checkbox => format!("checkbox \"{label}\""),
                    Role::Edit | Role::Document | Role::Other => label,
                }
            }
        })
        .collect()
}

/// Hand the question to the window thread through `post` and wait for the answer. Only
/// OK clicked in time approves; a question the window thread drops counts as no. A
/// stopped replay asks nothing, and a yes that arrives once it is stopped is no.
/// `typed` is the text the replay typed before, kept out of the log's record.
pub fn ask_through(
    task: &str,
    request: &Confirmation,
    typed: &Typed,
    stopped: &dyn Fn() -> bool,
    post: &dyn Fn(Box<SavedStepQuestion>),
) -> bool {
    if stopped() {
        return false;
    }
    let (reply, answer) = mpsc::channel();
    post(Box::new(SavedStepQuestion {
        task: task.to_owned(),
        request: request.clone(),
        typed: typed.clone(),
        reply,
    }));
    answer.recv() == Ok(Answer::Approved) && !stopped()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety_controls::CONFIRM_TIMEOUT;
    use howlpc::skills::task::{Description, TaskOperation, TaskStep, Template};

    #[test]
    fn spoken_forget_uses_the_stop_aware_prompt() {
        // The command thread asks the tray window, whose prompt watches Stop, and a
        // stop while it is open is never a yes.
        let asked = std::cell::RefCell::new(Vec::new());
        let approved = ask_delete_through("Delete the saved task \"morning\"?", &|question| {
            asked.borrow_mut().push(question.question.clone());
            question.reply.send(Answer::Stopped).unwrap();
        });
        assert_eq!(*asked.borrow(), ["Delete the saved task \"morning\"?"]);
        assert!(!approved, "a stop while the box is open is never a yes");
    }

    fn request(value: Option<&str>) -> Confirmation {
        Confirmation {
            step: 1,
            description: match value {
                Some(value) => TaskStep::Control {
                    anchor: howlpc::skills::contract::Anchor {
                        role: howlpc::uia::contract::Role::Edit,
                        name: "Message".into(),
                    },
                    operation: TaskOperation::Set(Template::literal(value)),
                    impact: Impact::Send,
                }
                .description(),
                None => press("Delete draft").description(),
            },
            impact: if value.is_some() {
                Impact::Send
            } else {
                Impact::Delete
            },
            value: value.map(str::to_owned),
        }
    }

    /// The log line of a declined question about `step`, after the replay typed `typed`.
    fn logged_question(step: &TaskStep, typed: &[&str]) -> String {
        question_line(
            Confirmation {
                step: 2,
                description: step.description(),
                impact: Impact::Delete,
                value: None,
            },
            typed,
        )
    }

    /// The log line of a declined question described by `description`.
    fn logged_question_about(description: Description) -> String {
        question_line(
            Confirmation {
                step: 2,
                description,
                impact: Impact::Delete,
                value: None,
            },
            &[],
        )
    }

    /// The log line of a declined question about opening `app` before `step`.
    fn logged_open_first(app: &str, step: &TaskStep, typed: &[&str]) -> String {
        question_line(
            Confirmation {
                step: 2,
                description: open_first(app, step),
                impact: Impact::Unknown,
                value: None,
            },
            typed,
        )
    }

    fn question_line(request: Confirmation, values: &[&str]) -> String {
        let mut typed = Typed::default();
        for value in values {
            typed.note(Some(&howlpc::actions::contract::Operation::SetValue(
                (*value).into(),
            )));
        }
        SavedStepQuestion {
            task: "weekly note".into(),
            request,
            typed,
            reply: mpsc::channel().0,
        }
        .entry(Answer::Declined, 30)
        .line()
    }

    fn open_first(app: &str, step: &TaskStep) -> Description {
        Description::default()
            .words("open ")
            .given(app)
            .words(" for ")
            .then(step.description())
    }

    fn press(name: &str) -> TaskStep {
        TaskStep::Control {
            anchor: howlpc::skills::contract::Anchor {
                role: howlpc::uia::contract::Role::Button,
                name: name.into(),
            },
            operation: TaskOperation::Invoke,
            impact: Impact::Delete,
        }
    }

    #[test]
    fn a_replay_question_never_logs_mailto_data_in_the_task_name_or_a_control() {
        let line = SavedStepQuestion {
            task: "Weekly draft mailto:demo@example.invalid?body=SyntheticDraftBody".into(),
            request: Confirmation {
                step: 2,
                description: press("Send mailto:demo@example.invalid?body=SyntheticDraftBody")
                    .description(),
                impact: Impact::Send,
                value: None,
            },
            typed: Typed::default(),
            reply: mpsc::channel().0,
        }
        .entry(Answer::Declined, 30)
        .line();
        assert!(line.contains("declined by you"), "{line}");
        for value in ["demo@example.invalid", "SyntheticDraftBody"] {
            assert!(!line.contains(value), "{line}");
        }
    }

    /// A saved name that holds quotes is still one slot.
    #[test]
    fn a_replay_question_hides_typed_text_in_a_name_that_holds_quotes() {
        let line = logged_question(&press("Search for \"4417\""), &["4417"]);
        assert!(!line.contains("4417"), "{line}");
        assert!(
            line.contains("step 3: press button \"Search for \"[typed text hidden]\"\""),
            "{line}"
        );
    }

    /// The app a question would open first is its own slot, hidden from typed text too.
    #[test]
    fn a_replay_question_hides_typed_text_in_the_app_it_opens_first() {
        let line = logged_open_first(
            "C:\\Users\\me\\budget\\report.exe",
            &press("Save"),
            &["budget"],
        );
        assert!(!line.contains("budget"), "{line}");
        assert!(
            line.contains("step 3: open C:\\Users\\me\\[typed text hidden]\\report.exe first |"),
            "{line}"
        );
    }

    /// An edit is named by its kind, as a step line names it, since its saved name can be
    /// what it held.
    #[test]
    fn a_replay_question_names_an_edit_by_its_kind() {
        let client = howlpc::skills::contract::Anchor {
            role: howlpc::uia::contract::Role::Edit,
            name: "Client 5973".into(),
        };
        let typing = TaskStep::Control {
            anchor: client.clone(),
            operation: TaskOperation::Set(Template::literal("x1y2")),
            impact: Impact::Send,
        };
        let typing = question_line(
            Confirmation {
                step: 2,
                description: typing.description(),
                impact: Impact::Send,
                value: Some("x1y2".into()),
            },
            &[],
        );
        let acting = logged_question_about(Description::acting_on(client.role, &client.name));
        for line in [&typing, &acting] {
            assert!(!line.contains("5973"), "{line}");
        }
        assert!(
            typing.contains("step 3: type \"[typed text hidden]\" into edit box |"),
            "{typing}"
        );
        assert!(acting.contains("step 3: act on edit box |"), "{acting}");
    }

    /// The window thread: answers each question with `answer`, keeping the log line.
    fn answer_with(answer: Option<Answer>, request: &Confirmation) -> (bool, Option<String>) {
        let logged = std::sync::Mutex::new(None);
        let approved = ask_through(
            "weekly note",
            request,
            &Typed::default(),
            &|| false,
            &|question| {
                let Some(answer) = answer else {
                    return;
                };
                *logged.lock().unwrap() =
                    Some(question.entry(answer, CONFIRM_TIMEOUT.as_secs()).line());
                question.reply.send(answer).unwrap();
            },
        );
        (approved, logged.into_inner().unwrap())
    }

    #[test]
    fn silence_on_a_replay_question_counts_as_no_and_is_logged_that_way() {
        let (approved, line) = answer_with(Some(Answer::TimedOut), &request(None));
        assert!(!approved);
        let line = line.unwrap();
        assert!(line.contains("no answer in 30 s, counted as no"), "{line}");
        assert!(line.contains("canceled, nothing was run"), "{line}");
        assert!(
            line.contains("replay \"weekly note\", step 2: press button \"Delete draft\""),
            "{line}"
        );
    }

    /// Text the replay typed before is hidden where the question repeats it as a whole
    /// word or phrase; Howl's own words around it stay whole.
    #[test]
    fn a_replay_question_hides_earlier_typed_text_and_keeps_howls_words() {
        let mut typed = Typed::default();
        for value in ["e", "code 4417"] {
            typed.note(Some(&howlpc::actions::contract::Operation::SetValue(
                value.into(),
            )));
        }
        let question = SavedStepQuestion {
            task: "weekly note".into(),
            request: Confirmation {
                step: 2,
                description: press("Delete code 4417").description(),
                impact: Impact::Delete,
                value: None,
            },
            typed,
            reply: mpsc::channel().0,
        };
        let line = question.entry(Answer::Declined, 30).line();
        assert!(
            line.contains("step 3: press button \"Delete [typed text hidden]\" |"),
            "{line}"
        );
    }

    /// Text typed earlier is hidden only in the question's quoted parts, never in
    /// Howl's own words around them.
    #[test]
    fn a_replay_question_keeps_howls_words_whole_after_short_typed_text() {
        let mut typed = Typed::default();
        typed.note(Some(&howlpc::actions::contract::Operation::SetValue(
            "pre".into(),
        )));
        let question = SavedStepQuestion {
            task: "weekly note".into(),
            request: request(None),
            typed,
            reply: mpsc::channel().0,
        };
        let line = question.entry(Answer::Declined, 30).line();
        assert!(
            line.contains("step 2: press button \"Delete draft\" |"),
            "{line}"
        );
    }

    /// A replay question about a character key never names the key.
    #[test]
    fn a_replay_question_about_a_character_key_leaves_the_key_out() {
        let question = SavedStepQuestion {
            task: "weekly note".into(),
            request: Confirmation {
                step: 1,
                description: TaskStep::Press {
                    chord: "7".into(),
                    impact: Impact::Unknown,
                }
                .description(),
                impact: Impact::Unknown,
                value: None,
            },
            typed: Typed::default(),
            reply: mpsc::channel().0,
        };
        let line = question.entry(Answer::Declined, 30).line();
        assert!(
            line.contains("step 2: press 1 character key (key not logged) |"),
            "{line}"
        );
    }

    #[test]
    fn only_ok_in_time_approves_a_replay_step_and_each_answer_is_logged() {
        let (approved, line) = answer_with(Some(Answer::Approved), &request(None));
        assert!(approved);
        assert!(line.unwrap().contains("approved by you"));
        let (approved, line) = answer_with(Some(Answer::Declined), &request(None));
        assert!(!approved);
        assert!(line.unwrap().contains("declined by you"));
        let (approved, line) = answer_with(None, &request(None));
        assert!(!approved, "a question nobody showed is no");
        assert!(line.is_none());
    }

    #[test]
    fn a_stopped_replay_asks_nothing_and_an_ok_after_stop_is_no() {
        let posted = std::cell::Cell::new(false);
        let approved = ask_through(
            "weekly note",
            &request(None),
            &Typed::default(),
            &|| true,
            &|_| {
                posted.set(true);
            },
        );
        assert!(!approved);
        assert!(!posted.get(), "a stopped replay opens no question");

        let stopped = std::cell::Cell::new(false);
        let approved = ask_through(
            "weekly note",
            &request(None),
            &Typed::default(),
            &|| stopped.get(),
            &|question| {
                stopped.set(true);
                question.reply.send(Answer::Approved).unwrap();
            },
        );
        assert!(!approved, "OK that arrives after Stop runs nothing");
    }

    #[test]
    fn a_replay_question_closed_by_stop_is_logged_as_stopped() {
        let (approved, line) = answer_with(Some(Answer::Stopped), &request(None));
        assert!(!approved);
        let line = line.unwrap();
        assert!(line.contains(STOPPED_ANSWER), "{line}");
        assert!(line.contains("canceled, nothing was run"), "{line}");
        for wrong in ["approved", "declined", "no answer in"] {
            assert!(!line.contains(wrong), "{line}");
        }
    }

    #[test]
    fn job_and_replay_titles_identify_the_action_kind() {
        let titles = |kind: Kind, impact: Impact| {
            let job = crate::jobs::job_question(
                "process the invoices",
                &crate::planner::Question {
                    kind,
                    description: format!("Click {}", kind.yes()),
                    reason: kind.reason(),
                    model_note: None,
                },
            );
            let saved = SavedStepQuestion {
                task: "weekly invoices".into(),
                request: Confirmation {
                    step: 0,
                    description: Description::default().words(format!("Click {}", kind.yes())),
                    impact,
                    value: None,
                },
                typed: Typed::default(),
                reply: mpsc::channel().0,
            }
            .dialog();
            (job, saved)
        };
        let (pay_job, pay_saved) = titles(Kind::Pay, Impact::Pay);
        let (delete_job, delete_saved) = titles(Kind::Delete, Impact::Delete);
        assert_eq!(pay_job.title, Kind::Pay.title());
        assert_eq!(delete_job.title, Kind::Delete.title());
        assert_ne!(pay_job.title, delete_job.title);
        assert_eq!(pay_saved.title, Kind::Pay.title());
        assert_eq!(delete_saved.title, Kind::Delete.title());
        assert_ne!(pay_saved.title, delete_saved.title);
        // The context stays visible, separately from the question.
        assert!(
            pay_job
                .note
                .as_deref()
                .is_some_and(|note| note.contains("process the invoices"))
        );
        assert!(
            pay_saved
                .note
                .as_deref()
                .is_some_and(|note| note.contains("weekly invoices") && note.contains("step 1"))
        );
    }

    #[test]
    fn every_log_line_for_an_approval_hides_what_it_would_type() {
        const SECRET: &str = "SECRET-7731";
        let mut typed = Typed::default();
        typed.note(Some(&howlpc::actions::contract::Operation::SetValue(
            SECRET.into(),
        )));
        let question = SavedStepQuestion {
            task: "weekly note".into(),
            request: Confirmation {
                step: 1,
                description: Description::default()
                    .words("type ")
                    .given(SECRET)
                    .words(" into ")
                    .then(press(SECRET).description()),
                impact: Impact::Send,
                value: Some(SECRET.into()),
            },
            typed,
            reply: mpsc::channel().0,
        };
        // The dialog may show what it would type: that is what the person approves.
        let shown = question.dialog();
        assert!(
            shown
                .note
                .as_deref()
                .is_some_and(|note| note.contains(SECRET))
        );
        // The log never does, whichever answer is written.
        for answer in [
            Answer::Approved,
            Answer::Declined,
            Answer::TimedOut,
            Answer::Stopped,
        ] {
            let line = question.entry(answer, CONFIRM_TIMEOUT.as_secs()).line();
            assert!(!line.contains(SECRET), "{answer:?}: {line}");
            assert!(!line.contains("7731"), "{answer:?}: {line}");
            assert!(line.contains(crate::activity_log::HIDDEN_TEXT), "{line}");
        }
    }

    #[test]
    fn text_a_replay_step_would_type_stays_out_of_the_log() {
        let (_, line) = answer_with(Some(Answer::Declined), &request(Some("hunter2-secret")));
        let line = line.unwrap();
        assert!(!line.contains("hunter2-secret"), "{line}");
        assert!(line.contains(crate::activity_log::HIDDEN_TEXT), "{line}");
    }

    #[test]
    fn a_question_to_open_an_app_first_never_logs_the_step_text() {
        let open_first = Confirmation {
            step: 0,
            description: open_first(
                "powershell",
                &TaskStep::Control {
                    anchor: howlpc::skills::contract::Anchor {
                        role: howlpc::uia::contract::Role::Edit,
                        name: "Text editor".into(),
                    },
                    operation: TaskOperation::Set(Template::literal("meet me at 5, code 4417")),
                    impact: Impact::Routine,
                },
            ),
            impact: Impact::Unknown,
            value: None,
        };
        for answer in [
            Some(Answer::Approved),
            Some(Answer::Declined),
            Some(Answer::TimedOut),
        ] {
            let (_, line) = answer_with(answer, &open_first);
            let line = line.unwrap();
            assert!(!line.contains("4417"), "{line}");
            assert!(!line.contains("meet me"), "{line}");
            assert!(line.contains("step 1: open powershell first"), "{line}");
        }
    }
}
