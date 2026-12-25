//! The task planner core: a streamed model reply becomes a queue of steps,
//! and the queue runs with proof, holds, limits and trusted safety.
//!
//! Pure logic with no Windows dependency. The model, executor, observer,
//! approver, inbox and clock are traits in [`boundary`]; [`fakes`] scripts
//! each of them for tests. The reply format is specified in
//! docs/planner-reply-format.md.
//!
//! The design adapts ideas, not code, from open-skydive (Steelman Labs,
//! Apache-2.0) and Freefall (MIT); see the specification for details.

pub mod action;
pub mod boundary;
mod closing;
mod destination;
pub mod early;
pub mod fakes;
pub mod grammar;
pub mod notes;
pub mod prompt;
mod proof;
pub mod queue;
mod repeat;
pub mod reply;
pub mod runner;
pub mod safety;
pub mod suggestion;

pub use action::{ActId, Action, ControlId, Op, Point, Pointer, StepId};
pub use boundary::{
    Aim, AimEnd, Approval, Approver, Boundaries, Clock, Control, Evidence, Execution, Executor,
    Image, Inbox, Model, ModelError, ModelFailure, Observer, Prompt, Snapshot, SystemClock,
};
pub use queue::{ActState, Next, StepQueue, StepState};
pub use reply::{LineError, Record, ReplyParser, parse_reply};
pub use runner::{Limits, Outcome, Stuck, Task};
pub use safety::{ApprovalRequest, Impact};
