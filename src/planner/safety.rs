use super::{
    action::{ActId, Action, Op, StepId},
    boundary::{Control, Snapshot},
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
    "regedit",
    "registry editor",
    "powershell",
    "cmd",
    "command prompt",
    "terminal",
    "gpedit",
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

fn by_words(text: &str) -> Impact {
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
fn press_impact(keys: &str, target: Option<&Control>) -> Impact {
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
    match target {
        None => Impact::Unknown,
        Some(row) if TEXT_ROLES.contains(&row.role.to_lowercase().as_str()) => Impact::Routine,
        Some(row) => by_words(&row.name),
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

/// Classify an action against the control it reaches, as `target` finds it.
pub fn classify(action: &Action, target: Option<&Control>) -> Impact {
    if action.op.control().is_some() && target.is_none() {
        return Impact::Unknown;
    }
    let name = target.map_or(Impact::Routine, |control| by_words(&control.name));
    match &action.op {
        Op::Click { .. } | Op::Toggle { .. } => name,
        Op::Select { option, .. } => first_sensitive([name, by_words(option)]),
        Op::Type { text, .. } if text.contains(['\n', '\r']) => Impact::Send,
        Op::Type { .. } | Op::Scroll { .. } => Impact::Routine,
        Op::Press { keys, .. } => press_impact(keys, target),
        Op::Open { app } => by_words(app),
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
    let impact = classify(action, target(action, snapshot));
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
            ("Display order", Impact::Routine),
        ] {
            assert_eq!(classify(&click, Some(&control(name))), impact, "{name}");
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
        assert_eq!(classify(&press("ctrl+enter"), Some(&row)), Impact::Send);
        assert_eq!(classify(&press("shift+delete"), Some(&row)), Impact::Delete);
        assert_eq!(classify(&press("ctrl+s"), Some(&row)), Impact::Routine);
        let typed = |text: &str| {
            act(Op::Type {
                control: 7,
                text: text.into(),
            })
        };
        assert_eq!(classify(&typed("hello"), Some(&row)), Impact::Routine);
        assert_eq!(classify(&typed("hello\n"), Some(&row)), Impact::Send);
        let open = |app: &str| act(Op::Open { app: app.into() });
        assert_eq!(classify(&open("Notepad"), None), Impact::Routine);
        assert_eq!(classify(&open("PowerShell"), None), Impact::Permissions);
        assert_eq!(classify(&open("zoom_setup.exe"), None), Impact::Install);
        assert_eq!(
            classify(&act(Op::Click { control: 7 }), None),
            Impact::Unknown
        );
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
            assert_eq!(
                classify(&press(keys), target),
                impact,
                "{keys} on {target:?}"
            );
        }
    }

    #[test]
    fn a_model_confirm_adds_a_request_and_cannot_lower_one() {
        let snapshot = Snapshot {
            version: 1,
            window: "Inbox - Mail".into(),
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
