use howlpc::{
    actions::{
        contract::{Action, Operation},
        gesture::{Click, Gesture, MenuSource},
    },
    commands::{
        Grammar, ambiguous_targets, clarifying_question,
        contract::{CommandResolver, Resolution},
        gestures::{GestureProposal, GestureResolution, resolve_gesture},
        impact_for, normalize_name, resolve_clarification,
        speech::{LocalSpeechFallback, SpeechResolver, next_clause},
        vocabulary,
    },
    safety::contract::{Impact, Proposal},
    uia::contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
};
use std::cell::Cell;

fn element(id: u64, role: Role, name: &str) -> Element {
    Element {
        reference: ElementRef { snapshot: 7, id },
        role,
        name: name.into(),
    }
}

fn dialog() -> Snapshot {
    Snapshot {
        version: 7,
        quality: TreeQuality::Usable,
        elements: vec![
            element(1, Role::Button, "&Save"),
            element(2, Role::Button, "Save As..."),
            element(3, Role::Edit, "File name:"),
            element(4, Role::Edit, "Search"),
            element(5, Role::Checkbox, "Hide extensions"),
            element(6, Role::Other, "Documents"),
            element(7, Role::Button, "Delete"),
            element(8, Role::Button, "Send"),
            element(9, Role::Other, "Folder list"),
            element(10, Role::Button, "Cancel"),
        ],
    }
}

fn action(command: &str, snapshot: &Snapshot) -> (u64, Operation, Impact) {
    match Grammar.resolve(command, snapshot) {
        Resolution::Action(Proposal {
            action: Action { target, operation },
            impact,
        }) => (target.id, operation, impact),
        other => panic!("{command:?} resolved to {other:?}"),
    }
}

fn spoken_action(clause: &str, snapshot: &Snapshot) -> (u64, Operation, Impact) {
    match SpeechResolver::default().resolve(clause, snapshot) {
        Resolution::Action(Proposal { action, impact }) => {
            (action.target.id, action.operation, impact)
        }
        other => panic!("{clause:?} resolved to {other:?}"),
    }
}

fn clauses<'a>(transcript: &'a str, snapshot: &'a Snapshot) -> impl Iterator<Item = &'a str> {
    let mut remaining = transcript.trim();
    std::iter::from_fn(move || {
        if remaining.is_empty() {
            return None;
        }
        let (clause, tail) = next_clause(remaining, snapshot);
        remaining = tail;
        Some(clause)
    })
}

#[test]
fn spoken_bare_buttons_accept_trailing_politeness() {
    let snapshot = dialog();
    for clause in [
        "save please",
        "Save thanks!",
        "save for me",
        "Save thank you",
    ] {
        assert_eq!(
            spoken_action(clause, &snapshot),
            (1, Operation::Invoke, Impact::Routine)
        );
    }
}

#[test]
fn spoken_polite_search_invokes_the_button_without_dictating_politeness() {
    let mut snapshot = dialog();
    snapshot.elements.push(element(11, Role::Button, "Search"));
    assert_eq!(
        spoken_action("Search please", &snapshot),
        (11, Operation::Invoke, Impact::Routine)
    );
    assert_eq!(
        spoken_action("look up please", &snapshot).1,
        Operation::SetValue("please".into())
    );
    snapshot
        .elements
        .retain(|element| element.role != Role::Edit);
    assert_eq!(spoken_action("Search please", &snapshot).0, 11);
}

#[test]
fn spoken_dictation_trims_politeness_from_the_explicit_destination_only() {
    let mut snapshot = dialog();
    assert_eq!(
        spoken_action("type hello into Search please", &snapshot),
        (4, Operation::SetValue("hello".into()), Impact::Routine)
    );
    assert_eq!(
        spoken_action(r#"type "Hello please" into Serach please"#, &snapshot).1,
        Operation::SetValue("Hello please".into())
    );
    assert_eq!(
        Grammar.resolve("type hello into Search please", &snapshot),
        Resolution::Unmatched
    );
    snapshot
        .elements
        .push(element(11, Role::Edit, "Search please"));
    assert_eq!(
        spoken_action("type hello into Search please", &snapshot).0,
        11
    );
    snapshot
        .elements
        .retain(|element| element.reference.id == 4);
    assert_eq!(
        spoken_action("type hello please", &snapshot).1,
        Operation::SetValue("hello please".into())
    );
}

#[test]
fn spoken_append_prefers_the_full_target_before_stripping_politeness() {
    let mut snapshot = dialog();
    snapshot.elements.extend([
        element(11, Role::Edit, "Notes"),
        element(12, Role::Edit, "Notes for Me"),
    ]);
    let command = "append follow-up into Notes for Me";
    assert_eq!(
        spoken_action(command, &snapshot),
        (
            12,
            Operation::AppendSpoken("follow-up".into()),
            Impact::Routine
        )
    );
    snapshot
        .elements
        .retain(|element| element.reference.id != 12);
    assert_eq!(
        spoken_action(command, &snapshot),
        (
            11,
            Operation::AppendSpoken("follow-up".into()),
            Impact::Routine
        )
    );
}

#[test]
fn spoken_append_resolves_literal_destinations_before_suffix_aliases() {
    let mut snapshot = dialog();
    snapshot.elements.extend([
        element(11, Role::Edit, "Self"),
        element(12, Role::Edit, "Notes"),
        element(13, Role::Edit, "Notes to Self field"),
    ]);
    assert_eq!(
        spoken_action("append follow-up to Notes to Self field", &snapshot),
        (
            13,
            Operation::AppendSpoken("follow-up".into()),
            Impact::Routine
        )
    );
    assert_eq!(
        spoken_action("append follow-up to Notes to Self field please", &snapshot),
        (
            13,
            Operation::AppendSpoken("follow-up".into()),
            Impact::Routine
        )
    );
}

#[test]
fn spoken_append_does_not_guess_between_exact_separator_splits() {
    let mut snapshot = dialog();
    snapshot.elements.extend([
        element(11, Role::Edit, "Self"),
        element(12, Role::Edit, "Notes"),
        element(13, Role::Edit, "Notes to Self"),
    ]);
    for command in [
        "append follow-up to Notes to Self",
        "append follow-up to Notes to Self for me",
    ] {
        assert_eq!(
            ambiguous_targets(command, &snapshot, true),
            ["Self", "Notes to Self"]
        );
        assert_eq!(
            resolve_clarification(command, "Notes to Self", &snapshot, true),
            Some(Resolution::Action(Proposal {
                impact: Impact::Routine,
                action: Action {
                    target: snapshot.elements.last().unwrap().reference,
                    operation: Operation::AppendSpoken("follow-up".into()),
                },
            }))
        );
    }
    assert_eq!(
        spoken_action(r#"append "follow-up" to Notes to Self"#, &snapshot),
        (13, Operation::Append("follow-up".into()), Impact::Routine)
    );
}

#[test]
fn spoken_compound_recognizes_polite_bare_buttons_at_clause_boundaries() {
    let snapshot = dialog();
    for transcript in [
        "click Save then save then save please",
        "click Save then save please then click Save",
    ] {
        let targets: Vec<_> = clauses(transcript, &snapshot)
            .map(|clause| spoken_action(clause, &snapshot).0)
            .collect();
        assert_eq!(targets, [1, 1, 1], "{transcript}");
    }
}

#[test]
fn spoken_conjunction_prefers_an_exact_control_name() {
    let mut snapshot = dialog();
    snapshot.elements.extend([
        element(11, Role::Button, "Save and Open PDF"),
        element(12, Role::Button, "PDF"),
    ]);
    let targets: Vec<_> = clauses("click Save and Open PDF then click Save", &snapshot)
        .map(|clause| spoken_action(clause, &snapshot).0)
        .collect();
    assert_eq!(targets, [11, 1]);
}

#[test]
fn spoken_and_accepts_bare_button_follow_ups() {
    let mut snapshot = dialog();
    snapshot.elements.push(element(11, Role::Button, "Close"));
    for (transcript, expected) in [
        ("click Save and close", vec![1, 11]),
        ("click Save and close and cancel please", vec![1, 11, 10]),
        ("click Save then save", vec![1, 1]),
    ] {
        let targets: Vec<_> = clauses(transcript, &snapshot)
            .map(|clause| spoken_action(clause, &snapshot).0)
            .collect();
        assert_eq!(targets, expected, "{transcript}");
    }
}

#[test]
fn spoken_clauses_normalize_without_changing_written_commands() {
    let mut snapshot = dialog();
    snapshot.elements.extend([
        element(11, Role::Other, "Chrome"),
        element(12, Role::Button, "Blue Send"),
        element(13, Role::Button, "Research and Development"),
    ]);
    assert_eq!(
        clauses(
            "Uh, can you open Chrome and look up cats and dogs",
            &snapshot
        )
        .map(|clause| { spoken_action(clause, &snapshot) })
        .collect::<Vec<_>>(),
        vec![
            (11, Operation::Invoke, Impact::Routine),
            (
                4,
                Operation::SetValue("cats and dogs".into()),
                Impact::Routine
            ),
        ],
    );
    assert_eq!(spoken_action("Start Chrome", &snapshot).0, 11);
    assert_eq!(
        spoken_action("Could you please launch Chrome?", &snapshot).0,
        11
    );
    assert_eq!(
        spoken_action("Google Cats", &snapshot).1,
        Operation::SetValue("Cats".into())
    );
    assert_eq!(
        spoken_action("Um, could you tap the blue send button, please?", &snapshot),
        (12, Operation::Invoke, Impact::Send),
    );
    assert_eq!(
        spoken_action("scroll up twenty-one lines in Folder list", &snapshot).1,
        Operation::Scroll { lines: -21 }
    );
    assert_eq!(
        Grammar.resolve("start Chrome", &snapshot),
        Resolution::Unmatched
    );
    assert_eq!(
        Grammar.resolve("scroll up twenty-one lines in Folder list", &snapshot),
        Resolution::Unmatched
    );
    let compound = r#"type "One and then click save" into Search and then hit Save"#;
    assert_eq!(
        clauses(compound, &snapshot)
            .map(|clause| spoken_action(clause, &snapshot).1)
            .collect::<Vec<_>>(),
        [
            Operation::SetValue("One and then click save".into()),
            Operation::Invoke
        ],
    );
    assert_eq!(
        clauses("click Research and Development", &snapshot).collect::<Vec<_>>(),
        ["click Research and Development"],
    );
}

#[test]
fn speech_fuzzy_matching_preserves_impact_and_refuses_unsupported_qualifiers() {
    let mut snapshot = dialog();
    assert_eq!(
        spoken_action("click Deelte", &snapshot),
        (7, Operation::Invoke, Impact::Delete)
    );
    assert_eq!(
        spoken_action(
            "click File-Name",
            &Snapshot {
                elements: vec![element(1, Role::Button, "File Name")],
                ..snapshot.clone()
            }
        )
        .0,
        1
    );
    assert_eq!(
        SpeechResolver::default().resolve("click the blue send button", &snapshot),
        Resolution::Unmatched
    );
    snapshot.elements.extend([
        element(11, Role::Button, "Browse"),
        element(12, Role::Button, "Browser"),
        element(13, Role::Button, "Browse 2"),
    ]);
    assert_eq!(spoken_action("click Browser", &snapshot).0, 12);
    assert_eq!(
        SpeechResolver::default().resolve("click browsee", &snapshot),
        Resolution::Ambiguous
    );
    assert_eq!(
        SpeechResolver::default().resolve("click Browse 3", &snapshot),
        Resolution::Unmatched
    );
}

struct Fallback<'a> {
    calls: &'a Cell<usize>,
    suggestion: &'a str,
}

impl LocalSpeechFallback for Fallback<'_> {
    fn suggest_command(&self, _: &str, _: &Snapshot) -> Option<String> {
        self.calls.set(self.calls.get() + 1);
        Some(self.suggestion.into())
    }
}

#[test]
fn optional_fallback_only_handles_misses_and_must_return_an_exact_current_command() {
    let mut snapshot = dialog();
    let calls = Cell::new(0);
    let fallback = Fallback {
        calls: &calls,
        suggestion: "click Delete",
    };
    let speech = SpeechResolver::with_fallback(&fallback);
    assert!(matches!(
        speech.resolve("please tap Save", &snapshot),
        Resolution::Action(_)
    ));
    snapshot.elements.push(element(11, Role::Button, "Save"));
    assert_eq!(
        speech.resolve("click save", &snapshot),
        Resolution::Ambiguous
    );
    assert_eq!(calls.get(), 0);
    assert!(matches!(
        speech.resolve("get rid of it", &snapshot),
        Resolution::Action(Proposal {
            impact: Impact::Delete,
            ..
        })
    ));
    assert_eq!(calls.get(), 1);
    snapshot.elements.retain(|element| element.name != "Delete");
    assert_eq!(
        speech.resolve("get rid of it", &snapshot),
        Resolution::Unmatched
    );
    snapshot.quality = TreeQuality::Unavailable;
    assert_eq!(
        speech.resolve("get rid of it", &snapshot),
        Resolution::Unmatched
    );
    assert_eq!(calls.get(), 2);
}

#[test]
fn bare_scroll_uses_only_the_first_document_root() {
    let mut snapshot = dialog();
    assert_eq!(
        Grammar.resolve("scroll down", &snapshot),
        Resolution::Unmatched
    );
    snapshot
        .elements
        .push(element(11, Role::Document, "Course page"));
    snapshot
        .elements
        .push(element(12, Role::Document, "Embedded document"));
    for (command, lines) in [
        ("scroll down", 3),
        ("scroll up", -3),
        ("scroll down 24 lines", 24),
        ("scroll up 6 lines", -6),
        ("scroll down 2 in Course page", 2),
    ] {
        assert_eq!(
            action(command, &snapshot),
            (11, Operation::Scroll { lines }, Impact::Routine)
        );
    }
    assert_eq!(
        Grammar.resolve("scroll up 0 lines", &snapshot),
        Resolution::Unmatched
    );
}

#[test]
fn invoke_commands_match_buttons_by_normalized_name() {
    let snapshot = dialog();
    for command in [
        "click save",
        "Click Save.",
        "please press the save button",
        "Howl, press the save button",
        "Please, Howl, press the save button",
        "tap \"Save\"",
        "save",
        "SAVE",
        "save!",
        "click the save button.",
    ] {
        assert_eq!(
            action(command, &snapshot),
            (1, Operation::Invoke, Impact::Routine),
            "{command}"
        );
    }
    assert_eq!(action("click save as", &snapshot).0, 2);
    assert_eq!(action("cancel", &snapshot).0, 10);
    assert_eq!(action("open documents", &snapshot).0, 6);
}

#[test]
fn append_preserves_quoted_text_and_requires_an_unambiguous_edit() {
    let mut snapshot = dialog();
    assert_eq!(
        action("append \" in Q4\" to File name", &snapshot),
        (3, Operation::Append(" in Q4".into()), Impact::Routine)
    );
    assert_eq!(
        Grammar.resolve("append Next steps", &snapshot),
        Resolution::Ambiguous
    );
    assert_eq!(
        Grammar.resolve("append Next steps to Save", &snapshot),
        Resolution::Unmatched
    );
    snapshot.elements.retain(|e| e.reference.id != 4);
    assert_eq!(
        action("append Next steps: reserve the conference room", &snapshot),
        (
            3,
            Operation::Append("Next steps: reserve the conference room".into()),
            Impact::Routine
        )
    );
}

#[test]
fn typing_sets_named_or_single_edit_fields_and_keeps_text_case() {
    let snapshot = dialog();
    assert_eq!(
        action("type Report Q3.txt into file name", &snapshot),
        (
            3,
            Operation::SetValue("Report Q3.txt".into()),
            Impact::Routine
        ),
    );
    assert_eq!(
        action("enter \"cats in hats\" in the search box", &snapshot),
        (
            4,
            Operation::SetValue("cats in hats".into()),
            Impact::Routine
        ),
    );
    assert_eq!(
        action("set File name to notes", &snapshot).1,
        Operation::SetValue("notes".into()),
    );
    assert_eq!(
        action("set Search to \"ready to ship\"", &snapshot),
        (
            4,
            Operation::SetValue("ready to ship".into()),
            Impact::Routine
        ),
    );
    assert_eq!(
        action("set search to ready to ship", &snapshot).1,
        Operation::SetValue("ready to ship".into()),
    );
    assert_eq!(
        action("type \"a in b\" into search", &snapshot).1,
        Operation::SetValue("a in b".into()),
    );
    assert_eq!(
        action("set Search to \"Hello!\".", &snapshot).1,
        Operation::SetValue("Hello!".into()),
    );
    assert_eq!(
        action("set Search to What?", &snapshot).1,
        Operation::SetValue("What?".into()),
    );
    assert_eq!(
        action("type Hello! into search.", &snapshot).1,
        Operation::SetValue("Hello!".into()),
    );
    assert_eq!(
        action("type Sign in in Search", &snapshot).1,
        Operation::SetValue("Sign in".into()),
    );
    assert_eq!(
        action("type 6\" into Search", &snapshot).1,
        Operation::SetValue("6\"".into()),
    );
    let mut forms = dialog();
    forms.elements.push(element(11, Role::Edit, "Sign in Form"));
    forms.elements.push(element(12, Role::Edit, "Form"));
    assert_eq!(
        action("type \"abc\" into Sign in Form", &forms),
        (11, Operation::SetValue("abc".into()), Impact::Routine),
    );
    assert_eq!(
        action("type \"Hello\" world into Search", &forms),
        (
            4,
            Operation::SetValue("\"Hello\" world".into()),
            Impact::Routine
        ),
    );
    let mut shipping = dialog();
    shipping
        .elements
        .push(element(11, Role::Edit, "Ship to address"));
    assert_eq!(
        action("set Ship to address to Boston", &shipping),
        (11, Operation::SetValue("Boston".into()), Impact::Routine),
    );
    shipping.elements.push(element(12, Role::Edit, "Ship"));
    assert_eq!(
        Grammar.resolve("set Ship to address to Boston", &shipping),
        Resolution::Ambiguous
    );
    assert_eq!(
        action("clear search", &snapshot).1,
        Operation::SetValue(String::new())
    );

    assert_eq!(
        Grammar.resolve("type hello", &snapshot),
        Resolution::Ambiguous
    );
    let mut single = dialog();
    single.elements.retain(|element| element.name != "Search");
    assert_eq!(
        action("type Hello!", &single),
        (3, Operation::SetValue("Hello!".into()), Impact::Routine),
    );
    assert_eq!(
        action("type \"hello in there\"", &single).1,
        Operation::SetValue("hello in there".into()),
    );
    assert_eq!(
        action("type 'sign in now'", &single).1,
        Operation::SetValue("sign in now".into()),
    );
    assert_eq!(
        action("type He said \"sign in now\"", &single).1,
        Operation::SetValue("He said \"sign in now\"".into()),
    );
    assert_eq!(
        Grammar.resolve("type \"Hi\" into Search", &single),
        Resolution::Unmatched
    );
    assert_eq!(
        Grammar.resolve("type hello in there", &single),
        Resolution::Unmatched
    );
}

#[test]
fn toggle_select_and_scroll_use_their_roles() {
    let snapshot = dialog();
    assert_eq!(
        action("toggle hide extensions", &snapshot).1,
        Operation::Toggle
    );
    assert_eq!(action("select documents", &snapshot).1, Operation::Select);
    assert_eq!(
        action("scroll down in folder list", &snapshot),
        (9, Operation::Scroll { lines: 3 }, Impact::Routine),
    );
    assert_eq!(
        action("scroll up 10 lines in the folder list", &snapshot).1,
        Operation::Scroll { lines: -10 },
    );
    let mut progress = dialog();
    progress
        .elements
        .push(element(11, Role::Other, "Files in Progress"));
    assert_eq!(
        action("scroll down 2 in files in progress", &progress),
        (11, Operation::Scroll { lines: 2 }, Impact::Routine),
    );
    assert_eq!(
        Grammar.resolve("toggle save", &snapshot),
        Resolution::Unmatched
    );
    assert_eq!(
        Grammar.resolve("scroll sideways in folder list", &snapshot),
        Resolution::Unmatched
    );
}

#[test]
fn risky_targets_carry_trusted_impact() {
    let snapshot = dialog();
    assert_eq!(action("click delete", &snapshot).2, Impact::Delete);
    assert_eq!(action("send", &snapshot).2, Impact::Send);
    assert_eq!(impact_for("Buy now", &Operation::Invoke), Impact::Pay);
    assert_eq!(
        impact_for("Allow access", &Operation::Invoke),
        Impact::Permissions
    );
    assert_eq!(impact_for("Install", &Operation::Invoke), Impact::Install);
    assert_eq!(
        impact_for("Run as administrator", &Operation::Invoke),
        Impact::AdminOrUac
    );
    assert_eq!(impact_for("Sender", &Operation::Invoke), Impact::Routine);
    assert_eq!(
        impact_for("Delete", &Operation::SetValue("x".into())),
        Impact::Routine
    );
}

#[test]
fn unknown_missing_ambiguous_or_unreadable_targets_are_not_guessed() {
    let snapshot = dialog();
    for command in [
        "",
        "click",
        "click sav",
        "open calendar",
        "dance",
        "check hide extensions",
    ] {
        assert_eq!(
            Grammar.resolve(command, &snapshot),
            Resolution::Unmatched,
            "{command}"
        );
    }

    let mut duplicated = dialog();
    duplicated.elements.push(element(11, Role::Button, "Save"));
    assert_eq!(
        Grammar.resolve("click save", &duplicated),
        Resolution::Ambiguous
    );

    let mut unavailable = dialog();
    unavailable.quality = TreeQuality::Unavailable;
    assert_eq!(
        Grammar.resolve("click save", &unavailable),
        Resolution::Unmatched
    );
}

#[test]
fn non_ascii_input_does_not_panic() {
    let mut snapshot = dialog();
    snapshot
        .elements
        .push(element(12, Role::Button, "Speichern…"));
    assert_eq!(action("click speichern", &snapshot).0, 12);
    for command in [
        "click é",
        "the é",
        "type 日本語",
        "click ü button",
        "set é to ü",
    ] {
        let _ = Grammar.resolve(command, &snapshot);
    }
    assert_eq!(normalize_name("  File   &name: "), "file name");
}

#[test]
fn dictation_is_free_text_after_a_typing_or_search_verb() {
    use howlpc::commands::speech::is_dictation;
    for spoken in [
        "type hello in search",
        "um, could you set name to Ada please",
        "google rust",
        "look up weather",
    ] {
        assert!(is_dictation(spoken), "{spoken}");
    }
    assert!(is_dictation("search rust then click save"));
    for spoken in [
        "click delete",
        "search",
        "tap the save button please",
        "",
        "search then click save",
        "search, and then click save",
    ] {
        assert!(!is_dictation(spoken), "{spoken}");
    }
}

#[test]
fn vocabulary_lists_command_words_and_on_screen_names_once() {
    let words = vocabulary(&dialog());
    for word in [
        "click",
        "press",
        "type",
        "append",
        "into",
        "the",
        "button",
        "save",
        "as",
        "file",
        "name",
        "hide",
        "extensions",
        "delete",
        "documents",
        "cancel",
    ] {
        assert!(words.iter().any(|known| known == word), "missing {word}");
    }
    assert!(words.windows(2).all(|pair| pair[0] < pair[1]), "{words:?}");
    assert!(
        words
            .iter()
            .all(|word| !word.is_empty() && word.chars().all(char::is_alphanumeric)),
        "{words:?}"
    );
}

#[test]
fn partial_whole_word_matching_resolves_unique_targets_and_asks_when_ambiguous() {
    let wiki = Snapshot {
        version: 1,
        quality: TreeQuality::Usable,
        elements: vec![
            element(1, Role::Edit, "Search Wikipedia"),
            element(2, Role::Button, "Save response"),
            element(3, Role::Other, "Read more about Rust"),
        ],
    };

    assert_eq!(
        action("type Rust into Search", &wiki),
        (1, Operation::SetValue("Rust".into()), Impact::Routine)
    );
    assert_eq!(
        spoken_action("search Rust", &wiki),
        (1, Operation::SetValue("Rust".into()), Impact::Routine)
    );
    assert_eq!(
        action("click Save", &wiki),
        (2, Operation::Invoke, Impact::Routine)
    );
    assert_eq!(
        action("click Rust", &wiki),
        (3, Operation::Invoke, Impact::Routine)
    );
    assert_eq!(Grammar.resolve("click Wik", &wiki), Resolution::Unmatched);
    assert_eq!(
        clarifying_question("type Rust into Search", &wiki, false),
        None
    );

    let ambiguous = Snapshot {
        version: 2,
        quality: TreeQuality::Usable,
        elements: vec![
            element(1, Role::Edit, "Address and search bar"),
            element(2, Role::Edit, "Search Wikipedia"),
        ],
    };
    assert_eq!(
        Grammar.resolve("type Rust into Search", &ambiguous),
        Resolution::Ambiguous
    );
    assert_eq!(
        SpeechResolver::default().resolve("search Rust", &ambiguous),
        Resolution::Ambiguous
    );
    assert_eq!(
        ambiguous_targets("type Rust into Search", &ambiguous, false),
        vec!["Address and search bar", "Search Wikipedia"]
    );
    assert_eq!(
        clarifying_question("type Rust into Search", &ambiguous, false).as_deref(),
        Some("Which one: \"Address and search bar\" or \"Search Wikipedia\"?")
    );
    assert_eq!(
        clarifying_question("search Rust", &ambiguous, true).as_deref(),
        Some("Which one: \"Address and search bar\" or \"Search Wikipedia\"?")
    );

    // Follow-up clarification picks the exact candidate and keeps the original payload.
    assert_eq!(
        resolve_clarification(
            "type Rust into Search",
            "Search Wikipedia",
            &ambiguous,
            false
        ),
        Some(Resolution::Action(Proposal {
            impact: Impact::Routine,
            action: Action {
                target: ElementRef { snapshot: 7, id: 2 },
                operation: Operation::SetValue("Rust".into()),
            },
        }))
    );
    assert_eq!(
        resolve_clarification("search Rust", "Wikipedia please", &ambiguous, true),
        Some(Resolution::Action(Proposal {
            impact: Impact::Routine,
            action: Action {
                target: ElementRef { snapshot: 7, id: 2 },
                operation: Operation::SetValue("Rust".into()),
            },
        }))
    );
    // Still ambiguous reply stays ambiguous; unrelated reply returns None so caller runs it fresh.
    assert_eq!(
        resolve_clarification("search Rust", "Search", &ambiguous, true),
        Some(Resolution::Ambiguous)
    );
    assert_eq!(
        resolve_clarification("search Rust", "click Cancel", &ambiguous, true),
        None
    );

    // 3 and >3 candidate formatting.
    let many = Snapshot {
        version: 3,
        quality: TreeQuality::Usable,
        elements: vec![
            element(1, Role::Button, "Delete draft"),
            element(2, Role::Button, "Delete note"),
            element(3, Role::Button, "Delete file"),
            element(4, Role::Button, "Delete all"),
        ],
    };
    assert_eq!(
        clarifying_question("click delete", &many, false).as_deref(),
        Some("Which one: \"Delete draft\", \"Delete note\", \"Delete file\", or 1 more?")
    );
    // Clarification preserves trusted risky impact on the chosen target.
    assert_eq!(
        resolve_clarification("click delete", "Delete file", &many, false),
        Some(Resolution::Action(Proposal {
            impact: Impact::Delete,
            action: Action {
                target: ElementRef { snapshot: 7, id: 3 },
                operation: Operation::Invoke,
            },
        }))
    );

    // Partial match across different eligible roles (Button + Other/link) is ambiguous and asks.
    let mixed_roles = Snapshot {
        version: 4,
        quality: TreeQuality::Usable,
        elements: vec![
            element(1, Role::Button, "Search Wikipedia"),
            element(2, Role::Other, "Search docs"),
        ],
    };
    assert_eq!(
        Grammar.resolve("click Search", &mixed_roles),
        Resolution::Ambiguous
    );
    assert_eq!(
        clarifying_question("click Search", &mixed_roles, true).as_deref(),
        Some("Which one: \"Search Wikipedia\" or \"Search docs\"?")
    );

    // A longer control name containing "Save and Close" must not stop splitting chained commands.
    let chained = Snapshot {
        version: 5,
        quality: TreeQuality::Usable,
        elements: vec![
            element(1, Role::Button, "Save"),
            element(2, Role::Button, "Close"),
            element(3, Role::Button, "Save and Close Dialog"),
        ],
    };
    assert_eq!(
        howlpc::commands::speech::next_clause("click Save and Close", &chained),
        ("click Save", "Close")
    );
}

#[test]
fn spoken_edit_inside_active_notepad_handles_not_bad_mishearing() {
    let notepad = Snapshot {
        version: 7,
        quality: TreeQuality::Usable,
        elements: vec![
            element(1, Role::Edit, "Text Editor"),
            element(2, Role::Button, "File"),
        ],
    };
    let resolver = SpeechResolver::default().with_window_title("Untitled - Notepad");

    for transcript in [
        "type hello world inside the notepad",
        "type hello world inside the not bad",
        "type hello world in notepad",
        "type hello world into the note pad",
    ] {
        assert_eq!(
            resolver.resolve(transcript, &notepad),
            Resolution::Action(Proposal {
                impact: Impact::Routine,
                action: Action {
                    target: ElementRef { snapshot: 7, id: 1 },
                    operation: Operation::SetValue("hello world".into()),
                },
            }),
            "{transcript}"
        );
    }

    // Unrelated destination still fails to match instead of guessing.
    assert_eq!(
        resolver.resolve("type hello world inside the search box", &notepad),
        Resolution::Unmatched
    );

    // Multi-edit windows never guess from the window title alone.
    let mut multi_edit = notepad.clone();
    multi_edit.elements.push(element(3, Role::Edit, "Find"));
    assert_eq!(
        resolver.resolve("type hello world inside the not bad", &multi_edit),
        Resolution::Unmatched
    );

    // Compound/voicing speech matching also resolves named controls ("not bad" -> "Notepad")
    // without confusing distinct risky controls ("select" vs "delete").
    let desktop = Snapshot {
        version: 7,
        quality: TreeQuality::Usable,
        elements: vec![
            element(10, Role::Button, "Notepad"),
            element(11, Role::Button, "Delete"),
        ],
    };
    assert_eq!(
        spoken_action("open not bad", &desktop),
        (10, Operation::Invoke, Impact::Routine)
    );
    assert_eq!(
        SpeechResolver::default().resolve("click select", &desktop),
        Resolution::Unmatched
    );
}

fn editor() -> Snapshot {
    Snapshot {
        version: 7,
        quality: TreeQuality::Usable,
        elements: vec![
            element(0, Role::Other, "File"),
            element(1, Role::Other, "Edit"),
            element(2, Role::Other, "Report.txt"),
            element(3, Role::Other, "Archive folder"),
            element(4, Role::Button, "Delete"),
            element(5, Role::Other, "Font size"),
            element(6, Role::Edit, "Notes"),
            element(7, Role::Other, "Settings"),
            element(8, Role::Button, "OK"),
        ],
    }
}

fn reference(id: u64) -> ElementRef {
    ElementRef { snapshot: 7, id }
}

fn gesture(command: &str) -> (Gesture, Impact) {
    match resolve_gesture(command, &editor()) {
        GestureResolution::Gesture(GestureProposal { gesture, impact }) => (gesture, impact),
        other => panic!("{command:?} resolved to {other:?}"),
    }
}

#[test]
fn click_kinds_parse_with_and_without_hyphens() {
    for (command, click, id) in [
        ("right-click Report.txt", Click::Right, 2),
        ("Right click the Notes field", Click::Right, 6),
        ("double-click Report.txt", Click::Double, 2),
        ("please double click report.txt.", Click::Double, 2),
        ("left-click Archive", Click::Left, 3),
    ] {
        assert_eq!(
            gesture(command),
            (
                Gesture::Click {
                    target: reference(id),
                    click
                },
                Impact::Routine
            ),
            "{command}"
        );
    }
    assert_eq!(
        gesture("right-click Delete"),
        (
            Gesture::Click {
                target: reference(4),
                click: Click::Right
            },
            Impact::Delete
        )
    );
}

#[test]
fn drags_name_both_ends_and_carry_the_gravest_hint() {
    let drag = |to| Gesture::Drag {
        from: reference(2),
        to: reference(to),
    };
    assert_eq!(
        gesture("drag Report.txt to Archive"),
        (drag(3), Impact::Routine)
    );
    assert_eq!(
        gesture("drag and drop Report.txt onto the Archive folder"),
        (drag(3), Impact::Routine)
    );
    assert_eq!(
        gesture("drag Report.txt into Delete"),
        (drag(4), Impact::Delete)
    );
    assert_eq!(
        resolve_gesture("drag Report.txt to Report.txt", &editor()),
        GestureResolution::Unmatched
    );
    assert_eq!(
        resolve_gesture("drag Report.txt to Trash", &editor()),
        GestureResolution::Unmatched
    );
}

#[test]
fn a_drag_to_a_number_slides_the_control_to_that_value() {
    let slide = |to: &str| Gesture::Slide {
        target: reference(5),
        to: to.into(),
        onto: None,
    };
    assert_eq!(
        gesture("drag Font size to 50"),
        (slide("50"), Impact::Routine)
    );
    assert_eq!(
        gesture("drag the Font size slider to 12.5"),
        (slide("12.5"), Impact::Routine)
    );
    assert_eq!(
        gesture("drag Font size to -3"),
        (slide("-3"), Impact::Routine)
    );
    for command in [
        "drag Font size to fifty",
        "drag Font size to 1e9",
        "drag Font size to NaN",
    ] {
        assert_eq!(
            resolve_gesture(command, &editor()),
            GestureResolution::Unmatched,
            "{command}"
        );
    }
}

#[test]
fn a_drag_to_a_number_slides_even_beside_a_control_named_like_it() {
    let window = |names: &[&str]| Snapshot {
        version: 7,
        quality: TreeQuality::Usable,
        elements: names
            .iter()
            .enumerate()
            .map(|(id, name)| element(id as u64, Role::Other, name))
            .collect(),
    };
    let slide = |id, to: &str| {
        GestureResolution::Gesture(GestureProposal {
            gesture: Gesture::Slide {
                target: reference(id),
                to: to.into(),
                onto: None,
            },
            impact: Impact::Routine,
        })
    };
    for other in ["Track 40", "40 percent"] {
        assert_eq!(
            resolve_gesture("drag Volume to 40", &window(&["Volume", other])),
            slide(0, "40"),
            "beside {other}"
        );
    }
    assert_eq!(
        resolve_gesture("drag Volume to 40", &window(&["Volume", "40"])),
        GestureResolution::Gesture(GestureProposal {
            gesture: Gesture::Slide {
                target: reference(0),
                to: "40".into(),
                onto: Some(reference(1)),
            },
            impact: Impact::Routine,
        }),
        "a slider slides; anything else is dropped onto the control named 40"
    );
    assert_eq!(
        resolve_gesture(
            "drag Volume slider to 40",
            &window(&["Volume slider", "Volume"])
        ),
        slide(0, "40"),
        "the exact name wins over the name without \"slider\""
    );
    assert_eq!(
        resolve_gesture("drag Gain slider to 7", &window(&["Gain", "Volume"])),
        slide(0, "7"),
        "\"slider\" is the user's word when no control is named with it"
    );
}

#[test]
fn a_drag_to_a_number_two_controls_are_named_stops_as_ambiguous() {
    let window = Snapshot {
        version: 7,
        quality: TreeQuality::Usable,
        elements: ["Report.txt", "2024", "2024", "Archive", "Archive"]
            .iter()
            .enumerate()
            .map(|(id, name)| element(id as u64, Role::Other, name))
            .collect(),
    };
    assert_eq!(
        resolve_gesture("drag Report.txt to Archive", &window),
        GestureResolution::Ambiguous(vec!["Archive".into()])
    );
    assert_eq!(
        resolve_gesture("drag Report.txt to 2024", &window),
        GestureResolution::Ambiguous(vec!["2024".into()]),
        "a number is no surer a drop target than a name"
    );
}

#[test]
fn menus_open_by_name_and_context_menus_by_their_control() {
    assert_eq!(
        gesture("open the File menu"),
        (
            Gesture::OpenMenu(MenuSource::Opener(reference(0))),
            Impact::Routine
        )
    );
    assert_eq!(
        gesture("open the Font size drop-down"),
        (
            Gesture::OpenMenu(MenuSource::Opener(reference(5))),
            Impact::Routine
        )
    );
    assert_eq!(
        gesture("open the context menu of Report.txt"),
        (
            Gesture::OpenMenu(MenuSource::ContextOf(reference(2))),
            Impact::Routine
        )
    );
    assert_eq!(
        resolve_gesture("open File", &editor()),
        GestureResolution::Unmatched
    );
}

#[test]
fn menu_choices_keep_the_item_name_as_given() {
    let file = MenuSource::Opener(reference(0));
    let choose = |menu, item: &str| Gesture::Choose {
        menu,
        item: item.into(),
    };
    for (command, expected, impact) in [
        (
            "choose Save as from the File menu",
            choose(file, "Save as"),
            Impact::Routine,
        ),
        (
            "select \"Save as...\" in the File menu",
            choose(file, "Save as..."),
            Impact::Routine,
        ),
        (
            "pick the Delete item from the File menu",
            choose(file, "the Delete item"),
            Impact::Delete,
        ),
        (
            "choose Run command from the File menu",
            choose(file, "Run command"),
            Impact::Routine,
        ),
        (
            "choose New Item from the File menu",
            choose(file, "New Item"),
            Impact::Routine,
        ),
        (
            "choose 12 from Font size",
            choose(MenuSource::Opener(reference(5)), "12"),
            Impact::Routine,
        ),
        (
            "choose Large from the Font size box",
            choose(MenuSource::Opener(reference(5)), "Large"),
            Impact::Routine,
        ),
        (
            "choose Rename from the context menu of Report.txt",
            choose(MenuSource::ContextOf(reference(2)), "Rename"),
            Impact::Routine,
        ),
        (
            "right-click Report.txt and choose Remove",
            choose(MenuSource::ContextOf(reference(2)), "Remove"),
            Impact::Delete,
        ),
    ] {
        assert_eq!(gesture(command), (expected, impact), "{command}");
    }
}

#[test]
fn gesture_wording_is_not_mistaken_for_other_commands() {
    for command in [
        "click OK in the Settings box",
        "select Notes",
        "choose Save as",
        "type hello in Notes",
        "open Notepad",
        "right-click",
        "drag Report.txt",
    ] {
        assert_eq!(
            resolve_gesture(command, &editor()),
            GestureResolution::Unmatched,
            "{command}"
        );
    }
    for command in [
        "right-click Report.txt",
        "choose Save as from the File menu",
        "drag Report.txt to Archive",
        "open the File menu",
    ] {
        assert_eq!(
            Grammar.resolve(command, &editor()),
            Resolution::Unmatched,
            "{command}"
        );
    }
}

#[test]
fn ambiguous_gesture_targets_name_the_candidates() {
    let mut snapshot = editor();
    snapshot
        .elements
        .push(element(9, Role::Other, "Report.txt"));
    assert_eq!(
        resolve_gesture("double-click Report.txt", &snapshot),
        GestureResolution::Ambiguous(vec!["Report.txt".into()])
    );
    snapshot
        .elements
        .push(element(10, Role::Other, "Edit history"));
    assert_eq!(
        resolve_gesture("open the edit menu", &snapshot),
        GestureResolution::Gesture(GestureProposal {
            gesture: Gesture::OpenMenu(MenuSource::Opener(reference(1))),
            impact: Impact::Routine,
        })
    );
}

#[test]
fn speech_vocabulary_includes_gesture_words() {
    let words = vocabulary(&editor());
    for word in ["right", "double", "drag", "menu", "context", "from"] {
        assert!(words.contains(&word.to_string()), "{word}");
    }
}

#[test]
fn open_a_menu_and_choose_is_one_menu_choice() {
    let file = MenuSource::Opener(reference(0));
    for command in [
        "open the File menu and choose Save as",
        "open the File menu and select Save as",
        "open the File menu then choose Save as",
    ] {
        assert_eq!(
            gesture(command),
            (
                Gesture::Choose {
                    menu: file,
                    item: "Save as".into(),
                },
                Impact::Routine
            ),
            "{command}"
        );
    }
    assert_eq!(
        gesture("open the File menu and choose Delete"),
        (
            Gesture::Choose {
                menu: file,
                item: "Delete".into(),
            },
            Impact::Delete
        )
    );
    let editor = editor();
    assert_eq!(
        clauses(
            "type notes into Notes, then open the File menu and choose Save as",
            &editor
        )
        .collect::<Vec<_>>(),
        [
            "type notes into Notes",
            "open the File menu and choose Save as"
        ]
    );
}

#[test]
fn right_click_and_choose_stays_one_clause() {
    let editor = editor();
    assert_eq!(
        clauses("right-click Report.txt and choose Delete", &editor).collect::<Vec<_>>(),
        ["right-click Report.txt and choose Delete"]
    );
    assert_eq!(
        clauses(
            "right-click Report.txt and choose Delete then click OK",
            &editor
        )
        .collect::<Vec<_>>(),
        ["right-click Report.txt and choose Delete", "click OK"]
    );
    assert_eq!(
        clauses("right-click Report.txt and click OK", &editor).collect::<Vec<_>>(),
        ["right-click Report.txt", "click OK"],
        "only a choice from its context menu joins a right-click"
    );
}

#[test]
fn an_ambiguous_right_click_and_choose_is_still_one_clause() {
    let window = Snapshot {
        version: 1,
        quality: TreeQuality::Usable,
        elements: ["Notes", "Notes and choose Rename", "Rename"]
            .iter()
            .enumerate()
            .map(|(id, name)| Element {
                reference: ElementRef {
                    snapshot: 1,
                    id: id as u64,
                },
                role: Role::Other,
                name: (*name).into(),
            })
            .collect(),
    };
    assert_eq!(
        clauses("right-click Notes and choose Rename", &window).collect::<Vec<_>>(),
        ["right-click Notes and choose Rename"]
    );
}
