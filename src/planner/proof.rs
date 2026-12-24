//! What Howl saw for itself of a task's result, and whether that is all the user asked for.

use super::{
    action::{ActId, Op},
    closing::Order,
    queue::StepQueue,
};

/// A result Howl saw for itself, not only that the app responded.
pub(super) enum Proof {
    /// This file was written, by its full path.
    Saved(String),
    /// The window is gone, and whether the user's words ordered that.
    Closed { ordered: bool },
}

pub(super) struct Proven {
    pub(super) act: ActId,
    /// How many instructions the user had given.
    pub(super) given: usize,
    pub(super) proof: Proof,
}

impl Proven {
    /// Whether this is what `order`, the instruction at `at`, asked for.
    fn meets(&self, at: usize, order: &Order, queue: &StepQueue) -> bool {
        at < self.given
            && match &self.proof {
                Proof::Closed { ordered } => order.close && *ordered,
                Proof::Saved(path) => {
                    let wanted = order.save.as_ref().and_then(|save| save.as_ref());
                    wanted.is_some_and(|wanted| self.is_file(path, wanted, queue))
                }
            }
    }

    /// Whether the file at `path` is the one the user calls `wanted`. One they gave without
    /// its folder is the one the dialog offered, not a folder the model typed.
    fn is_file(&self, path: &str, wanted: &str, queue: &StepQueue) -> bool {
        let folder = ['\\', '/'];
        let path = path.to_lowercase();
        path == wanted
            || path.rsplit(folder).next() == Some(wanted)
                && !queue.sent().any(|act| {
                    act.led_to == Some(self.act)
                        && matches!(&act.action.op, Op::Type { text, .. } if text.contains(folder))
                })
    }
}

/// Whether `proven` is everything `orders`, all the user's instructions, ask for, and all that
/// the task did.
pub(super) fn is_all(orders: &[Order], proven: &[Proven], queue: &StepQueue) -> bool {
    let nothing_else = queue.sent().all(|act| {
        act.led_to.is_some()
            || act.action.op.only_seen_to_respond()
            || matches!(
                act.action.op,
                Op::Focus { .. } | Op::Scroll { .. } | Op::Wait { .. } | Op::Inspect { .. }
            )
    });
    let asked_for = |proven: &Proven| {
        let mut orders = orders.iter().enumerate();
        orders.any(|(at, order)| proven.meets(at, order, queue))
    };
    let met = |(at, order): (usize, &Order)| {
        let met = |save: bool| {
            proven.iter().any(|proven| {
                matches!(proven.proof, Proof::Saved(_)) == save && proven.meets(at, order, queue)
            })
        };
        let replaced = || {
            let mut later = orders[at + 1..].iter();
            later.any(|later| later.corrects && later.save.is_some())
        };
        (order.save.is_none() || met(true) || replaced()) && (!order.close || met(false))
    };
    nothing_else && proven.iter().all(asked_for) && orders.iter().enumerate().all(met)
}
