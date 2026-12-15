pub mod contract;

use contract::{Decision, Impact, Proposal, SafetyGate};

pub struct FixedPolicy;

impl SafetyGate for FixedPolicy {
    fn assess(&self, proposal: &Proposal) -> Decision {
        match proposal.impact {
            Impact::Routine => Decision::Allow,
            Impact::AdminOrUac => Decision::Block,
            impact => Decision::Confirm(impact),
        }
    }
}
