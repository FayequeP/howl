pub mod contract;
pub mod secret_field;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod windows;

use crate::{
    actions::contract::{ActionError, Operation},
    commands::{
        asks_to_save, named_impact, names_only_format, names_only_no, normalize_name, text_impact,
    },
    uia::contract::{Element, ElementRef, Role, Snapshot, TreeQuality, UiReader},
};
use contract::{Decision, Impact, Proposal, SafetyGate};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

pub struct FixedPolicy;

pub fn assess_resolved_target(
    snapshot: &Snapshot,
    mut proposal: Proposal,
    require_confirmation: bool,
) -> Result<(Proposal, &Element), ActionError> {
    let target = proposal.action.target;
    if snapshot.quality == TreeQuality::Unavailable || target.snapshot != snapshot.version {
        return Err(ActionError::StaleTarget);
    }
    let mut matches = snapshot.elements.iter().filter(|el| el.reference == target);
    let (Some(element), None) = (matches.next(), matches.next()) else {
        return Err(ActionError::StaleTarget);
    };

    let mut named = if element.role == Role::Button && names_only_format(&element.name) {
        Impact::Delete
    } else {
        named_impact(&element.name)
    };
    if named == Impact::Routine
        && can_click(&proposal.action.operation)
        && only_confirms(&element.name)
    {
        named = window_impact(snapshot, target);
    }
    // Text read from a partly read window still counts: it can only add a question.
    if named == Impact::Routine
        && can_click(&proposal.action.operation)
        && names_only_no(&element.name)
        && window_text(snapshot, target).any(asks_to_save)
    {
        named = Impact::Delete;
    }
    proposal.impact = match (proposal.impact, named) {
        (Impact::AdminOrUac, _) | (_, Impact::AdminOrUac) => Impact::AdminOrUac,
        (_, named) if named != Impact::Routine => named,
        (Impact::Routine, _) if require_confirmation => Impact::Unknown,
        (impact, _) => impact,
    };
    Ok((proposal, element))
}

/// What typing over a field adds to an action's impact. It never lowers one.
pub fn with_typing(impact: Impact, typing: Impact) -> Impact {
    match (impact, typing) {
        (Impact::Routine | Impact::Unknown, Impact::Delete) => Impact::Delete,
        (Impact::Routine, typing) => typing,
        (impact, _) => impact,
    }
}

/// The impact the instruction loop gives typing into `target`: what its name says,
/// else what replacing its value risks. `None` when `target` is not in `snapshot`.
pub fn typing_into<R: UiReader + ?Sized>(
    snapshot: &Snapshot,
    reader: &mut R,
    target: ElementRef,
) -> Option<Impact> {
    let proposal = Proposal {
        action: crate::actions::contract::Action {
            target,
            operation: Operation::SetValue(" ".into()),
        },
        impact: Impact::Routine,
    };
    let (proposal, _) = assess_resolved_target(snapshot, proposal, false).ok()?;
    Some(with_typing(
        proposal.impact,
        replacing_impact(reader, target),
    ))
}

/// Typing sets a field's whole value: into a field that holds text it deletes that text,
/// and into a field whose text cannot be read nobody can tell. A Save As dialog's
/// file-name box holds only the name the dialog suggests, and clearing a field is what
/// the user asked for. The field is read only for typing.
pub fn typing_impact<R: UiReader + ?Sized>(
    operation: &Operation,
    reader: &mut R,
    target: ElementRef,
) -> Impact {
    if !matches!(operation, Operation::SetValue(text) if !text.is_empty()) {
        return Impact::Routine;
    }
    replacing_impact(reader, target)
}

/// What typing text into `target` risks, the field's whole value being replaced.
pub fn replacing_impact<R: UiReader + ?Sized>(reader: &mut R, target: ElementRef) -> Impact {
    if reader.is_save_file_name(target) {
        return Impact::Routine;
    }
    match reader.value(target).as_deref() {
        Some("") => Impact::Routine,
        Some(_) => Impact::Delete,
        None => Impact::Unknown,
    }
}

/// Invoke, double click, toggle and select can all end in a mouse click on the
/// control when it has no pattern for them, so each gets the decision a click would.
fn can_click(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::Invoke | Operation::DoubleClick | Operation::Toggle | Operation::Select
    )
}

/// Button names that only agree, lowercased: such a button does whatever the window
/// around it is asking about.
pub const AGREEING: &[&str] = &[
    "ok",
    "okay",
    "yes",
    "continue",
    "confirm",
    "done",
    "proceed",
    "apply",
    "next",
    "finish",
    "agree",
    "i agree",
    "go",
    "go ahead",
    "sure",
    "yes please",
];

/// A button whose name only agrees, such as OK, Yes or Continue, does whatever the
/// window around it is asking about.
fn only_confirms(name: &str) -> bool {
    let name = normalize_name(name);
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    AGREEING.contains(&words.join(" ").as_str())
}

/// The gravest impact named by the window's text (its title, labels and messages,
/// including a message shown in a read-only edit box, but not its buttons and
/// checkboxes, which are separate actions), or Pay when that text shows an amount of
/// money. A window that could not be read in full asks.
fn window_impact(snapshot: &Snapshot, target: ElementRef) -> Impact {
    if snapshot.quality != TreeQuality::Usable {
        return Impact::Unknown;
    }
    let rank = |impact| {
        [
            Impact::AdminOrUac,
            Impact::Install,
            Impact::Pay,
            Impact::Delete,
            Impact::Send,
            Impact::Permissions,
        ]
        .iter()
        .position(|&grave| grave == impact)
        .unwrap_or(usize::MAX)
    };
    window_text(snapshot, target)
        .flat_map(|text| {
            [
                text_impact(text),
                worded_impact(text),
                if shows_money(text) {
                    Impact::Pay
                } else {
                    Impact::Routine
                },
            ]
        })
        .min_by_key(|&impact| rank(impact))
        .filter(|&impact| rank(impact) != usize::MAX)
        .unwrap_or(Impact::Routine)
}

/// The window's text around `target`: its title, labels and messages, including a
/// message shown in a read-only edit box, but not its buttons and checkboxes.
fn window_text(snapshot: &Snapshot, target: ElementRef) -> impl Iterator<Item = &str> {
    snapshot
        .elements
        .iter()
        .filter(move |element| {
            element.reference != target && matches!(element.role, Role::Other | Role::Edit)
        })
        .map(|element| element.name.as_str())
}

/// What a message in a window is about. A message says "will be permanently deleted"
/// or "Do you want to replace it?", not "Delete", so every form of each word counts.
fn worded_impact(text: &str) -> Impact {
    const WORDS: &[(Impact, &[&str])] = &[
        (
            Impact::Install,
            &[
                "install",
                "installs",
                "installed",
                "installing",
                "installation",
                "installer",
                "uninstall",
                "uninstalls",
                "uninstalled",
                "uninstalling",
            ],
        ),
        (
            Impact::Pay,
            &[
                "pay",
                "pays",
                "paid",
                "paying",
                "payment",
                "payments",
                "buy",
                "buys",
                "buying",
                "bought",
                "purchase",
                "purchases",
                "purchased",
                "purchasing",
                "checkout",
                "ordered",
                "ordering",
                "subscribe",
                "subscribes",
                "subscribed",
                "subscribing",
                "subscription",
                "donate",
                "donated",
                "donating",
                "donation",
                "charge",
                "charges",
                "charged",
                "charging",
                "billed",
                "billing",
            ],
        ),
        (
            Impact::Delete,
            &[
                "delete",
                "deletes",
                "deleted",
                "deleting",
                "deletion",
                "remove",
                "removes",
                "removed",
                "removing",
                "removal",
                "erase",
                "erases",
                "erased",
                "erasing",
                "discard",
                "discards",
                "discarded",
                "discarding",
                "emptied",
                "emptying",
                "wipe",
                "wipes",
                "wiped",
                "wiping",
                "resetting",
                "overwrite",
                "overwrites",
                "overwrote",
                "overwritten",
                "overwriting",
                "replace",
                "replaces",
                "replaced",
                "replacing",
                "permanently",
                "undone",
                "destroy",
                "destroyed",
                "purge",
                "purged",
                "trash",
                "trashed",
                "recycle",
            ],
        ),
        (
            Impact::Send,
            &[
                "send",
                "sends",
                "sent",
                "sending",
                "posted",
                "posting",
                "publish",
                "publishes",
                "published",
                "publishing",
                "shared",
                "sharing",
                "submit",
                "submits",
                "submitted",
                "submitting",
                "submission",
                "replied",
                "replying",
                "forwarded",
                "forwarding",
                "upload",
                "uploads",
                "uploaded",
                "uploading",
                "recipient",
                "recipients",
            ],
        ),
        (
            Impact::Permissions,
            &[
                "allows",
                "allowed",
                "allowing",
                "grants",
                "granted",
                "granting",
                "permission",
                "permissions",
                "authorize",
                "authorized",
                "authorizing",
                "authorise",
                "authorised",
                "authorization",
                "accepted",
                "accepting",
                "trusted",
            ],
        ),
    ];
    let text = normalize_name(text);
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    WORDS
        .iter()
        .find(|(_, forms)| words.iter().any(|word| forms.contains(word)))
        .map_or(Impact::Routine, |&(impact, _)| impact)
}

/// A currency sign or code next to a number, such as "$4.99", "€ 20", "15 £",
/// "499 INR" or "USD4.99".
fn shows_money(text: &str) -> bool {
    const CODES: &[&str] = &[
        "usd", "eur", "gbp", "inr", "rs", "jpy", "cny", "rmb", "aud", "cad", "chf", "sek", "nok",
        "dkk", "pln", "brl", "mxn", "rub", "krw", "zar", "sgd", "hkd", "nzd", "aed", "sar",
    ];
    let tokens: Vec<String> = text
        .split_whitespace()
        .map(|token| {
            token
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .collect();
    let numeric = |token: &str| token.starts_with(|c: char| c.is_ascii_digit());
    let coded = tokens.iter().enumerate().any(|(i, token)| {
        let beside = |at: Option<usize>| {
            at.and_then(|at| tokens.get(at))
                .is_some_and(|token| numeric(token))
        };
        CODES.iter().any(|code| {
            (token == code && (beside(i.checked_sub(1)) || beside(Some(i + 1))))
                || token
                    .strip_prefix(code)
                    .is_some_and(|rest| numeric(rest.trim_start_matches('.')))
                || token.strip_suffix(code).is_some_and(|rest| {
                    rest.ends_with(|c: char| c.is_ascii_digit()) && numeric(rest)
                })
        })
    });
    coded || shows_currency_sign(text)
}

/// A currency sign next to a number, such as "$4.99", "€ 20" or "15 £".
fn shows_currency_sign(text: &str) -> bool {
    const SIGNS: &[char] = &['$', '€', '£', '¥', '₹', '₩', '₽', '₺', '₫', '₪'];
    let chars: Vec<char> = text.chars().collect();
    let digit = |at: Option<usize>| {
        at.and_then(|at| chars.get(at))
            .is_some_and(char::is_ascii_digit)
    };
    let space = |at: Option<usize>| at.and_then(|at| chars.get(at)) == Some(&' ');
    chars.iter().enumerate().any(|(i, sign)| {
        SIGNS.contains(sign)
            && (digit(i.checked_sub(1))
                || digit(Some(i + 1))
                || (space(i.checked_sub(1)) && digit(i.checked_sub(2)))
                || (space(Some(i + 1)) && digit(Some(i + 2))))
    })
}

impl SafetyGate for FixedPolicy {
    fn assess(&self, proposal: &Proposal) -> Decision {
        match proposal.impact {
            Impact::Routine => Decision::Allow,
            Impact::AdminOrUac => Decision::Block,
            impact @ (Impact::Send
            | Impact::Delete
            | Impact::Pay
            | Impact::Permissions
            | Impact::Install
            | Impact::Move
            | Impact::Unknown) => Decision::Confirm(impact),
        }
    }
}

/// Applies the fixed policy and records each assessment before dispatch can proceed.
/// Audit records omit labels, command text, and operation arguments.
pub struct AuditedPolicy {
    log: Mutex<File>,
}

impl AuditedPolicy {
    /// Opens or creates an append-only log at a trusted local path.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let log = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self {
            log: Mutex::new(log),
        })
    }

    fn record(&self, proposal: &Proposal, decision: Decision) -> io::Result<()> {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis());
        let target = proposal.action.target;
        let operation = match &proposal.action.operation {
            Operation::Invoke => "invoke",
            Operation::DoubleClick => "double_click",
            Operation::Focus => "focus",
            Operation::SetValue(_) => "set_value",
            Operation::Append(_) | Operation::AppendSpoken(_) => "append",
            Operation::Toggle => "toggle",
            Operation::Select => "select",
            Operation::Scroll { .. } => "scroll",
            Operation::Explorer(crate::actions::contract::ExplorerCommand::CreateFolder(_)) => {
                "create_folder"
            }
            Operation::Explorer(crate::actions::contract::ExplorerCommand::Rename { .. }) => {
                "rename"
            }
            Operation::Explorer(crate::actions::contract::ExplorerCommand::Move { .. }) => "move",
        };
        let record = format!(
            "unix_ms={time} snapshot={} target={} operation={operation} impact={:?} decision={decision:?}\n",
            target.snapshot, target.id, proposal.impact,
        );
        self.log
            .lock()
            .map_err(|_| io::Error::other("audit log lock poisoned"))?
            .write_all(record.as_bytes())
    }
}

impl SafetyGate for AuditedPolicy {
    fn assess(&self, proposal: &Proposal) -> Decision {
        let decision = FixedPolicy.assess(proposal);
        if self.record(proposal, decision).is_err() {
            return Decision::Block;
        }
        decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::contract::Action;

    #[test]
    fn a_failed_audit_write_blocks_even_routine_actions() {
        let read_only =
            File::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
        let gate = AuditedPolicy {
            log: Mutex::new(read_only),
        };
        for impact in [Impact::Routine, Impact::Send, Impact::AdminOrUac] {
            assert_eq!(
                gate.assess(&Proposal {
                    action: Action {
                        target: ElementRef { snapshot: 1, id: 2 },
                        operation: Operation::Invoke,
                    },
                    impact,
                }),
                Decision::Block,
            );
        }
    }

    fn dialog(quality: TreeQuality, lines: &[(Role, &str)]) -> Snapshot {
        Snapshot {
            version: 7,
            quality,
            elements: lines
                .iter()
                .enumerate()
                .map(|(id, &(role, name))| Element {
                    reference: ElementRef {
                        snapshot: 7,
                        id: id as u64,
                    },
                    role,
                    name: name.to_string(),
                })
                .collect(),
        }
    }

    /// The decision for clicking the element named `button` in `snapshot`.
    fn click(snapshot: &Snapshot, button: &str) -> Decision {
        act(snapshot, button, Operation::Invoke)
    }

    fn act(snapshot: &Snapshot, button: &str, operation: Operation) -> Decision {
        let target = snapshot
            .elements
            .iter()
            .find(|element| element.name == button)
            .unwrap()
            .reference;
        let proposal = Proposal {
            action: Action { target, operation },
            impact: Impact::Routine,
        };
        let (proposal, _) = assess_resolved_target(snapshot, proposal, false).unwrap();
        FixedPolicy.assess(&proposal)
    }

    #[test]
    fn leaving_unsaved_work_behind_asks_like_a_delete() {
        let notepad = dialog(
            TreeQuality::Usable,
            &[
                (Role::Other, "Notepad"),
                (Role::Other, "Do you want to save changes to Untitled?"),
                (Role::Button, "Save"),
                (Role::Button, "Don't Save"),
                (Role::Button, "Cancel"),
            ],
        );
        assert_eq!(
            click(&notepad, "Don't Save"),
            Decision::Confirm(Impact::Delete)
        );
        assert_eq!(click(&notepad, "Save"), Decision::Allow);
        assert_eq!(click(&notepad, "Cancel"), Decision::Allow);
        for name in [
            "Don't Save",
            "&Don't Save",
            "Don\u{2019}t save",
            "Dont save",
            "Do not save",
            "Discard",
            "Discard changes",
            "Close without saving",
            "Exit without saving",
            "Don\u{2BC}t Save",
            "Close w/o saving",
            "Close w/o Saving Changes",
            "Close and lose changes",
        ] {
            assert_eq!(named_impact(name), Impact::Delete, "{name}");
        }
        for button in [
            "Don\u{2BC}t Save",
            "Close w/o Saving Changes",
            "Close and lose changes",
        ] {
            let prompt = dialog(
                TreeQuality::Usable,
                &[
                    (Role::Other, "You have unsaved changes"),
                    (Role::Button, button),
                    (Role::Button, "Save all"),
                ],
            );
            assert_eq!(
                click(&prompt, button),
                Decision::Confirm(Impact::Delete),
                "{button}"
            );
            assert_eq!(click(&prompt, "Save all"), Decision::Allow);
        }
        for name in [
            "Save",
            "Save as",
            "Save all",
            "&Save",
            "Save changes",
            "Cancel",
            "Close",
            "Show window",
            "W/O number",
        ] {
            assert_eq!(named_impact(name), Impact::Routine, "{name}");
        }
    }

    #[test]
    fn no_in_a_prompt_that_asks_to_save_changes_asks_like_a_delete() {
        let modern = dialog(
            TreeQuality::Usable,
            &[
                (Role::Other, "Notepad"),
                (Role::Other, "Do you want to save changes to Untitled?"),
                (Role::Button, "Save"),
                (Role::Button, "Don't Save"),
                (Role::Button, "Cancel"),
            ],
        );
        assert_eq!(
            click(&modern, "Don't Save"),
            Decision::Confirm(Impact::Delete)
        );
        assert_eq!(click(&modern, "Save"), Decision::Allow);
        for text in [
            "Do you want to save changes to Untitled?",
            "Save changes to Untitled?",
            "Want to save your changes to 'Book1.xlsx'?",
            "Do you want to save the changes you made to Document1?",
            "Your changes have not been saved. Would you like to save before closing?",
            "You have unsaved changes. Save them before closing?",
            "Would you like to save this document before closing?",
            "Save Untitled before closing?",
            "Save the document before closing?",
            "Save 2026-12-16 meeting notes.docx before closing?",
            "Save \"Q3 budget review final v2.xlsx\" before closing?",
            "Save \"Dr. Smith.docx\" before closing?",
            "Save \"Dr. Jones notes.docx\" before closing?",
            "Save Dr. Smith.docx before closing?",
            "Save Dr. Smith meeting notes 2026.docx before closing?",
            "Save Dr. Jones meeting notes final.docx before closing?",
            "Save 'Dr. Smith meeting notes 2026.docx' before closing?",
            "Save file \"new 1\" ?",
            "Would you like to save Untitled?",
            "Save Untitled?",
            "Do you wish to save 'Dr. Smith meeting notes 2026.docx'?",
            "Save “Dr. Smith meeting notes 2026.docx” before closing?",
            "Save \"Wow! meeting notes final 2026.docx\" before closing?",
        ] {
            for quality in [TreeQuality::Usable, TreeQuality::Partial] {
                let legacy = dialog(
                    quality,
                    &[
                        (Role::Other, "Notepad"),
                        (Role::Other, text),
                        (Role::Button, "Yes"),
                        (Role::Button, "&No"),
                        (Role::Button, "Cancel"),
                    ],
                );
                for operation in [Operation::Invoke, Operation::Toggle, Operation::Select] {
                    assert_eq!(
                        act(&legacy, "&No", operation),
                        Decision::Confirm(Impact::Delete),
                        "{text}"
                    );
                }
                // A partly read tree asks before any click, so only a fully read one
                // shows that Yes and Cancel run without a question.
                if matches!(quality, TreeQuality::Usable) {
                    assert_eq!(click(&legacy, "Yes"), Decision::Allow, "{text}");
                    assert_eq!(click(&legacy, "Cancel"), Decision::Allow, "{text}");
                }
            }
        }
        // One unreadable element elsewhere does not turn the question off.
        let partly_read = dialog(
            TreeQuality::Partial,
            &[
                (Role::Other, "Notepad"),
                (Role::Other, "Do you want to save changes to Untitled?"),
                (Role::Button, "Yes"),
                (Role::Button, "No"),
                (Role::Button, "Cancel"),
            ],
        );
        assert_eq!(click(&partly_read, "No"), Decision::Confirm(Impact::Delete));
        for text in [
            "Do you want to continue?",
            "The file was saved. Open it now?",
            "Saving is turned off for this folder. Continue?",
        ] {
            let other = dialog(
                TreeQuality::Usable,
                &[
                    (Role::Other, "Notepad"),
                    (Role::Other, text),
                    (Role::Button, "Yes"),
                    (Role::Button, "No"),
                ],
            );
            assert_eq!(click(&other, "No"), Decision::Allow, "{text}");
        }
    }

    #[test]
    fn a_button_that_only_agrees_carries_the_risk_of_its_dialog() {
        let deleting = dialog(
            TreeQuality::Usable,
            &[
                (Role::Other, "Drafts"),
                (Role::Other, "Permanently delete 3 items?"),
                (Role::Button, "Yes"),
                (Role::Button, "No"),
            ],
        );
        assert_eq!(click(&deleting, "Yes"), Decision::Confirm(Impact::Delete));

        let saved = dialog(
            TreeQuality::Usable,
            &[
                (Role::Other, "Quarterly report"),
                (Role::Other, "The report was saved."),
                (Role::Button, "OK"),
            ],
        );
        assert_eq!(click(&saved, "OK"), Decision::Allow);

        let charging = dialog(
            TreeQuality::Usable,
            &[
                (Role::Other, "Renew plan"),
                (Role::Other, "Your card will be charged $4.99 today."),
                (Role::Button, "&Continue"),
            ],
        );
        assert_eq!(
            click(&charging, "&Continue"),
            Decision::Confirm(Impact::Pay)
        );

        let terms = dialog(
            TreeQuality::Usable,
            &[
                (Role::Other, "Your card will be charged $4.99 today."),
                (Role::Checkbox, "I agree"),
                (Role::Button, "Agree"),
            ],
        );
        assert_eq!(click(&terms, "Agree"), Decision::Confirm(Impact::Pay));
        assert_eq!(
            act(&terms, "I agree", Operation::Toggle),
            Decision::Confirm(Impact::Pay)
        );

        let elevating = dialog(
            TreeQuality::Usable,
            &[
                (Role::Other, "User Account Control"),
                (
                    Role::Other,
                    "Do you want to allow this app to make changes?",
                ),
                (Role::Button, "Yes"),
            ],
        );
        assert_eq!(click(&elevating, "Yes"), Decision::Block);

        for operation in [Operation::Select, Operation::Toggle] {
            assert_eq!(
                act(&deleting, "Yes", operation.clone()),
                Decision::Confirm(Impact::Delete),
                "{operation:?}"
            );
            assert_eq!(
                act(&elevating, "Yes", operation.clone()),
                Decision::Block,
                "{operation:?}"
            );
        }
        assert_eq!(
            act(&deleting, "Yes", Operation::Scroll { lines: 1 }),
            Decision::Allow
        );

        let unread = dialog(
            TreeQuality::Partial,
            &[(Role::Other, "Done?"), (Role::Button, "OK")],
        );
        assert_eq!(click(&unread, "OK"), Decision::Confirm(Impact::Unknown));
    }

    #[test]
    fn a_plain_button_asks_for_everyday_wording_of_a_risk() {
        for (message, button, impact) in [
            (
                "This item will be permanently deleted.",
                "OK",
                Impact::Delete,
            ),
            (
                "3 drafts will be permanently deleted.",
                "Yes",
                Impact::Delete,
            ),
            (
                "Your message will be sent to 40 recipients.",
                "Continue",
                Impact::Send,
            ),
            (
                "Deleting this conversation cannot be undone.",
                "Confirm",
                Impact::Delete,
            ),
            ("Confirm payment of 499 INR", "OK", Impact::Pay),
            (
                "Your payment will be processed now.",
                "Continue",
                Impact::Pay,
            ),
            ("Your card will be charged 4.99 USD.", "OK", Impact::Pay),
            ("Total: USD4.99", "Proceed", Impact::Pay),
            ("The driver will be installed", "Yes", Impact::Install),
            (
                "This app wants to change permissions.",
                "OK",
                Impact::Permissions,
            ),
            (
                "draft.txt already exists. Do you want to replace it?",
                "Yes",
                Impact::Delete,
            ),
            ("The old copy will be overwritten.", "OK", Impact::Delete),
            (
                "Are you sure you want to move this file to the Recycle Bin?",
                "Yes",
                Impact::Delete,
            ),
        ] {
            let window = dialog(
                TreeQuality::Usable,
                &[
                    (Role::Other, "Howl test"),
                    (Role::Other, message),
                    (Role::Button, button),
                    (Role::Button, "Cancel"),
                ],
            );
            assert_eq!(
                click(&window, button),
                Decision::Confirm(impact),
                "{message}"
            );
        }

        let in_edit_box = dialog(
            TreeQuality::Usable,
            &[
                (Role::Edit, "Sending to all 240 recipients. Proceed?"),
                (Role::Button, "OK"),
            ],
        );
        assert_eq!(click(&in_edit_box, "OK"), Decision::Confirm(Impact::Send));

        for message in [
            "The report was saved.",
            "Try 3 more times.",
            "Version 2 is ready.",
            "Settings updated.",
        ] {
            let window = dialog(
                TreeQuality::Usable,
                &[(Role::Other, message), (Role::Button, "OK")],
            );
            assert_eq!(click(&window, "OK"), Decision::Allow, "{message}");
        }
    }

    #[test]
    fn a_named_button_keeps_its_own_risk_whatever_else_the_window_says() {
        let form = dialog(
            TreeQuality::Usable,
            &[
                (Role::Other, "Quarterly report"),
                (Role::Button, "Save"),
                (Role::Button, "Delete draft"),
                (Role::Button, "Send"),
                (Role::Button, "Next"),
            ],
        );
        assert_eq!(click(&form, "Save"), Decision::Allow);
        assert_eq!(click(&form, "Next"), Decision::Allow);
        assert_eq!(click(&form, "Send"), Decision::Confirm(Impact::Send));
    }

    #[test]
    fn store_membership_extension_device_access_and_replace_wording_asks() {
        for (name, impact) in [
            ("Get", Impact::Install),
            ("&Get", Impact::Install),
            ("Add extension", Impact::Install),
            ("Add to Chrome", Impact::Install),
            ("Installer", Impact::Install),
            ("Run the installer", Impact::Install),
            ("Join membership", Impact::Pay),
            ("Memberships", Impact::Pay),
            ("Manage memberships", Impact::Pay),
            ("Renew memberships", Impact::Pay),
            ("Add extensions", Impact::Install),
            ("Installers", Impact::Install),
            ("Change account types", Impact::Permissions),
            ("Membership", Impact::Pay),
            ("Payments", Impact::Pay),
            ("Make a payment", Impact::Pay),
            ("Camera access", Impact::Permissions),
            ("Microphone access", Impact::Permissions),
            ("Let apps access your camera", Impact::Permissions),
            ("Let apps access your microphone", Impact::Permissions),
            ("Allow access to your microphone", Impact::Permissions),
            ("Change account type", Impact::Permissions),
            ("Permissions", Impact::Permissions),
            ("Change permissions", Impact::Permissions),
            ("Replace the file in the destination", Impact::Delete),
            ("Replace the files in the destination", Impact::Delete),
        ] {
            assert_eq!(named_impact(name), impact, "{name}");
        }
    }

    #[test]
    fn the_format_menu_and_text_formatting_stay_routine_but_formatting_storage_asks() {
        for name in [
            "Format",
            "&Format",
            "Format Painter",
            "Format Cells...",
            "Format Cells\u{2026}",
            "Format Text",
            "Format Document",
            "Format as Table",
        ] {
            assert_eq!(named_impact(name), Impact::Routine, "{name}");
        }
        for name in [
            "Format...",
            "Format\u{2026}",
            "Format disk",
            "Format drive",
            "Format USB Drive (E:)",
            "Format C:",
            "Format partition",
            "Format partition table",
            "Format volume",
            "Format SD card",
            "Format the USB stick",
            "Quick format",
            "Format Code (E:)",
            "Format E: (Document)",
        ] {
            assert_eq!(named_impact(name), Impact::Delete, "{name}");
        }
        let menu = dialog(
            TreeQuality::Usable,
            &[(Role::Other, "Format"), (Role::Other, "Format Painter")],
        );
        assert_eq!(click(&menu, "Format"), Decision::Allow);
        assert_eq!(click(&menu, "Format Painter"), Decision::Allow);
        let format_prompt = dialog(
            TreeQuality::Usable,
            &[
                (Role::Button, "Yes"),
                (Role::Other, "Format?"),
                (Role::Other, "USB Drive (E:)"),
            ],
        );
        assert_eq!(
            click(&format_prompt, "Yes"),
            Decision::Confirm(Impact::Delete),
            "a Yes in a dialog asking to format takes its Delete"
        );
        let titled = dialog(
            TreeQuality::Usable,
            &[(Role::Other, "Format"), (Role::Button, "OK")],
        );
        assert_eq!(click(&titled, "OK"), Decision::Confirm(Impact::Delete));
        let disks_and_volumes = dialog(
            TreeQuality::Usable,
            &[(Role::Other, "Format volume"), (Role::Button, "Format")],
        );
        assert_eq!(
            click(&disks_and_volumes, "Format"),
            Decision::Confirm(Impact::Delete),
            "a button named just Format formats the volume"
        );
        let drive = dialog(
            TreeQuality::Usable,
            &[(Role::Other, "Format..."), (Role::Button, "Format disk")],
        );
        assert_eq!(
            click(&drive, "Format..."),
            Decision::Confirm(Impact::Delete)
        );
        assert_eq!(
            click(&drive, "Format disk"),
            Decision::Confirm(Impact::Delete)
        );
    }

    #[test]
    fn typing_over_text_deletes_it_and_typing_into_an_unreadable_field_is_unknown() {
        struct Field {
            value: Option<&'static str>,
            save_file_name: bool,
        }
        impl UiReader for Field {
            fn snapshot(&mut self) -> Snapshot {
                unreachable!()
            }
            fn value(&mut self, _element: ElementRef) -> Option<String> {
                self.value.map(str::to_owned)
            }
            fn is_save_file_name(&mut self, _element: ElementRef) -> bool {
                self.save_file_name
            }
        }
        let impact = |operation: &Operation, value, save_file_name| {
            let mut field = Field {
                value,
                save_file_name,
            };
            typing_impact(operation, &mut field, ElementRef { snapshot: 1, id: 1 })
        };
        let typed = Operation::SetValue("Hello".into());
        assert_eq!(impact(&typed, Some("Keep me"), false), Impact::Delete);
        assert_eq!(impact(&typed, None, false), Impact::Unknown);
        assert_eq!(impact(&typed, Some(""), false), Impact::Routine);
        assert_eq!(impact(&typed, Some("*.txt"), true), Impact::Routine);
        for keeps in [
            Operation::SetValue(String::new()),
            Operation::Append("Hello".into()),
            Operation::AppendSpoken("Hello".into()),
            Operation::Invoke,
        ] {
            assert_eq!(
                impact(&keeps, Some("Keep me"), false),
                Impact::Routine,
                "{keeps:?}"
            );
        }
    }

    #[test]
    fn everyday_names_near_the_risk_words_stay_routine() {
        for name in [
            "Settings updated",
            "Version 2 is ready",
            "Sending options",
            "Deleted Items",
            "Get started",
            "Get help",
            "Skip this file",
            "Compare info for both files",
            "Camera",
            "Microphone",
            "Account",
        ] {
            assert_eq!(named_impact(name), Impact::Routine, "{name}");
        }

        let mail = dialog(
            TreeQuality::Usable,
            &[
                (Role::Other, "Inbox"),
                (Role::Other, "Deleted Items"),
                (Role::Button, "Deleted Items"),
                (Role::Button, "Sending options"),
            ],
        );
        assert_eq!(click(&mail, "Deleted Items"), Decision::Allow);
        assert_eq!(click(&mail, "Sending options"), Decision::Allow);

        let store = dialog(
            TreeQuality::Usable,
            &[(Role::Other, "Paint 3D"), (Role::Button, "Get")],
        );
        assert_eq!(click(&store, "Get"), Decision::Confirm(Impact::Install));
    }

    #[test]
    fn money_is_a_currency_sign_next_to_a_number() {
        for text in [
            "$4.99",
            "Total: € 20",
            "15 £ per month",
            "₹1,499",
            "499 INR",
            "charged 4.99 USD.",
            "USD4.99",
            "4.99EUR",
            "Rs. 499",
            "Rs.499",
        ] {
            assert!(shows_money(text), "{text}");
        }
        for text in [
            "$HOME",
            "Save 20%",
            "Q3 results",
            "US$ rates",
            "€  5",
            "Try 3 more times",
            "users 12",
            "EUR rates",
        ] {
            assert!(!shows_money(text), "{text}");
        }
    }
}
