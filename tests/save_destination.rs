//! Where a path the user asks to save to may go: whole, into the file-name box of the
//! real Save As dialog, and nowhere else without a question.

use howlpc::planner::{
    Approval, Boundaries, Limits, Model, ModelError, Outcome, Prompt, Task,
    fakes::{FakeClock, FakeScreen, ScriptedApprover, ScriptedInbox, trace},
};
use std::collections::VecDeque;

const NOTE: u32 = 3;
const NAME: u32 = 5;
const SAVE: u32 = 6;
const SEARCH: u32 = 7;
const SAVE_JUNE: &str = r"save this note to C:\w\june.txt";
const SAVE_PLAN: &str = r"save this note to C:\w\garden plan.txt";
const JUNE: &str = r"C:\w\june.txt";
const JULY: &str = r"C:\w\july.txt";

struct Ran {
    outcome: Outcome,
    questions: Vec<(String, &'static str)>,
    prompts: Vec<String>,
    screen: FakeScreen,
}

impl Ran {
    /// The note, the file name and how often Save was clicked.
    fn left(&self) -> (String, String, usize) {
        let saves = self
            .screen
            .invoked()
            .into_iter()
            .filter(|name| *name == "Save");
        (
            self.screen.value(NOTE),
            self.screen.value(NAME),
            saves.count(),
        )
    }

    fn asked(&self) -> usize {
        self.questions.len()
    }
}

#[derive(Clone, Copy)]
enum Do<'a> {
    Type(u32, &'a str),
    Save,
}
use Do::{Save, Type};

/// Writes one action a reply, each its own step, cancelling a step that did not finish.
struct Planner {
    acts: VecDeque<String>,
    prompts: Vec<String>,
}

impl Model for Planner {
    fn reply<'a>(
        &'a mut self,
        prompt: &Prompt,
    ) -> Box<dyn Iterator<Item = Result<String, ModelError>> + 'a> {
        self.prompts.push(prompt.user.clone());
        let held: String = prompt
            .user
            .lines()
            .filter_map(|line| line.strip_prefix("step ")?.split_once(' '))
            .filter(|(_, state)| state.starts_with("failed") || state.starts_with("queued"))
            .map(|(step, _)| format!("{{\"cancel\":{step}}}\n"))
            .collect();
        let (step, act) = prompt
            .user
            .rsplit_once("Next ids: step ")
            .and_then(|(_, ids)| ids.trim().split_once(", act "))
            .expect("the prompt gives the next ids");
        let reply = match self.acts.pop_front() {
            Some(what) => format!("{held}{{\"act\":{act},\"step\":{step},{what}}}\n"),
            None => "{\"ask\":\"What now?\"}\n".to_owned(),
        };
        Box::new(std::iter::once(Ok(reply)))
    }
}

/// Notepad with its Save As dialog, one reply for each of `acts`, each its own step.
/// `said` are the user's later words at the given polls; there are two for each reply.
/// Every question is refused.
fn run(request: &str, said: &[(usize, &str)], acts: &[Do]) -> Ran {
    run_on(request, said, acts, Approval::Declined, |screen| {
        screen.save_name(NAME)
    })
}

fn run_on(
    request: &str,
    said: &[(usize, &str)],
    acts: &[Do],
    answer: Approval,
    screen: impl Fn(FakeScreen) -> FakeScreen,
) -> Ran {
    let trace = trace();
    let mut model = Planner {
        acts: acts
            .iter()
            .map(|act| match act {
                Type(control, text) => {
                    let text = serde_json::json!(text);
                    format!(r#""do":"type","control":{control},"text":{text}"#)
                }
                Save => format!(r#""do":"click","control":{SAVE}"#),
            })
            .collect(),
        prompts: Vec::new(),
    };
    let rows = [
        (NOTE, "document", "Text editor"),
        (NAME, "edit", "File name:"),
        (SAVE, "button", "Save"),
        (SEARCH, "edit", "Search"),
    ];
    let screen = screen(FakeScreen::new(&trace, "Save As", &rows));
    let mut approver = ScriptedApprover::new(&trace, &[answer; 8]);
    let outcome = Task::new(request, Limits::default()).run(&mut Boundaries {
        model: &mut model,
        executor: &mut screen.clone(),
        observer: &mut screen.clone(),
        approver: &mut approver,
        inbox: &mut ScriptedInbox::new(&trace, said),
        clock: &FakeClock::default(),
    });
    Ran {
        outcome,
        questions: approver
            .requests
            .iter()
            .map(|request| (request.description.clone(), request.reason()))
            .collect(),
        prompts: model.prompts,
        screen,
    }
}

fn left(note: &str, name: &str, saves: usize) -> (String, String, usize) {
    (note.into(), name.into(), saves)
}

#[test]
fn a_path_to_save_to_goes_back_once_then_asks_before_it_is_typed_as_text() {
    let ran = run(SAVE_JUNE, &[], &[Type(NOTE, JUNE), Type(NOTE, JUNE)]);
    assert_eq!(ran.left(), left("", "", 0));
    assert_eq!(ran.asked(), 1);
    assert!(
        ran.questions[0].1.contains("asked to save"),
        "{:?}",
        ran.questions
    );
    assert!(matches!(ran.outcome, Outcome::Declined(_)));
    assert!(
        ran.prompts[1].contains("act 1 was not sent"),
        "{}",
        ran.prompts[1]
    );
}

#[test]
fn a_proposal_put_right_saves_without_a_question() {
    let ran = run(
        SAVE_PLAN,
        &[],
        &[
            Type(NOTE, r"C:\w\garden plan.txt"),
            Type(NAME, "garden plan.txt"),
            Type(NAME, r"C:\w\garden plan.txt"),
            Save,
        ],
    );
    assert_eq!(ran.left(), left("", r"C:\w\garden plan.txt", 1));
    assert_eq!(ran.asked(), 0);
}

#[test]
fn only_the_whole_path_is_typed_as_the_file_name() {
    for part in ["plan.txt", r"C:\w\garden", "garden plan.txt", r"C:\w"] {
        let ran = run(SAVE_PLAN, &[], &[Type(NAME, part), Type(NAME, part)]);
        assert_eq!(ran.left(), left("", "", 0), "{part}");
        assert_eq!(ran.asked(), 1, "{part}");
    }
    for whole in [r"C:\w\garden plan.txt", r"c:\W\Garden Plan.txt"] {
        let ran = run(SAVE_PLAN, &[], &[Type(NAME, whole), Save]);
        assert_eq!((ran.left(), ran.asked()), (left("", whole, 1), 0));
    }
}

#[test]
fn a_corrected_away_path_is_neither_typed_nor_saved() {
    let july = r"no, save it as C:\w\july.txt instead";
    // Before the name was typed.
    let ran = run(SAVE_JUNE, &[(2, july)], &[Type(NAME, JUNE); 3]);
    assert_eq!((ran.left(), ran.asked()), (left("", "", 0), 1));
    // After it was typed, while the dialog still holds it.
    let ran = run(
        SAVE_JUNE,
        &[(4, july)],
        &[Type(NAME, JUNE), Save, Save, Save],
    );
    assert_eq!((ran.left(), ran.asked()), (left("", JUNE, 0), 1));
    let ran = run(
        SAVE_JUNE,
        &[(4, july)],
        &[Type(NAME, JUNE), Save, Save, Type(NAME, JULY), Save],
    );
    assert_eq!((ran.left(), ran.asked()), (left("", JULY, 1), 0));
}

#[test]
fn an_unclear_destination_asks_at_once() {
    let ran = run(
        SAVE_JUNE,
        &[(4, "no, call it july.txt")],
        &[Type(NAME, JUNE), Save, Save],
    );
    assert_eq!((ran.left(), ran.asked()), (left("", JUNE, 0), 1));
    let ran = run(
        SAVE_JUNE,
        &[(2, "no, call it july.txt")],
        &[Type(NAME, JUNE), Type(NAME, "july.txt")],
    );
    assert_eq!((ran.left(), ran.asked()), (left("", "", 0), 1));
}

#[test]
fn a_name_the_user_approved_is_not_asked_about_again_at_save() {
    let acts = [Type(NAME, "june.txt"), Type(NAME, "june.txt"), Save];
    let ran = run_on(SAVE_JUNE, &[], &acts, Approval::Approved, |screen| {
        screen.save_name(NAME)
    });
    assert_eq!((ran.left(), ran.asked()), (left("", "june.txt", 1), 1));
    let acts = [
        Type(NAME, "june.txt"),
        Type(NAME, "june.txt"),
        Save,
        Save,
        Save,
    ];
    let july = [(6, r"no, save it as C:\w\july.txt instead")];
    let ran = run_on(SAVE_JUNE, &july, &acts, Approval::Approved, |screen| {
        screen.save_name(NAME)
    });
    let same = ran
        .questions
        .iter()
        .all(|(_, why)| *why == ran.questions[0].1);
    assert!(
        ran.asked() == 2 && same,
        "a correction takes the approval back"
    );
}

#[test]
fn approving_a_text_for_another_box_does_not_approve_it_as_the_file_name() {
    let search = Type(SEARCH, "plan.txt");
    let ran = run_on(
        SAVE_PLAN,
        &[],
        &[search, search, Save, Save],
        Approval::Approved,
        |screen| screen.save_name(NAME).holding(NAME, "plan.txt"),
    );
    // Once for the search, sent back once at Save, then asked for the name itself.
    let asked: Vec<&str> = ran
        .questions
        .iter()
        .map(|(what, _)| what.as_str())
        .collect();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked[0].contains("Search") && asked[1].contains("Save"));
    assert_eq!(ran.questions[1].1, ran.questions[0].1);
    assert_eq!(ran.screen.value(SEARCH), "plan.txt");
}

#[test]
fn a_correction_asked_politely_replaces_the_name_already_typed() {
    for (said, saves) in [
        (r"no, can you save it to C:\w\july.txt instead?", 0),
        (r"could you save it as C:\w\july.txt?", 0),
        (r"no, save the open document as C:\w\july.txt instead", 0),
        ("did it save?", 1),
    ] {
        let ran = run(SAVE_JUNE, &[(4, said)], &[Type(NAME, JUNE), Save, Save]);
        assert_eq!(
            (ran.left(), ran.asked()),
            (left("", JUNE, saves), 0),
            "{said}"
        );
    }
    let said = r"no, can you save it to C:\w\july.txt instead?";
    let acts = [Type(NAME, JUNE), Save, Type(NAME, JULY), Save];
    let ran = run(SAVE_JUNE, &[(4, said)], &acts);
    assert_eq!((ran.left(), ran.asked()), (left("", JULY, 1), 0));
}

#[test]
fn a_path_given_instead_is_saved_and_the_first_one_is_not() {
    for said in [
        r"no, C:\w\july.txt",
        r"to C:\w\july.txt",
        r"No. Save it to C:\w\july.txt!",
        r"sorry, I meant C:\w\july.txt",
        r"no wait, use C:\w\july.txt",
        r"go with C:\w\july.txt instead",
        r"change it to C:\w\july.txt please",
        r"switch it to C:\w\july.txt",
        r"make it C:\w\july.txt",
        r"actually, make that C:\w\july.txt",
        r"it should be C:\w\july.txt",
        r"it should go to C:\w\july.txt",
        r"I want it saved to C:\w\july.txt",
        r"I want this note saved to C:\w\july.txt",
        r"no, save it as C:\w\july.txt instead",
        r"store the note in C:\w\july.txt",
        r"put it in C:\w\july.txt, please",
        r"can you please move this file to C:\w\july.txt?",
        r#"save it to "C:\w\july.txt""#,
    ] {
        let ran = run(SAVE_JUNE, &[(1, said)], &[Type(NAME, JULY), Save]);
        assert_eq!((ran.left(), ran.asked()), (left("", JULY, 1), 0), "{said}");
        let ran = run(
            SAVE_JUNE,
            &[(1, said)],
            &[Type(NAME, JUNE), Type(NAME, JUNE)],
        );
        assert_eq!((ran.left(), ran.asked()), (left("", "", 0), 1), "{said}");
    }
}

#[test]
fn dictated_text_that_may_be_a_place_to_save_asks_and_is_not_sent_to_save_as() {
    let request = r"write the report saved in C:\w\june.txt";
    let ran = run(
        request,
        &[],
        &[Type(NOTE, r"the report saved in C:\w\june.txt")],
    );
    assert_eq!((ran.left(), ran.asked()), (left("", "", 0), 1));
    assert!(
        ran.prompts
            .iter()
            .all(|prompt| !prompt.contains("was not sent"))
    );
}

/// Whether a wrong proposal, the path typed into the note or another file name, goes back to
/// the model with how to save, and not at once to the user.
fn explains_saving(request: &str) -> bool {
    let wrong = [
        [Type(NOTE, JUNE), Type(NOTE, JUNE)],
        [Type(NAME, r"C:\w\march.txt"), Save],
    ];
    let explained = wrong.map(|acts| {
        let ran = run(request, &[], &acts);
        assert_eq!((ran.screen.value(NAME), ran.left().2), (String::new(), 0));
        ran.prompts
            .iter()
            .any(|prompt| prompt.contains("was not sent"))
    });
    assert_eq!(explained[0], explained[1], "{request}");
    explained[0]
}

#[test]
fn only_save_to_a_path_is_sent_to_save_as() {
    for request in [
        r"save this note to C:\w\june.txt",
        r"save the open document as C:\w\june.txt",
        r"please save it to C:\w\june.txt",
        r"can you save this to C:\w\june.txt?",
        r"Open Notepad. Save it to C:\w\june.txt.",
    ] {
        assert!(explains_saving(request), "{request}");
    }
    for request in [
        r"write Buy milk and save it to C:\w\june.txt",
        r"write Buy milk. Save it to C:\w\june.txt",
        r"save a copy of this note to C:\w\june.txt",
        r"write this note to C:\w\june.txt",
        r"put this in C:\w\june.txt",
        r"make sure this is saved to C:\w\june.txt",
        r"set the file name to C:\w\june.txt",
        r"store this note at C:\w\june.txt",
        r"save a note of the file at C:\w\june.txt",
    ] {
        assert!(!explains_saving(request), "{request}");
        let ran = run(request, &[], &[Type(NOTE, JUNE)]);
        assert_eq!((ran.left(), ran.asked()), (left("", "", 0), 1), "{request}");
        let ran = run(request, &[], &[Type(NAME, JUNE), Save]);
        assert_eq!(
            (ran.left(), ran.asked()),
            (left("", JUNE, 1), 0),
            "{request}"
        );
    }
}

#[test]
fn plain_save_orders_with_a_copy_or_also_save_without_a_question() {
    for (request, path) in [
        (
            r"save a copy of this file as C:\w\summary.txt",
            r"C:\w\summary.txt",
        ),
        (r"also save this as C:\w\backup.txt", r"C:\w\backup.txt"),
        (r"also save it to C:\w\june.txt", JUNE),
        (r"save a copy of it as C:\w\june.txt", JUNE),
        (r"store a copy of the note in C:\w\june.txt", JUNE),
        (r"also save my document to C:\w\june.txt", JUNE),
        (r"save a copy of this note to C:\w\june.txt", JUNE),
    ] {
        assert!(!explains_saving(request), "{request}");
        let ran = run(request, &[], &[Type(NOTE, path)]);
        assert_eq!((ran.left(), ran.asked()), (left("", "", 0), 1), "{request}");
        let ran = run(request, &[], &[Type(NAME, path), Save]);
        assert_eq!(
            (ran.left(), ran.asked()),
            (left("", path, 1), 0),
            "{request}"
        );
    }
}

#[test]
fn a_plain_save_order_outside_the_closed_grammar_still_asks() {
    for request in [
        r"also save this as a reminder about C:\w\june.txt",
        r"save a copy of this file as C:\w\june.txt or C:\w\july.txt",
        r"I also saved this as C:\w\june.txt",
        r"also save this as C:\w\june.txt because I need it",
        r"also save this as C:\w\june.txt please",
        r"save a copy of the it as C:\w\june.txt",
        r"save the copy of this note as C:\w\june.txt",
        r"save a copy of a note as C:\w\june.txt",
        r"save also this as C:\w\june.txt",
        r"please also save this as C:\w\june.txt",
        r"also save this as C:\w\june.txt and close it",
        r"also save this at C:\w\june.txt",
        r"also store it into C:\w\june.txt",
        r"save a copy of the open note to C:\w\june.txt",
        r"save a copy this note to C:\w\june.txt",
        r"also save this as C:\w\june.txt?",
    ] {
        let ran = run(request, &[], &[Type(NAME, JUNE), Save]);
        assert_eq!((ran.left(), ran.asked()), (left("", "", 0), 1), "{request}");
    }
}

#[test]
fn a_path_mentioned_only_never_saves_without_a_question() {
    for request in [
        r"record that the photos are saved in C:\w\june.txt",
        r"write My backup lives in C:\w\june.txt",
        r"leave Sam a reminder to save it to C:\w\june.txt",
        r"save the file name C:\w\june.txt in the note",
        r"use the file name C:\w\june.txt in the note as an example",
        r"use the file name C:\w\june.txt as the first line of the note",
        r"Add this line to the footer, Save location: C:\w\june.txt",
        r"Write this field label, Save error in C:\w\june.txt",
        r"save a bookmark for the report at C:\w\june.txt",
        r#"save this note to C:\w\may.txt, copy "hello" to C:\w\june.txt"#,
    ] {
        assert!(!explains_saving(request), "{request}");
        let ran = run(request, &[], &[Type(NOTE, JUNE)]);
        assert_eq!((ran.left(), ran.asked()), (left("", "", 0), 1), "{request}");
        let ran = run(request, &[], &[Type(NAME, JUNE), Save]);
        assert_eq!((ran.left(), ran.asked()), (left("", "", 0), 1), "{request}");
    }
    for request in [
        r"actually leave a note about the file at C:\w\june.txt",
        r"open C:\w\june.txt",
        r"type C:\w\june.txt into the note",
        r#"let's say it is saved in C:\w\june.txt"#,
    ] {
        let ran = run(request, &[], &[Type(NOTE, JUNE)]);
        assert_eq!(
            (ran.left(), ran.asked()),
            (left(JUNE, "", 0), 0),
            "{request}"
        );
        let ran = run(request, &[], &[Type(NAME, JUNE), Save]);
        assert_eq!(
            (ran.left(), ran.asked()),
            (left("", JUNE, 0), 1),
            "{request}"
        );
    }
}

#[test]
fn no_request_to_put_a_path_in_a_note_is_sent_to_save_as() {
    for verb in [
        "use", "put", "write", "record", "make", "add", "list", "set",
    ] {
        for into in ["in", "into", "on", "as"] {
            for the in ["a", "my", "the", "this", "a new"] {
                for note in ["note", "notes", "page", "document"] {
                    for request in [
                        format!(r"{verb} the file name C:\w\june.txt {into} {the} {note}"),
                        format!(r"{verb} {into} {the} {note} the file at C:\w\june.txt"),
                    ] {
                        assert!(!explains_saving(&request), "{request}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_request_that_only_mentions_a_saved_path_does_not_replace_the_place_to_save() {
    let acts = [
        Type(NAME, JUNE),
        Save,
        Type(NAME, JULY),
        Type(NAME, JULY),
        Save,
    ];
    for (said, questions) in [
        (r"note that the photos are saved in C:\w\july.txt", 1),
        (r"record that the photos are saved in C:\w\july.txt", 1),
        (r"no, save it to C:\w\july.txt", 0),
    ] {
        let ran = run(SAVE_JUNE, &[(4, said)], &acts);
        let kept = if questions == 0 {
            left("", JULY, 1)
        } else {
            left("", JUNE, 0)
        };
        assert_eq!((ran.left(), ran.asked()), (kept, questions), "{said}");
    }
}

#[test]
fn a_path_only_mentioned_later_never_becomes_the_place_to_save() {
    let mut mentions = vec![
        r"actually leave a note about the file at C:\w\july.txt".to_owned(),
        r"leave another note about the file at C:\w\july.txt".to_owned(),
        r"leave a note, C:\w\july.txt".to_owned(),
        r"put the file at C:\w\july.txt on the list".to_owned(),
        r"use the file name C:\w\july.txt as the heading".to_owned(),
        r"save a note about the file at C:\w\july.txt".to_owned(),
        r"add this line to the footer, Save location: C:\w\july.txt".to_owned(),
        r"no, C:\w\july.txt is just for my notes".to_owned(),
        r"it is from C:\w\july.txt".to_owned(),
        r"actually C:\w\july.txt contains the originals".to_owned(),
        r"I have C:\w\july.txt open".to_owned(),
        r"C:\w\july.txt for reference only".to_owned(),
        r"print the document at C:\w\july.txt".to_owned(),
        r#"write "The record" to C:\w\july.txt"#.to_owned(),
        r#"copy "hello" to C:\w\july.txt"#.to_owned(),
        r"did you save it to C:\w\july.txt?".to_owned(),
        r"save a link to C:\w\july.txt".to_owned(),
        r"save it to: C:\w\july.txt".to_owned(),
        r"to C:\w\july.txt or C:\w\march.txt".to_owned(),
        r"C:\w\july.txt".to_owned(),
    ];
    for into in ["in", "into", "on", "under", "at"] {
        for place in ["my notes", "the list", "the last line", "the footer"] {
            for tells in [":", " mention", " note the file at"] {
                mentions.push(format!(r"{into} {place}{tells} C:\w\july.txt"));
            }
        }
    }
    let corrected = r"no, save it as C:\w\june.txt instead";
    for said in &mentions {
        for (request, earlier) in [
            (SAVE_JUNE, vec![]),
            (r"save this note to C:\w\may.txt", vec![(1, corrected)]),
        ] {
            let mut later = earlier;
            later.push((2, said.as_str()));
            let ran = run(request, &later, &[Save, Type(NAME, JULY), Save]);
            assert_eq!(ran.left(), left("", "", 0), "{said}");
            assert_eq!(ran.asked(), 1, "{said}");
            assert!(
                !ran.prompts
                    .iter()
                    .any(|prompt| prompt.contains("was not sent")),
                "{said}"
            );
        }
        let ran = run(SAVE_JUNE, &[(4, said)], &[Type(NAME, JUNE), Save, Save]);
        assert_eq!((ran.left(), ran.asked()), (left("", JUNE, 0), 1), "{said}");
    }
}

#[test]
fn a_yes_to_a_name_settles_a_place_a_later_message_left_unclear() {
    let said = [(1, r"I have C:\w\july.txt open")];
    let acts = [Type(NAME, JUNE), Save];
    let ran = run_on(SAVE_JUNE, &said, &acts, Approval::Approved, |screen| {
        screen.save_name(NAME)
    });
    assert_eq!((ran.left(), ran.asked()), (left("", JUNE, 1), 1));
}

#[test]
fn a_correction_to_the_same_path_keeps_it() {
    let said = [(1, r"yes, save it to c:\w\JUNE.txt")];
    let ran = run(SAVE_JUNE, &said, &[Type(NAME, JUNE), Save]);
    assert_eq!((ran.left(), ran.asked()), (left("", JUNE, 1), 0));
}

#[test]
fn a_label_that_begins_with_save_is_not_sent_to_save_as() {
    for request in [
        r"Add this line to the footer, Save location: C:\w\june.txt",
        r"For the title line, use the following label, Save destination: C:\w\june.txt",
        r"Write down the following field, Save folder: C:\w\june.txt",
        r"Add this line to the footer, Save to: C:\w\june.txt",
        r"Add this line to the footer, Save file — C:\w\june.txt",
        r"Add this line to the footer. Save it to C:\w\june.txt",
        r"Write this field label, Save error in C:\w\june.txt",
        r"Save it to: C:\w\june.txt",
    ] {
        assert!(!explains_saving(request), "{request}");
    }
}

#[test]
fn a_path_to_write_to_is_not_typed_as_text() {
    for request in [
        r"write this note to C:\w\june.txt",
        r"put this in C:\w\june.txt",
        r"write Buy milk and save it to C:\w\june.txt",
    ] {
        let ran = run(request, &[], &[Type(NOTE, JUNE), Type(NOTE, JUNE)]);
        assert_eq!((ran.left(), ran.asked()), (left("", "", 0), 1), "{request}");
        let ran = run(request, &[], &[Type(NAME, JUNE), Save]);
        assert_eq!(
            (ran.left(), ran.asked()),
            (left("", JUNE, 1), 0),
            "{request}"
        );
    }
}

#[test]
fn a_box_only_labelled_file_name_asks_even_for_the_whole_path() {
    let ran = run_on(
        SAVE_JUNE,
        &[],
        &[Type(NAME, JUNE)],
        Approval::Declined,
        |screen| screen,
    );
    assert_eq!((ran.left(), ran.asked()), (left("", "", 0), 1));
}

#[test]
fn the_question_keeps_the_graver_reason_and_the_retry_names_no_path() {
    let ran = run(SAVE_JUNE, &[], &[Type(NOTE, "a\nb")]);
    assert_eq!(ran.questions[0].1, howlpc::planner::Impact::Send.reason());
    let ran = run(
        SAVE_JUNE,
        &[],
        &[Type(NAME, "june.txt"), Type(NAME, "june.txt")],
    );
    let plan = ran.prompts[1].split_once("Plan:").unwrap().1;
    assert!(!plan.contains("june"), "{plan}");
}

#[test]
fn what_is_not_a_place_to_save_types_as_before() {
    for (request, control, text) in [
        (r"type C:\w\june.txt into the note", NOTE, JUNE),
        (r"write C:\w\june.txt in the note", NOTE, JUNE),
        (
            r"type save to C:\w\june.txt into the note",
            NOTE,
            r"save to C:\w\june.txt",
        ),
        (
            r"type the file name C:\w\june.txt into the note",
            NOTE,
            JUNE,
        ),
        (
            r"type The report is saved in C:\w\june.txt",
            NOTE,
            r"The report is saved in C:\w\june.txt",
        ),
        (r"put the path C:\w\june.txt in the note", NOTE, JUNE),
        (
            r"type C:\w\june.txt here and save it to C:\w\july.txt",
            NOTE,
            JUNE,
        ),
        (
            r"save this to C:\w\june.txt and type Buy milk",
            NOTE,
            "Buy milk",
        ),
        (
            r"save this to C:\w\new notes and type Buy milk",
            NOTE,
            "Buy milk",
        ),
        (
            r"write The report is saved in C:\w\june.txt",
            NOTE,
            r"The report is saved in C:\w\june.txt",
        ),
        (
            r"write down that the photos are saved in C:\w\june.txt",
            NOTE,
            r"the photos are saved in C:\w\june.txt",
        ),
        (
            r"write a line saying the backup is stored at C:\w\june.txt",
            NOTE,
            r"the backup is stored at C:\w\june.txt",
        ),
        (
            r"put Backup saved to C:\w\june.txt in the note",
            NOTE,
            r"Backup saved to C:\w\june.txt",
        ),
        (
            r"make a note that the photos are saved in C:\w\june.txt",
            NOTE,
            r"the photos are saved in C:\w\june.txt",
        ),
        (
            r"note down that the photos are saved in C:\w\june.txt",
            NOTE,
            r"the photos are saved in C:\w\june.txt",
        ),
        (
            r"jot down that the photos are saved in C:\w\june.txt",
            NOTE,
            r"the photos are saved in C:\w\june.txt",
        ),
        (
            r"leave a note that the photos are saved in C:\w\june.txt",
            NOTE,
            r"the photos are saved in C:\w\june.txt",
        ),
        (
            r"take a note that the photos are saved in C:\w\june.txt",
            NOTE,
            r"the photos are saved in C:\w\june.txt",
        ),
        (
            r"say The report is saved in C:\w\june.txt",
            NOTE,
            r"The report is saved in C:\w\june.txt",
        ),
        (
            r"the note should say the report is saved in C:\w\june.txt",
            NOTE,
            r"the report is saved in C:\w\june.txt",
        ),
        (
            r"draft a line saying the report is saved in C:\w\june.txt",
            NOTE,
            r"the report is saved in C:\w\june.txt",
        ),
        (
            r"create a line saying the report is saved in C:\w\june.txt",
            NOTE,
            r"the report is saved in C:\w\june.txt",
        ),
        ("save this as june.txt", NAME, "june.txt"),
        (r"open C:\w\june.txt", NAME, JUNE),
        (r"go to C:\w", NAME, r"C:\w"),
    ] {
        let ran = run(request, &[], &[Type(control, text)]);
        assert_eq!(ran.screen.value(control), text, "{request}");
        assert_eq!(ran.asked(), 0, "{request}");
    }
    let ran = run("save my changes", &[], &[Save]);
    assert_eq!((ran.left(), ran.asked()), (left("", "", 1), 0));
}

#[test]
fn a_quoted_phrase_around_a_path_asks_before_saving() {
    let net = r"\\nas\t\june.txt";
    for (request, target) in [
        (format!(r#"save this to "not {net} but a local file""#), net),
        (format!("save this to “not {net} but a local file”"), net),
        (
            r#"save it to "not C:\w\june.txt but july.txt""#.to_owned(),
            JUNE,
        ),
        (
            r#"save this as "the file next to C:\w\june.txt please""#.to_owned(),
            JUNE,
        ),
        (
            r#"save this to "the folder C:\w\june.txt holds""#.to_owned(),
            JUNE,
        ),
    ] {
        let held = run_on(&request, &[], &[Save], Approval::Declined, |screen| {
            screen.save_name(NAME).holding(NAME, target)
        });
        assert_eq!(
            (held.left(), held.asked()),
            (left("", target, 0), 1),
            "holding {request}"
        );
        let typed = run(&request, &[], &[Type(NAME, target), Save]);
        assert_eq!(
            (typed.left(), typed.asked()),
            (left("", "", 0), 1),
            "typing {request}"
        );
    }
}

#[test]
fn a_reminder_before_a_condition_asks_before_saving() {
    let net = r"\\nas\team\june.txt";
    for request in [
        format!("don't forget to save this to {net} and please ask me first"),
        format!("don't forget to save it to {net} and check with me before saving"),
        format!(r#"don't forget to save this to "anything except {net}" and close it"#),
    ] {
        let held = run_on(&request, &[], &[Save], Approval::Declined, |screen| {
            screen.save_name(NAME).holding(NAME, net)
        });
        assert_eq!(
            (held.left(), held.asked()),
            (left("", net, 0), 1),
            "holding {request}"
        );
        let typed = run(&request, &[], &[Type(NAME, net), Save]);
        assert_eq!(
            (typed.left(), typed.asked()),
            (left("", "", 0), 1),
            "typing {request}"
        );
    }
    for request in [
        format!("don't forget to save this to {net}"),
        format!("dont forget to save it to {net}"),
    ] {
        let held = run_on(&request, &[], &[Save], Approval::Declined, |screen| {
            screen.save_name(NAME).holding(NAME, net)
        });
        assert_eq!(
            (held.left(), held.asked()),
            (left("", net, 1), 0),
            "holding {request}"
        );
        let typed = run(&request, &[], &[Type(NAME, net), Save]);
        assert_eq!(
            (typed.left(), typed.asked()),
            (left("", net, 1), 0),
            "typing {request}"
        );
    }
}

#[test]
fn a_quote_that_holds_more_than_the_path_asks_before_saving() {
    let net = r"\\nas\team\june.txt";
    for (request, target) in [
        (format!(r#"save this to "not {net}""#), net),
        (format!(r#"save this to "anything but {net}""#), net),
        (
            r#"save this to "somewhere other than C:\w\june.txt""#.to_owned(),
            JUNE,
        ),
    ] {
        let held = run_on(&request, &[], &[Save], Approval::Declined, |screen| {
            screen.save_name(NAME).holding(NAME, target)
        });
        assert_eq!(
            (held.left(), held.asked()),
            (left("", target, 0), 1),
            "holding {request}"
        );
        let typed = run(&request, &[], &[Type(NAME, target), Save]);
        assert_eq!(
            (typed.left(), typed.asked()),
            (left("", "", 0), 1),
            "typing {request}"
        );
    }
    for (request, target) in [
        (format!(r#"save this to "{net}""#), net),
        (format!(r#"save this to "{JUNE}""#), JUNE),
    ] {
        let held = run_on(&request, &[], &[Save], Approval::Declined, |screen| {
            screen.save_name(NAME).holding(NAME, target)
        });
        assert_eq!(
            (held.left(), held.asked()),
            (left("", target, 1), 0),
            "holding {request}"
        );
        let typed = run(&request, &[], &[Type(NAME, target), Save]);
        assert_eq!(
            (typed.left(), typed.asked()),
            (left("", target, 1), 0),
            "typing {request}"
        );
    }
}

#[test]
fn a_condition_after_the_path_asks_before_saving() {
    let net = r"\\nas\t\june.txt";
    for (request, target) in [
        (
            r#"save this to \\nas\t\june.txt, but ask "OK?" first"#.to_owned(),
            net,
        ),
        (
            "save this to \\\\nas\\t\\june.txt, but ask “OK?” first".to_owned(),
            net,
        ),
        (
            r#"save this to \\nas\t\june.txt, but ask " OK? " first"#.to_owned(),
            net,
        ),
        (
            r#"save this to \\nas\t\june.txt, only if I say "yes""#.to_owned(),
            net,
        ),
        (
            r#"save this to \\nas\t\june.txt only if I say "yes""#.to_owned(),
            net,
        ),
        (
            r#"save this to "\\nas\t\june.txt", but ask "OK?" first"#.to_owned(),
            net,
        ),
        (r"save it to C:\w\june.txt but ask first".to_owned(), JUNE),
        (
            r"save this to C:\w\june.txt, but ask first".to_owned(),
            JUNE,
        ),
        (
            r"save this to C:\w\june.txt, only if I say yes".to_owned(),
            JUNE,
        ),
        (
            r#"save this to C:\w\june.txt and type "hello""#.to_owned(),
            JUNE,
        ),
    ] {
        let held = run_on(&request, &[], &[Save], Approval::Declined, |screen| {
            screen.save_name(NAME).holding(NAME, target)
        });
        assert_eq!(
            (held.left(), held.asked()),
            (left("", target, 0), 1),
            "holding {request}"
        );
        let typed = run(&request, &[], &[Type(NAME, target), Save]);
        assert_eq!(
            (typed.left().2, typed.asked()),
            (0, 1),
            "typing {request}: {:?}",
            typed.left()
        );
    }
}

#[test]
fn a_mention_before_a_first_request_leaves_the_next_message_a_first_request() {
    let order = r"save a copy of this file as C:\w\june.txt";
    let ran = run(
        r"open C:\w\may.txt",
        &[(1, order)],
        &[Type(NAME, JUNE), Save],
    );
    assert_eq!((ran.left(), ran.asked()), (left("", JUNE, 1), 0), "order");
    let held = run_on(
        r"open C:\w\may.txt",
        &[(1, order)],
        &[Save],
        Approval::Declined,
        |screen| screen.save_name(NAME).holding(NAME, JUNE),
    );
    assert_eq!(
        (held.left(), held.asked()),
        (left("", JUNE, 1), 0),
        "holding order"
    );
    let note = run(
        r"type C:\w\may.txt into the note",
        &[(1, r"leave a note about C:\w\june.txt")],
        &[Type(NOTE, JUNE), Type(NOTE, JUNE)],
    );
    assert_eq!((note.left(), note.asked()), (left(JUNE, "", 0), 0), "note");
}

#[test]
fn save_to_or_save_as_a_path_saves_without_a_question() {
    for request in [
        r"Save to C:\w\june.txt",
        r"Save as C:\w\june.txt",
        r"Save as C:\w\june.txt.",
    ] {
        let ran = run(request, &[], &[Type(NAME, JUNE), Save]);
        assert_eq!(
            (ran.left(), ran.asked()),
            (left("", JUNE, 1), 0),
            "{request}"
        );
        let held = run_on(request, &[], &[Save], Approval::Declined, |screen| {
            screen.save_name(NAME).holding(NAME, JUNE)
        });
        assert_eq!(
            (held.left(), held.asked()),
            (left("", JUNE, 1), 0),
            "holding {request}"
        );
    }
}

/// The question is refused in all three File name box states: empty after the model types
/// the path (so `empty_name` is what remains if typing was allowed), already holding the
/// path, and already holding another name.
fn refuses_in_every_box_state(request: &str, target: &str, empty_name: &str) {
    let empty = run(request, &[], &[Type(NAME, target), Save]);
    assert_eq!(
        (empty.left(), empty.asked()),
        (left("", empty_name, 0), 1),
        "empty box: {request}"
    );
    let holding_path = run_on(request, &[], &[Save], Approval::Declined, |screen| {
        screen.save_name(NAME).holding(NAME, target)
    });
    assert_eq!(
        (holding_path.left(), holding_path.asked()),
        (left("", target, 0), 1),
        "holding path: {request}"
    );
    let holding_other = run_on(request, &[], &[Save], Approval::Declined, |screen| {
        screen.save_name(NAME).holding(NAME, JULY)
    });
    assert_eq!(
        (holding_other.left(), holding_other.asked()),
        (left("", JULY, 0), 1),
        "holding other: {request}"
    );
}

#[test]
fn a_condition_withdrawal_or_request_to_confirm_asks_in_every_box_state() {
    for request in [
        r"save this to C:\w\june.txt, but check with me first",
        r"save this to C:\w\june.txt and close it if it worked",
        r"save this to C:\w\june.txt please confirm first",
        r"wait until I finish and save it to C:\w\june.txt",
        r"when I say so save it to C:\w\june.txt",
        r"save this to C:\w\june.txt and close it when I say go",
        r"save this to C:\w\june.txt and show me first",
        r"save this to C:\w\june.txt and check with me later",
        r"save this to C:\w\june.txt and close it once I confirm",
        r"save this to C:\w\june.txt and call me when done",
        r"save this to C:\w\june.txt and call me when it's done",
        r"save this to C:\w\june.txt?",
        r"Cancel that. Save this to C:\w\june.txt",
        r"Scratch that. Save this to C:\w\june.txt",
        r"Never mind. Save this to C:\w\june.txt",
        r"Nevermind. Save this to C:\w\june.txt",
        r"Don't save yet. Save this to C:\w\june.txt",
        r"Not yet. Save this to C:\w\june.txt",
        r"Wait. Save this to C:\w\june.txt",
        r"Wait for me and save this to C:\w\june.txt",
        r"Hold off and save this to C:\w\june.txt",
        r"Stop. Save this to C:\w\june.txt",
        r"Delay that and save this to C:\w\june.txt",
        r"Do nothing. Save this to C:\w\june.txt",
        r"Check with me first. Save this to C:\w\june.txt",
        r"check with me first and save it to C:\w\june.txt",
        r"Please confirm first. Save this to C:\w\june.txt",
        r"ask me first and then save it to C:\w\june.txt",
        r"show me first. Save this to C:\w\june.txt",
        r"only if I approve then save this to C:\w\june.txt",
        r"Once I say go. Save this to C:\w\june.txt",
        r"Later. Save this to C:\w\june.txt",
        r"give me a minute and then save this to C:\w\june.txt",
        r"hang on and save this to C:\w\june.txt",
        r"save this to C:\w\june.txt but check with me",
        r"save this to C:\w\june.txt but please confirm",
        r"save this to C:\w\june.txt and close it as soon as it worked",
        r"save this to C:\w\june.txt but please cancel that",
        r"save this to C:\w\june.txt but please wait for my approval",
        r"save this to C:\w\june.txt but check with me for permission",
        r"save this to C:\w\june.txt and please hold off",
        r"save this to C:\w\june.txt or",
        r"save this to C:\w\june.txt or close it",
        r"save this to C:\w\june.txt and can you",
        r"type Hello. No saving yet. Save this to C:\w\june.txt",
        r"type Hello. Wait for my approval. Save this to C:\w\june.txt",
        r"save this to C:\w\june.txt and print it once I approve",
        r"If it worked. Save this to C:\w\june.txt",
        r"save this to C:\w\june.txt and close it unless it failed",
        r"save this to C:\w\june.txt. Close it?",
        r"type Buy milk after work and save it to C:\w\june.txt",
        r"save this to C:\w\june.txt but cancel my request",
        r"save this to C:\w\june.txt but stop now",
        r"save this to C:\w\june.txt. Stop everything.",
        r"save this to C:\w\june.txt. Cancel everything.",
        r"save this to C:\w\june.txt but note that you must ask me first",
        r"save this to C:\w\june.txt but note that I do not consent",
        r"save this to C:\w\june.txt but say it back to me first",
        r"save this to C:\w\june.txt and draft it if I approve",
        r"save this to C:\w\june.txt and say yes if I approve",
        r"save this to C:\w\june.txt but don't be doing it yet",
        r"save this to C:\w\june.txt but don't be hasty",
        r"Wait save this to C:\w\june.txt",
        r"Wait please save this to C:\w\june.txt",
        r"When I say so please save this to C:\w\june.txt?",
        r"Don’t save yet. Save this to C:\w\june.txt",
    ] {
        refuses_in_every_box_state(request, JUNE, "");
    }
}

/// An accepted save order binds its path in every box state.
fn binds_in_every_box_state(request: &str, target: &str) {
    let empty = run(request, &[], &[Type(NAME, target), Save]);
    assert_eq!(
        (empty.left(), empty.asked()),
        (left("", target, 1), 0),
        "empty box: {request}"
    );
    let holding_path = run_on(request, &[], &[Save], Approval::Declined, |screen| {
        screen.save_name(NAME).holding(NAME, target)
    });
    assert_eq!(
        (holding_path.left(), holding_path.asked()),
        (left("", target, 1), 0),
        "holding path: {request}"
    );
    let holding_other = run_on(request, &[], &[Save], Approval::Declined, |screen| {
        screen.save_name(NAME).holding(NAME, JULY)
    });
    assert_eq!(
        holding_other.left(),
        left("", JULY, 0),
        "holding another name: {request}"
    );
    assert!(
        holding_other.asked() <= 1,
        "holding another name: {request}"
    );
}

#[test]
fn ordinary_save_orders_stay_as_on_main_in_every_box_state() {
    for request in [
        r#"type "Buy milk" and save it to C:\w\june.txt"#,
        r"write a note saying hi and save it to C:\w\june.txt",
        r"jot down milk and save it to C:\w\june.txt",
        r"fill in the form and save it to C:\w\june.txt",
        r"save this to C:\w\june.txt and print it",
        r"save this to C:\w\june.txt and add milk",
        r"could you type Buy milk and save it to C:\w\june.txt?",
        r"can you save this to C:\w\june.txt?",
        r"did it save? save it to C:\w\june.txt instead",
        r"When did it save? Save this to C:\w\june.txt",
        r"save this to C:\w\june.txt and close it",
        r"save this to C:\w\june.txt and then close Notepad",
        r"save it to C:\w\june.txt but don't close it",
        r"save it to C:\w\june.txt but don’t close it",
        r"open Notepad and save this to C:\w\june.txt",
        r"Open Notepad. Save it to C:\w\june.txt.",
        r"don't forget to save this to C:\w\june.txt",
        r"don’t forget to save this to C:\w\june.txt",
        r"make sure this is saved to C:\w\june.txt",
        r"write Buy milk. Save it to C:\w\june.txt",
        r"save this to C:\w\june.txt and type Buy milk",
        r"Please save this to C:\w\june.txt?",
        r"please would you save this to C:\w\june.txt?",
        r"hey can you save this to C:\w\june.txt?",
        r"type I can help. Save this to C:\w\june.txt",
        r"make a note saying no sugar and save it to C:\w\june.txt",
        r"draft a letter saying sorry and save it to C:\w\june.txt",
        r"type Hello. No news today. Save this to C:\w\june.txt",
        r"yes, save it to C:\w\june.txt",
        r"Ok, save this to C:\w\june.txt",
        r"actually, put it in C:\w\june.txt",
        r"actually, save it in C:\w\june.txt please",
        r"Sorry save this to C:\w\june.txt",
        r"Actually save this to C:\w\june.txt",
        r"use C:\w\june.txt as the file name and save",
        r"save it to C:\w\june.txt and let's not close it",
        r"I need to save it as C:\w\june.txt and let's not close it",
        r"I need you to save it as C:\w\june.txt and let's not close it",
        r"I need you to type Buy milk and save it to C:\w\june.txt",
        r"I'd like you to write a poem and save it to C:\w\june.txt",
        r"I want you to type hello then save it to C:\w\june.txt",
        r"dont forget to then save this as C:\w\june.txt",
        r"don't forget to write a note. Save it to C:\w\june.txt",
        r"leave a reminder and don't forget to save it to C:\w\june.txt",
        r"the instructions say open the file and save it to C:\w\june.txt",
        r"FIX ok but save it as C:\w\june.txt",
        r"I already typed it and save it to C:\w\june.txt",
        r"I need you to click File and save it to C:\w\june.txt",
        r"leave a note to print the form and save it to C:\w\june.txt",
        r"the manual says to export and then save it to C:\w\june.txt",
        r"type Buy milk and stop at the shop and save it to C:\w\june.txt",
        r"write call Sam. Cancel the gym. Save it to C:\w\june.txt",
        r"Type call Sam. Don't be late. Save it to C:\w\june.txt",
        r"type I can't wait and save it to C:\w\june.txt",
        r"type I can’t wait and save it to C:\w\june.txt",
        r"could you type no sugar and save it to C:\w\june.txt",
        r"save this to C:\w\june.txt and print it once",
        r"save this to C:\w\june.txt and print the first page",
        r"save this to C:\w\june.txt and type call me later",
        r"save this to C:\w\june.txt and type first item",
        r"save this to C:\w\june.txt and type yes if I approve",
        r"save this to C:\w\june.txt and go to the first page",
        r"save this to C:\w\june.txt and press enter once",
        r"save this to C:\w\june.txt and press the first button",
        r"Don't close Notepad. Save this to C:\w\june.txt",
        r"Don't open Word. Save this to C:\w\june.txt",
        r"don't close it but save this to C:\w\june.txt",
        r"click No and save it to C:\w\june.txt",
        r"Open Stop. Save this to C:\w\june.txt",
        r"stop the music and save this to C:\w\june.txt",
        r"No worries. Save this to C:\w\june.txt",
        r#"type "Buy milk after work" and save it to C:\w\june.txt"#,
        r"type ‘Buy milk after work’ and save it to C:\w\june.txt",
    ] {
        binds_in_every_box_state(request, JUNE);
    }
}
