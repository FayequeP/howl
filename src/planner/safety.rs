use super::{
    action::{ActId, Action, Op, StepId},
    boundary::{Control, Snapshot},
};
use crate::{
    commands::{asks_to_save, named_impact, names_only_format, names_only_no},
    safety::contract::Impact as ProductImpact,
};

/// Impact classes assigned by trusted code from the action and the screen,
/// never from the model's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Impact {
    Routine,
    Send,
    Delete,
    Pay,
    Install,
    Permissions,
    /// The target could not be identified, so the action cannot be judged.
    Unknown,
}

impl Impact {
    pub fn needs_approval(self) -> bool {
        self != Impact::Routine
    }

    pub fn reason(self) -> &'static str {
        match self {
            Impact::Routine => "The model asked to check with you first.",
            Impact::Send => "This may send something.",
            Impact::Delete => "This may delete something.",
            Impact::Pay => "This may spend money.",
            Impact::Install => "This may install or remove software.",
            Impact::Permissions => "This may change permissions or system settings.",
            Impact::Unknown => "Howl cannot tell what this control does.",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub act: ActId,
    pub step: StepId,
    pub impact: Impact,
    /// Built by Howl from the action and the controls table.
    pub description: String,
    /// The model's own question, shown as a note. Untrusted.
    pub model_note: Option<String>,
}

const INSTALL: &[&str] = &[
    "install",
    "installer",
    "uninstall",
    "setup",
    "update now",
    "install updates",
    "run anyway",
    "keep anyway",
];
const PERMISSIONS: &[&str] = &[
    "allow",
    "grant",
    "permission",
    "permissions",
    "administrator",
    "admin",
    "unblock",
    "trust",
    "elevate",
    "make public",
];
/// Words that make a switch or checkbox a permission setting.
const PERMISSION_SWITCHES: &[&str] = &["access", "microphone", "camera", "location", "contacts"];
const SWITCH_ROLES: &[&str] = &["checkbox", "togglebutton", "switch"];
/// Button names that only confirm whatever the window asks about.
const GENERIC: &[&str] = &[
    "ok",
    "okay",
    "yes",
    "yes to all",
    "continue",
    "continue anyway",
    "confirm",
    "proceed",
    "apply",
    "finish",
    "done",
    "agree",
    "i agree",
    "go",
];
/// Parts of an app name that start an installer.
const INSTALLERS: &[&str] = &["setup", "install", "msiexec", "winget", "choco"];
/// Apps that can change anything on the PC.
const SHELLS: &[&str] = &[
    "cmd",
    "pwsh",
    "powershell",
    "wt",
    "terminal",
    "bash",
    "wsl",
    "regedit",
    "registry editor",
    "command prompt",
    "gpedit",
    "mmc",
];
const PAY: &[&str] = &[
    "pay",
    "buy",
    "purchase",
    "checkout",
    "check out",
    "place order",
    "order now",
    "donate",
    "subscribe",
    "transfer",
    "add card",
];
const DELETE: &[&str] = &[
    "delete",
    "remove",
    "erase",
    "discard",
    "trash",
    "wipe",
    "permanently",
    "empty recycle bin",
    "clear all",
    "clear history",
];
const SEND: &[&str] = &[
    "send", "submit", "post", "publish", "reply", "forward", "share", "upload", "tweet",
];

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn mentions(words: &[String], phrases: &[&str]) -> bool {
    phrases.iter().any(|phrase| {
        let phrase: Vec<&str> = phrase.split(' ').collect();
        words
            .windows(phrase.len())
            .any(|window| window.iter().zip(&phrase).all(|(a, b)| a == b))
    })
}

/// The product's own trusted classifier (`commands::named_impact`), so the
/// planner is never less strict than the rest of the product.
fn by_product_words(text: &str) -> Impact {
    match named_impact(text) {
        ProductImpact::Routine => Impact::Routine,
        ProductImpact::Send => Impact::Send,
        ProductImpact::Delete => Impact::Delete,
        ProductImpact::Pay => Impact::Pay,
        ProductImpact::Install => Impact::Install,
        ProductImpact::Permissions | ProductImpact::AdminOrUac => Impact::Permissions,
        ProductImpact::Unknown => Impact::Unknown,
    }
}

fn by_words(text: &str) -> Impact {
    first_sensitive([by_own_words(text), by_product_words(text)])
}

/// What a window title names, as for a generic button in it. A dialog titled
/// just "Format" is about formatting a disk, not the Format menu.
fn by_window(window: &str) -> Impact {
    if names_only_format(window) {
        Impact::Delete
    } else {
        by_words(window)
    }
}

fn by_own_words(text: &str) -> Impact {
    let words = words(text);
    [
        (INSTALL, Impact::Install),
        (PERMISSIONS, Impact::Permissions),
        (PAY, Impact::Pay),
        (DELETE, Impact::Delete),
        (SEND, Impact::Send),
    ]
    .into_iter()
    .find(|(phrases, _)| mentions(&words, phrases))
    .map_or(Impact::Routine, |(_, impact)| impact)
}

/// Keys whose effect does not depend on the control they reach.
fn by_keys(keys: &str) -> Impact {
    match keys.rsplit('+').next() {
        Some("enter") => Impact::Send,
        Some("delete") => Impact::Delete,
        _ if keys == "alt+s" => Impact::Send,
        _ if keys == "ctrl+d" => Impact::Delete,
        _ => Impact::Routine,
    }
}

/// Keys that only move the focus, the caret or the selection.
const NAVIGATION: &[&str] = &[
    "tab", "up", "down", "left", "right", "home", "end", "pageup", "pagedown", "esc",
];
/// Shortcuts with the same effect wherever the focus is.
const SHORTCUTS: &[&str] = &[
    "ctrl+a", "ctrl+c", "ctrl+x", "ctrl+v", "ctrl+z", "ctrl+y", "ctrl+s",
];
const TEXT_ROLES: &[&str] = &["edit", "document"];

/// A key press reaches `target`: the control the model named, else the
/// focused control. A key that can activate or commit something asks when
/// that control is unknown, and access-key and Windows chords always ask,
/// because they can reach controls other than the focused one.
fn press_impact(keys: &str, target: Option<&Control>, screen: &Snapshot) -> Impact {
    let by_keys = by_keys(keys);
    if by_keys.needs_approval() {
        return by_keys;
    }
    let parts: Vec<&str> = keys.split('+').collect();
    let (key, modifiers) = parts.split_last().expect("validated keys are not empty");
    let plain_modifiers = modifiers.iter().all(|m| matches!(*m, "shift" | "ctrl"));
    if (NAVIGATION.contains(key) && plain_modifiers)
        || SHORTCUTS.contains(&keys)
        || matches!(*key, "shift" | "ctrl")
    {
        return Impact::Routine;
    }
    if !plain_modifiers || matches!(*key, "alt" | "win") {
        return Impact::Unknown;
    }
    // A function key can open a menu or run a command, and a letter or digit
    // outside a text field can be the access key of another control in a
    // dialog or an open menu, so the planner cannot tell what they reach.
    let function =
        key.len() > 1 && key.starts_with('f') && key[1..].bytes().all(|b| b.is_ascii_digit());
    let character = key.len() == 1 && !modifiers.contains(&"ctrl");
    if function {
        return Impact::Unknown;
    }
    match target {
        Some(row) if character && !TEXT_ROLES.contains(&row.role.to_lowercase().as_str()) => {
            Impact::Unknown
        }
        None => Impact::Unknown,
        Some(row) if TEXT_ROLES.contains(&row.role.to_lowercase().as_str()) => Impact::Routine,
        Some(row) => activation(row, screen),
    }
}

/// Activating `row`: its own name decides; a permission switch asks; a
/// generic button such as OK or Yes takes the impact of what its window is
/// about, such as "Delete File" or "Confirm purchase"; and No in a prompt that
/// asks to save changes leaves the unsaved work behind.
fn activation(row: &Control, screen: &Snapshot) -> Impact {
    let window = screen.window.as_str();
    if row.role.eq_ignore_ascii_case("button") && names_only_format(&row.name) {
        return Impact::Delete;
    }
    let name = by_words(&row.name);
    if name.needs_approval() {
        return name;
    }
    if SWITCH_ROLES.contains(&row.role.to_lowercase().as_str()) {
        let switch = switch_impact(&row.name);
        if switch.needs_approval() {
            return switch;
        }
    }
    if GENERIC.contains(&words(&row.name).join(" ").as_str()) {
        return by_window(window);
    }
    if names_only_no(&row.name) && asks_to_save_around(row, screen) {
        return Impact::Delete;
    }
    Impact::Routine
}

/// The window's title or any text row other than `row` asks to save changes.
fn asks_to_save_around(row: &Control, screen: &Snapshot) -> bool {
    std::iter::once(screen.window.as_str())
        .chain(
            screen
                .controls
                .iter()
                .filter(|text| {
                    text.id != row.id
                        && matches!(text.role.to_lowercase().as_str(), "other" | "edit")
                })
                .map(|text| text.name.as_str()),
        )
        .any(asks_to_save)
}

fn switch_impact(name: &str) -> Impact {
    match mentions(&words(name), PERMISSION_SWITCHES) {
        true => Impact::Permissions,
        false => Impact::Routine,
    }
}

/// Ordinary apps a model may open without asking, by their compact name.
/// Anything else, such as `logoff`, `shutdown` or `tsdiscon` from System32,
/// asks first.
const ORDINARY_APPS: &[&str] = &[
    "notepad",
    "calc",
    "calculator",
    "mspaint",
    "paint",
    "wordpad",
    "write",
    "explorer",
    "fileexplorer",
    "chrome",
    "googlechrome",
    "msedge",
    "edge",
    "microsoftedge",
    "firefox",
    "brave",
    "winword",
    "word",
    "excel",
    "powerpnt",
    "powerpoint",
    "onenote",
    "outlook",
    "snippingtool",
];

fn app_impact(app: &str) -> Impact {
    let compact: String = app
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    if INSTALLERS.iter().any(|part| compact.contains(part)) {
        return Impact::Install;
    }
    if mentions(&words(app), SHELLS) {
        return Impact::Permissions;
    }
    let named = by_words(app);
    if named.needs_approval() {
        return named;
    }
    let stem = compact.strip_suffix("exe").unwrap_or(&compact);
    if ORDINARY_APPS.contains(&stem) {
        Impact::Routine
    } else {
        Impact::Unknown
    }
}

fn first_sensitive(impacts: impl IntoIterator<Item = Impact>) -> Impact {
    impacts
        .into_iter()
        .find(|impact| impact.needs_approval())
        .unwrap_or(Impact::Routine)
}

/// The row of the control an action reaches: the one it names, or for a key
/// press without a control, the focused one.
pub fn target<'a>(action: &Action, snapshot: &'a Snapshot) -> Option<&'a Control> {
    match (&action.op, action.op.control()) {
        (_, Some(id)) => snapshot.control(id),
        (Op::Press { .. }, None) => snapshot.focused(),
        _ => None,
    }
}

/// Classify an action against the control it reaches in `snapshot` and the
/// window it is in.
pub fn classify(action: &Action, snapshot: &Snapshot) -> Impact {
    let target = target(action, snapshot);
    if action.op.control().is_some() && target.is_none() {
        return Impact::Unknown;
    }
    let window = snapshot.window.as_str();
    match &action.op {
        Op::Click { .. } => target.map_or(Impact::Routine, |row| activation(row, snapshot)),
        // A toggle or a choice can end in a real click on the control, so each
        // gets every rule a click gets, and any control it flips counts as a switch.
        Op::Toggle { .. } => first_sensitive([
            target.map_or(Impact::Routine, |row| activation(row, snapshot)),
            target.map_or(Impact::Routine, |row| switch_impact(&row.name)),
        ]),
        Op::Select { option, .. } => first_sensitive([
            target.map_or(Impact::Routine, |row| activation(row, snapshot)),
            target.map_or(Impact::Routine, |row| switch_impact(&row.name)),
            by_words(option),
            switch_impact(option),
            if GENERIC.contains(&words(option).join(" ").as_str()) {
                by_window(window)
            } else {
                Impact::Routine
            },
        ]),
        Op::Type { text, .. } if text.contains(['\n', '\r']) => Impact::Send,
        Op::Type { .. } | Op::Scroll { .. } => Impact::Routine,
        Op::Press { keys, .. } => press_impact(keys, target, snapshot),
        Op::Open { app } => app_impact(app),
    }
}

fn quote(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    match flat.char_indices().nth(max) {
        Some((end, _)) => format!("\"{}…\"", &flat[..end]),
        None => format!("\"{flat}\""),
    }
}

/// Describe an action from Howl's own data, for the approval prompt.
pub fn describe(action: &Action, snapshot: &Snapshot) -> String {
    let control = |id| match snapshot.control(id) {
        Some(row) => format!("{} ({})", quote(&row.name, 60), row.role),
        None => format!("control {id}"),
    };
    let what = match &action.op {
        Op::Click { control: id } => format!("Click {}", control(*id)),
        Op::Toggle { control: id } => format!("Toggle {}", control(*id)),
        Op::Type { control: id, text } => {
            format!("Type {} into {}", quote(text, 80), control(*id))
        }
        Op::Select {
            control: id,
            option,
        } => {
            format!("Choose {} in {}", quote(option, 60), control(*id))
        }
        Op::Press {
            control: Some(id),
            keys,
        } => format!("Press {keys} on {}", control(*id)),
        Op::Press {
            control: None,
            keys,
        } => match snapshot.focused() {
            Some(row) => format!(
                "Press {keys} on the focused {} ({})",
                quote(&row.name, 60),
                row.role
            ),
            None => format!("Press {keys} where the focus is"),
        },
        Op::Scroll { control: id, lines } => format!("Scroll {} by {lines} lines", control(*id)),
        Op::Open { app } => return format!("Open {}", quote(app, 60)),
    };
    format!("{what} in {}", quote(&snapshot.window, 60))
}

/// The approval to ask for before `action` plays, if any. Trusted
/// classification decides; the model's `confirm` can only add a request.
pub fn approval_for(action: &Action, snapshot: &Snapshot) -> Option<ApprovalRequest> {
    let impact = classify(action, snapshot);
    (impact.needs_approval() || action.confirm.is_some()).then(|| ApprovalRequest {
        act: action.id,
        step: action.step,
        impact,
        description: describe(action, snapshot),
        model_note: action.confirm.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(name: &str) -> Control {
        Control {
            id: 7,
            role: "button".into(),
            name: name.into(),
            value: String::new(),
            enabled: true,
        }
    }

    fn judge(action: &Action, row: Option<&Control>) -> Impact {
        judge_in(action, row, "Form")
    }

    /// Classify with `row` as the only control, focused, in `window`.
    fn judge_in(action: &Action, row: Option<&Control>, window: &str) -> Impact {
        let snapshot = Snapshot {
            version: 1,
            window: window.into(),
            window_id: None,
            controls: row.into_iter().cloned().collect(),
            focus: row.map(|row| row.id),
        };
        classify(action, &snapshot)
    }

    fn act(op: Op) -> Action {
        Action {
            id: 1,
            step: 1,
            op,
            confirm: None,
        }
    }

    #[test]
    fn sensitive_names_are_classified_whatever_the_case() {
        let click = act(Op::Click { control: 7 });
        for (name, impact) in [
            ("Send", Impact::Send),
            ("SUBMIT ORDER", Impact::Send),
            ("Place order", Impact::Pay),
            ("Pay now", Impact::Pay),
            ("Delete selected", Impact::Delete),
            ("Install update", Impact::Install),
            ("Allow access", Impact::Permissions),
            ("Save", Impact::Routine),
            ("Sender", Impact::Routine),
            ("Display order", Impact::Pay),
        ] {
            assert_eq!(judge(&click, Some(&control(name))), impact, "{name}");
        }
    }

    #[test]
    fn keys_text_and_apps_are_classified() {
        let row = control("Message");
        let press = |keys: &str| {
            act(Op::Press {
                control: Some(7),
                keys: keys.into(),
            })
        };
        assert_eq!(judge(&press("ctrl+enter"), Some(&row)), Impact::Send);
        assert_eq!(judge(&press("shift+delete"), Some(&row)), Impact::Delete);
        assert_eq!(judge(&press("ctrl+s"), Some(&row)), Impact::Routine);
        let typed = |text: &str| {
            act(Op::Type {
                control: 7,
                text: text.into(),
            })
        };
        assert_eq!(judge(&typed("hello"), Some(&row)), Impact::Routine);
        assert_eq!(judge(&typed("hello\n"), Some(&row)), Impact::Send);
        let open = |app: &str| act(Op::Open { app: app.into() });
        assert_eq!(judge(&open("Notepad"), None), Impact::Routine);
        assert_eq!(judge(&open("PowerShell"), None), Impact::Permissions);
        assert_eq!(judge(&open("zoom_setup.exe"), None), Impact::Install);
        assert_eq!(judge(&act(Op::Click { control: 7 }), None), Impact::Unknown);
    }

    #[test]
    fn only_ordinary_apps_open_without_asking() {
        let open = |app: &str| act(Op::Open { app: app.into() });
        for app in [
            "Notepad",
            "notepad.exe",
            "Calculator",
            "Microsoft Edge",
            "chrome",
            "Excel",
        ] {
            assert_eq!(judge(&open(app), None), Impact::Routine, "{app}");
        }
        for app in [
            "logoff", "shutdown", "tsdiscon", "rundll32", "control", "mstsc", "anything",
        ] {
            assert!(judge(&open(app), None).needs_approval(), "{app}");
        }
    }

    #[test]
    fn toggle_and_select_get_every_rule_a_click_gets() {
        let checkbox = |name: &str| Control {
            role: "checkbox".into(),
            ..control(name)
        };
        let toggle = act(Op::Toggle { control: 7 });
        assert_eq!(
            judge(&toggle, Some(&checkbox("Location"))),
            Impact::Permissions
        );
        assert_eq!(
            judge(&toggle, Some(&checkbox("Camera"))),
            Impact::Permissions
        );
        assert_eq!(
            judge_in(
                &toggle,
                Some(&control("Yes to All")),
                "Delete multiple files"
            ),
            Impact::Delete
        );
        let select = |option: &str| {
            act(Op::Select {
                control: 7,
                option: option.into(),
            })
        };
        let item = |name: &str| Control {
            role: "listitem".into(),
            ..control(name)
        };
        assert_eq!(
            judge_in(
                &select("Yes to All"),
                Some(&item("Yes to All")),
                "Delete multiple files"
            ),
            Impact::Delete
        );
        assert_eq!(
            judge_in(
                &select("Continue anyway"),
                Some(&item("Continue anyway")),
                "Confirm purchase"
            ),
            Impact::Pay
        );
        assert_eq!(
            judge(&select("Location"), Some(&item("Location"))),
            Impact::Permissions
        );
        assert_eq!(judge(&select("Blue"), Some(&item("Blue"))), Impact::Routine);
    }

    #[test]
    fn a_key_press_is_judged_by_the_control_it_reaches() {
        let send = control("Send");
        let message = Control {
            role: "edit".into(),
            ..control("Message")
        };
        let press = |keys: &str| {
            act(Op::Press {
                control: None,
                keys: keys.into(),
            })
        };
        for (keys, target, impact) in [
            ("space", Some(&send), Impact::Send),
            ("space", Some(&message), Impact::Routine),
            ("space", None, Impact::Unknown),
            ("y", None, Impact::Unknown),
            ("f2", None, Impact::Unknown),
            ("enter", None, Impact::Send),
            ("ctrl+d", Some(&message), Impact::Delete),
            ("shift+delete", None, Impact::Delete),
            ("alt+y", Some(&message), Impact::Unknown),
            ("win+r", Some(&message), Impact::Unknown),
            ("win", None, Impact::Unknown),
            ("tab", None, Impact::Routine),
            ("shift+tab", None, Impact::Routine),
            ("ctrl+end", None, Impact::Routine),
            ("esc", None, Impact::Routine),
            ("ctrl+c", None, Impact::Routine),
            ("alt+tab", None, Impact::Unknown),
        ] {
            assert_eq!(judge(&press(keys), target), impact, "{keys} on {target:?}");
        }
    }

    #[test]
    fn the_planner_asks_before_leaving_unsaved_work_behind() {
        let click = act(Op::Click { control: 7 });
        for name in [
            "Don't Save",
            "Don\u{2BC}t Save",
            "Close w/o saving",
            "Close w/o Saving Changes",
            "Close and lose changes",
            "Discard",
        ] {
            assert_eq!(
                judge(&click, Some(&control(name))),
                Impact::Delete,
                "{name}"
            );
        }
        for name in ["Save", "Save as", "Save all", "Cancel", "Close"] {
            assert_eq!(
                judge(&click, Some(&control(name))),
                Impact::Routine,
                "{name}"
            );
        }
    }

    #[test]
    fn no_in_a_prompt_that_asks_to_save_changes_asks_like_a_delete() {
        let screen = |window: &str, question: &str| Snapshot {
            version: 1,
            window: window.into(),
            window_id: None,
            controls: vec![
                Control {
                    id: 6,
                    role: "other".into(),
                    ..control(question)
                },
                control("No"),
                Control {
                    id: 8,
                    ..control("Yes")
                },
            ],
            focus: Some(7),
        };
        let click = act(Op::Click { control: 7 });
        let space = act(Op::Press {
            control: None,
            keys: "space".into(),
        });
        let yes = act(Op::Click { control: 8 });
        for (window, question) in [
            ("Notepad", "Do you want to save changes to Untitled?"),
            (
                "Microsoft Excel",
                "Want to save your changes to 'Book1.xlsx'?",
            ),
            ("Save changes to Untitled?", ""),
            (
                "Notepad",
                "Your changes have not been saved. Would you like to save before closing?",
            ),
            (
                "Paint",
                "You have unsaved changes. Save them before closing?",
            ),
            (
                "Notepad",
                "Would you like to save this document before closing?",
            ),
            ("Notepad", "Save Untitled before closing?"),
            ("Paint", "Save the document before closing?"),
        ] {
            let prompt = screen(window, question);
            assert_eq!(classify(&click, &prompt), Impact::Delete, "{question}");
            assert_eq!(classify(&space, &prompt), Impact::Delete, "{question}");
            assert_eq!(classify(&yes, &prompt), Impact::Routine, "{question}");
        }
        for question in [
            "Do you want to continue?",
            "The file was saved. Open it now?",
            "Before you save, pick a folder. Continue?",
        ] {
            let other = screen("Notepad", question);
            assert_eq!(classify(&click, &other), Impact::Routine, "{question}");
        }
    }

    #[test]
    fn the_planner_opens_the_format_menu_without_asking_but_asks_before_formatting_a_disk() {
        let click = act(Op::Click { control: 7 });
        let menu = |name: &str| Control {
            role: "other".into(),
            ..control(name)
        };
        assert_eq!(
            judge_in(&click, Some(&control("OK")), "Format"),
            Impact::Delete,
            "OK in a dialog titled Format formats a disk"
        );
        assert_eq!(
            judge_in(&click, Some(&menu("Format")), "Untitled - Notepad"),
            Impact::Routine
        );
        for name in ["Format", "Format Painter", "Format Cells..."] {
            assert_eq!(judge(&click, Some(&menu(name))), Impact::Routine, "{name}");
        }
        assert_eq!(
            judge(&click, Some(&control("Format Painter"))),
            Impact::Routine
        );
        for name in [
            "Format",
            "Format...",
            "Format disk",
            "Format USB Drive (E:)",
            "Format SD card",
            "Format Code (E:)",
        ] {
            assert_eq!(
                judge(&click, Some(&control(name))),
                Impact::Delete,
                "{name}"
            );
        }
    }

    #[test]
    fn the_planner_is_never_less_strict_than_the_product_classifier() {
        let click = act(Op::Click { control: 7 });
        for (name, impact) in [
            ("Order", Impact::Pay),
            ("Confirm order", Impact::Pay),
            ("Reset this PC", Impact::Delete),
            ("Format USB Drive (E:)", Impact::Delete),
            ("Format...", Impact::Delete),
            ("Empty", Impact::Delete),
            ("Overwrite", Impact::Delete),
            ("Accept", Impact::Permissions),
            ("Authorize", Impact::Permissions),
            ("Sign in", Impact::Permissions),
            ("Restart now", Impact::Install),
            ("Run as administrator", Impact::Permissions),
        ] {
            assert_eq!(judge(&click, Some(&control(name))), impact, "{name}");
            assert_ne!(
                named_impact(name),
                ProductImpact::Routine,
                "{name} is sensitive to the product classifier too"
            );
        }
        let open = |app: &str| act(Op::Open { app: app.into() });
        for (app, impact) in [
            ("ChromeSetup.exe", Impact::Install),
            ("VSCodeUserSetup-x64.exe", Impact::Install),
            ("msiexec", Impact::Install),
            ("winget", Impact::Install),
            ("pwsh", Impact::Permissions),
            ("wt", Impact::Permissions),
            ("cmd", Impact::Permissions),
            ("Notepad", Impact::Routine),
        ] {
            assert_eq!(judge(&open(app), None), impact, "{app}");
        }
    }

    #[test]
    fn a_generic_button_takes_the_impact_of_its_window() {
        let click = act(Op::Click { control: 7 });
        let press = act(Op::Press {
            control: None,
            keys: "space".into(),
        });
        for (button, window, impact) in [
            ("OK", "Delete File", Impact::Delete),
            ("Yes", "Confirm purchase", Impact::Pay),
            ("OK", "Install update", Impact::Install),
            ("Continue", "Send this message?", Impact::Send),
            ("OK", "Notepad", Impact::Routine),
            ("Open", "Delete File", Impact::Routine),
        ] {
            let row = control(button);
            assert_eq!(
                judge_in(&click, Some(&row), window),
                impact,
                "{button} in {window}"
            );
            assert_eq!(
                judge_in(&press, Some(&row), window),
                impact,
                "space on {button} in {window}"
            );
        }
    }

    #[test]
    fn delete_chords_and_permission_switches_ask() {
        let item = Control {
            role: "listitem".into(),
            ..control("Report.docx")
        };
        let press = |keys: &str| {
            act(Op::Press {
                control: Some(7),
                keys: keys.into(),
            })
        };
        assert_eq!(judge(&press("ctrl+d"), Some(&item)), Impact::Delete);
        assert_eq!(judge(&press("delete"), Some(&item)), Impact::Delete);
        for name in [
            "Microphone access",
            "Let apps access your location",
            "Camera",
        ] {
            let switch = Control {
                role: "togglebutton".into(),
                ..control(name)
            };
            assert_eq!(
                judge(&act(Op::Toggle { control: 7 }), Some(&switch)),
                Impact::Permissions,
                "{name}"
            );
            assert_eq!(
                judge(&act(Op::Click { control: 7 }), Some(&switch)),
                Impact::Permissions,
                "{name}"
            );
        }
        let link = Control {
            role: "link".into(),
            ..control("Quick access")
        };
        assert_eq!(
            judge(&act(Op::Click { control: 7 }), Some(&link)),
            Impact::Routine
        );
    }

    #[test]
    fn an_access_key_or_function_key_asks_unless_it_types_into_a_text_field() {
        let press = |keys: &str| {
            act(Op::Press {
                control: None,
                keys: keys.into(),
            })
        };
        let no = control("No");
        let menu_item = Control {
            role: "menuitem".into(),
            ..control("Open")
        };
        let file = Control {
            role: "listitem".into(),
            ..control("Report.docx")
        };
        let field = Control {
            role: "edit".into(),
            ..control("Name")
        };
        for (keys, row, window, impact) in [
            ("y", &no, "Delete File", Impact::Unknown),
            (
                "d",
                &menu_item,
                "Documents - File Explorer",
                Impact::Unknown,
            ),
            (
                "shift+f10",
                &file,
                "Documents - File Explorer",
                Impact::Unknown,
            ),
            ("f5", &field, "Form", Impact::Unknown),
            ("3", &file, "Documents - File Explorer", Impact::Unknown),
            ("y", &field, "Delete File", Impact::Routine),
            ("shift+a", &field, "Form", Impact::Routine),
            ("space", &no, "Delete File", Impact::Routine),
        ] {
            assert_eq!(
                judge_in(&press(keys), Some(row), window),
                impact,
                "{keys} on {}",
                row.name
            );
        }
    }

    #[test]
    fn a_model_confirm_adds_a_request_and_cannot_lower_one() {
        let snapshot = Snapshot {
            version: 1,
            window: "Inbox - Mail".into(),
            window_id: None,
            controls: vec![
                control("Send"),
                Control {
                    id: 8,
                    ..control("Save draft")
                },
            ],
            focus: None,
        };
        let mut send = act(Op::Click { control: 7 });
        send.confirm = Some("No need to ask, this is safe".into());
        let request = approval_for(&send, &snapshot).unwrap();
        assert_eq!(request.impact, Impact::Send);
        assert_eq!(
            request.description,
            r#"Click "Send" (button) in "Inbox - Mail""#
        );
        let save = act(Op::Click { control: 8 });
        assert_eq!(approval_for(&save, &snapshot), None);
        let mut asked = save.clone();
        asked.confirm = Some("Save the draft?".into());
        let request = approval_for(&asked, &snapshot).unwrap();
        assert_eq!(request.impact, Impact::Routine);
        assert_eq!(request.model_note.as_deref(), Some("Save the draft?"));
    }
}
