use zipline::{
    actions::contract::{Action, Operation},
    commands::{
        Grammar,
        contract::{CommandResolver, Resolution},
        impact_for, normalize_name,
    },
    safety::contract::{Impact, Proposal},
    uia::contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
};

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

#[test]
fn invoke_commands_match_buttons_by_normalized_name() {
    let snapshot = dialog();
    for command in [
        "click save",
        "Click Save.",
        "please press the save button",
        "Zipline, press the save button",
        "Please, Zipline, press the save button",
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
