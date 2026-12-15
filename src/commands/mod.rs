pub mod contract;

use crate::{
    actions::contract::{Action, Operation},
    safety::contract::{Impact, Proposal},
    uia::contract::{Role, Snapshot},
};
use contract::{CommandResolver, Resolution};

pub struct FixtureGrammar;

impl CommandResolver for FixtureGrammar {
    fn resolve(&self, command: &str, snapshot: &Snapshot) -> Resolution {
        if !command.trim().eq_ignore_ascii_case("click save") {
            return Resolution::Unmatched;
        }
        let mut matches = snapshot.elements.iter().filter(|element| {
            element.role == Role::Button && element.name.eq_ignore_ascii_case("save")
        });

        let Some(element) = matches.next() else {
            return Resolution::Unmatched;
        };
        if matches.next().is_some() {
            return Resolution::Ambiguous;
        }

        Resolution::Action(Proposal {
            action: Action {
                target: element.reference,
                operation: Operation::Invoke,
            },
            impact: Impact::Routine,
        })
    }
}
