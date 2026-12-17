//! A saved-task replay asks about a risky step with the same confirmation the live path
//! uses: the window thread shows the timed OK/Cancel box, where silence counts as no,
//! and writes the answer to the activity log. The replay waits on the command thread
//! for that answer.

use crate::{
    activity_log::{
        Answer, CHARACTER_KEY, Entry, HIDDEN_INSTRUCTION, STOPPED_ANSWER, Typed, types_a_character,
    },
    shell::brief,
};
use howlpc::{safety::contract::Impact, skills::replay::Confirmation};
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
    /// The text of the confirmation box.
    pub fn question(&self) -> String {
        let class = match self.request.impact {
            Impact::Send => "sends something",
            Impact::Delete => "deletes something",
            Impact::Pay => "pays for something",
            Impact::Permissions => "changes permissions",
            Impact::Install => "installs something",
            _ => "may have an effect Howl cannot judge",
        };
        let mut text = format!(
            "Saved task \"{}\", step {}: {}.\r\n\r\nThis step {class}. Press OK to run it.\r\n\r\nHowl asks every time this step replays.",
            self.task,
            self.request.step + 1,
            self.request.description
        );
        if let Some(value) = &self.request.value {
            text.push_str(&format!("\r\n\r\nIt will type: {}", brief(value, 200)));
        }
        text
    }

    /// The activity log's record of the answer. Text the step would type, or the replay
    /// typed before it, is never in it.
    pub fn entry(&self, answer: Answer, limit_seconds: u64) -> Entry {
        let description = &self.request.description;
        let description = match self.request.value.as_deref() {
            Some(value) if quoted_holds(description, value) => {
                hide_quoted(description, &self.typed, Some(value))
            }
            Some(_) => HIDDEN_INSTRUCTION.to_owned(),
            None if presses_a_character(description) => CHARACTER_KEY.to_owned(),
            None => match opens_first(description) {
                Some(app) => format!("open {app} first"),
                None => hide_quoted(description, &self.typed, None),
            },
        };
        Entry {
            at: SystemTime::now(),
            instruction: format!(
                "replay \"{}\", step {}: {description}",
                self.task,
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

/// `description` with the text in `typed`, and `value` this step types, hidden in its
/// quoted parts, where a step's description holds names, values and titles. Howl's own
/// words between them are never searched.
fn hide_quoted(description: &str, typed: &Typed, value: Option<&str>) -> String {
    description
        .split('"')
        .enumerate()
        .map(|(index, part)| match index % 2 {
            1 => typed.hide_with(part, value),
            _ => part.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\"")
}

/// Whether a quoted part of `description` holds `value` as [`hide_quoted`] hides it.
fn quoted_holds(description: &str, value: &str) -> bool {
    !value.trim().is_empty()
        && hide_quoted(description, &Typed::default(), Some(value)) != description
}

/// Whether `description` is a key press step, "press <keys>", that types a character.
fn presses_a_character(description: &str) -> bool {
    description
        .strip_prefix("press ")
        .is_some_and(types_a_character)
}

/// The app in a question about opening it before a step, "open <app> for <step>". The
/// step's own description can hold the text it types, so only the app is kept.
fn opens_first(description: &str) -> Option<&str> {
    description
        .strip_prefix("open ")?
        .split_once(" for ")
        .map(|(app, _)| app)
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

    fn request(value: Option<&str>) -> Confirmation {
        Confirmation {
            step: 1,
            description: match value {
                Some(value) => format!("type \"{value}\" into field \"Message\""),
                None => "press button \"Delete draft\"".into(),
            },
            impact: if value.is_some() {
                Impact::Send
            } else {
                Impact::Delete
            },
            value: value.map(str::to_owned),
        }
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
                description: "press button \"Delete code 4417\"".into(),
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
                description: "press 7".into(),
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
            description:
                "open powershell for type \"meet me at 5, code 4417\" into field \"Text editor\""
                    .into(),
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
