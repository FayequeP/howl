pub mod contract;

use crate::{
    actions::contract::{ActionError, Operation},
    commands::{named_impact, normalize_name},
    uia::contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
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

    let mut named = named_impact(&element.name);
    if named == Impact::Routine
        && proposal.action.operation == Operation::Invoke
        && only_confirms(&element.name)
    {
        named = window_impact(snapshot, target);
    }
    proposal.impact = match (proposal.impact, named) {
        (Impact::AdminOrUac, _) | (_, Impact::AdminOrUac) => Impact::AdminOrUac,
        (_, named) if named != Impact::Routine => named,
        (Impact::Routine, _) if require_confirmation => Impact::Unknown,
        (impact, _) => impact,
    };
    Ok((proposal, element))
}

/// A button whose name only agrees, such as OK, Yes or Continue, does whatever the
/// window around it is asking about.
fn only_confirms(name: &str) -> bool {
    const AGREEING: &[&str] = &[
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
    let name = normalize_name(name);
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    AGREEING.contains(&words.join(" ").as_str())
}

/// The gravest impact named by the window's text (its title, labels and messages, not
/// its other controls, which are separate actions), or Pay when that text shows an
/// amount of money. A window that could not be read in full asks.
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
    snapshot
        .elements
        .iter()
        .filter(|element| element.reference != target && element.role == Role::Other)
        .flat_map(|element| {
            std::iter::once(named_impact(&element.name))
                .chain(shows_money(&element.name).then_some(Impact::Pay))
        })
        .min_by_key(|&impact| rank(impact))
        .filter(|&impact| rank(impact) != usize::MAX)
        .unwrap_or(Impact::Routine)
}

/// A currency sign next to a number, such as "$4.99", "€ 20" or "15 £".
fn shows_money(text: &str) -> bool {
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
        assert_eq!(act(&terms, "I agree", Operation::Toggle), Decision::Allow);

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

        let unread = dialog(
            TreeQuality::Partial,
            &[(Role::Other, "Done?"), (Role::Button, "OK")],
        );
        assert_eq!(click(&unread, "OK"), Decision::Confirm(Impact::Unknown));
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
    fn money_is_a_currency_sign_next_to_a_number() {
        for text in ["$4.99", "Total: € 20", "15 £ per month", "₹1,499"] {
            assert!(shows_money(text), "{text}");
        }
        for text in ["$HOME", "Save 20%", "Q3 results", "US$ rates", "€  5"] {
            assert!(!shows_money(text), "{text}");
        }
    }
}
