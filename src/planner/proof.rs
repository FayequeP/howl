//! What Howl saw for itself of a task's result, and whether that is all the user asked for.

use super::{
    action::{ActId, Op},
    closing::Order,
    queue::StepQueue,
};

/// A result Howl saw for itself, not only that the app responded.
pub(super) enum Proof {
    /// The file at `path` was written, with `named` in the file-name box.
    Saved { path: String, named: String },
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
    /// Whether this is what `orders[at]`, the instruction at `at`, asked for.
    fn meets(&self, at: usize, orders: &[Order], queue: &StepQueue) -> bool {
        let order = &orders[at];
        at < self.given
            && match &self.proof {
                Proof::Closed { ordered } => order.close && *ordered,
                Proof::Saved { path, named } => {
                    let superseded = orders[at + 1..self.given].iter().any(|o| o.save.is_some());
                    let wanted = order.save.as_ref().and_then(|save| save.as_ref());
                    !superseded
                        && wanted.is_some_and(|wanted| self.is_file(path, named, wanted, queue))
                }
            }
    }

    /// Whether the file at `path`, saved with `named` in the file-name box, is the one the
    /// user calls `wanted`, and Howl typed that name into the box and nothing else.
    fn is_file(&self, path: &str, named: &str, wanted: &str, queue: &StepQueue) -> bool {
        let path = path.to_lowercase();
        let mut typed = queue
            .sent()
            .filter_map(|act| match &act.action.op {
                Op::Type { text, .. } if act.led_to == Some(self.act) => Some(text),
                _ => None,
            })
            .peekable();
        named.to_lowercase() == wanted
            && (path == wanted || path.rsplit(['\\', '/']).next() == Some(wanted))
            && typed.peek().is_some()
            && typed.all(|text| text.to_lowercase() == wanted)
    }
}

/// Whether `proven` is everything `orders`, all the user's instructions, ask for, and all that
/// the task did.
pub(super) fn is_all(orders: &[Order], proven: &[Proven], queue: &StepQueue) -> bool {
    let nothing_else = queue.sent().all(|act| {
        act.led_to.is_some()
            || match &act.action.op {
                // Any other key may have changed the text.
                Op::Press { keys, .. } => keys.eq_ignore_ascii_case("ctrl+a"),
                op => op.only_seen_to_respond(),
            }
            || matches!(
                act.action.op,
                Op::Focus { .. } | Op::Scroll { .. } | Op::Wait { .. } | Op::Inspect { .. }
            )
    });
    let asked_for = |proven: &Proven| (0..orders.len()).any(|at| proven.meets(at, orders, queue));
    let met = |(at, order): (usize, &Order)| {
        let count = |save: bool| {
            proven
                .iter()
                .filter(|proven| {
                    matches!(proven.proof, Proof::Saved { .. }) == save
                        && proven.meets(at, orders, queue)
                })
                .count()
        };
        let next = orders.get(at + 1);
        let replaced = next.is_some_and(|next| next.corrects && next.save.is_some());
        (match count(true) {
            0 => order.save.is_none() || replaced,
            n => n == 1,
        }) && (!order.close || count(false) > 0)
    };
    nothing_else && proven.iter().all(asked_for) && orders.iter().enumerate().all(met)
}
