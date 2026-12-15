pub mod contract;

use crate::{
    actions::contract::{ActionError, Operation},
    commands::named_impact,
    uia::contract::{Element, Snapshot, TreeQuality},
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

    let named = named_impact(&element.name);
    proposal.impact = match (proposal.impact, named) {
        (Impact::AdminOrUac, _) | (_, Impact::AdminOrUac) => Impact::AdminOrUac,
        (_, named) if named != Impact::Routine => named,
        (Impact::Routine, _) if require_confirmation => Impact::Unknown,
        (impact, _) => impact,
    };
    Ok((proposal, element))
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
    use crate::{actions::contract::Action, uia::contract::ElementRef};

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
}
