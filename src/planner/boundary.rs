use super::{
    super::vision::Area,
    action::{Action, ControlId, Point},
    safety::ApprovalRequest,
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::{Duration, Instant},
};

/// One row of the compact controls table the model plans from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Control {
    /// Stable for the same control for the whole task and never reused for
    /// another one; the observer maps it to the real element.
    pub id: ControlId,
    pub role: String,
    pub name: String,
    pub value: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Increases whenever the observer reads the screen again.
    pub version: u64,
    pub window: String,
    /// The window the table was read from, as the desk identifies it (a window
    /// handle), when known. Two windows with the same title stay apart.
    pub window_id: Option<u64>,
    pub controls: Vec<Control>,
    /// The control with keyboard focus, when the observer knows it and it is
    /// in `controls`. A key press without a control goes there.
    pub focus: Option<ControlId>,
}

impl Snapshot {
    pub fn control(&self, id: ControlId) -> Option<&Control> {
        self.controls.iter().find(|control| control.id == id)
    }

    /// The focused control's row, if known.
    pub fn focused(&self) -> Option<&Control> {
        self.focus.and_then(|id| self.control(id))
    }

    /// Identifies what is on screen, ignoring the version, so the repeat guard
    /// can tell an unchanged screen from a new one.
    pub fn fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.window.hash(&mut hasher);
        self.controls.hash(&mut hasher);
        self.focus.hash(&mut hasher);
        hasher.finish()
    }
}

/// A screenshot of the target window only, as a PNG file kept in memory.
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// It shows part of the window enlarged, not the whole window.
    pub zoomed: bool,
}

impl std::fmt::Debug for Image {
    /// The size only: a screenshot never reaches a log or a panic message.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{})", self.width, self.height)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub system: String,
    pub user: String,
    /// A screenshot sent with the user message. Only a model that
    /// [sees images](Model::sees_images) is ever given one.
    pub image: Option<Image>,
    /// GBNF that every reply to this prompt fits, with `control` narrowed to
    /// this turn's ids. A model that can constrain its output, such as a
    /// local llama.cpp server, should use it; others may ignore it, since the
    /// parser checks every line anyway.
    pub grammar: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelError(pub String);

impl ModelError {
    /// The reply to a request that was withheld before it was sent.
    pub fn not_sent() -> Self {
        Self("the request was not sent".into())
    }
}

/// A model that streams text. Nothing else about it is assumed: no tools, no
/// JSON mode, and the grammar in the prompt is optional to honour. Dropping
/// the stream cancels the reply.
pub trait Model {
    /// Whether the model takes a screenshot with a prompt: only a cloud model the user
    /// switched on, of a kind known to read images.
    fn sees_images(&self) -> bool {
        false
    }

    fn reply<'a>(
        &'a mut self,
        prompt: &Prompt,
    ) -> Box<dyn Iterator<Item = Result<String, ModelError>> + 'a>;

    /// Whether every reply fits the prompt's grammar, as a local llama.cpp server's
    /// does. Such a model is a small one: it is told to change the screen at most once
    /// per reply, while others may plan past a screen change.
    fn follows_grammar(&self) -> bool {
        false
    }

    /// [`Model::reply`], asking `may_send` immediately before the request leaves,
    /// after any preparation such as renewing a sign-in. When it answers no,
    /// nothing is sent and the reply is [`ModelError::not_sent`]. A model that
    /// prepares before sending asks after preparing.
    fn reply_if<'a>(
        &'a mut self,
        prompt: &Prompt,
        may_send: &mut dyn FnMut() -> bool,
    ) -> Box<dyn Iterator<Item = Result<String, ModelError>> + 'a> {
        if !may_send() {
            return Box::new(std::iter::once(Err(ModelError::not_sent())));
        }
        self.reply(prompt)
    }
}

/// The executor's own account of an attempt. `Performed` is a claim, not proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Execution {
    Performed,
    /// Nothing was sent, or nothing shows it was.
    Failed(String),
    /// Sent, but it did not finish, such as keys Windows took only part of or a drag
    /// that moved nothing.
    Unfinished(String),
}

pub trait Executor {
    /// `table` is the snapshot the action was checked against.
    fn execute(&mut self, action: &Action, table: &Snapshot) -> Execution;

    /// Called just before an action of plan step `number` (1-based) runs, after
    /// any approval, so the host can show progress. `steps` is the plan's length,
    /// or `None` while the model is still writing the plan. `goal` is the model's
    /// own words.
    fn progress(&mut self, _number: usize, _steps: Option<usize>, _goal: &str) {}

    /// Where the point action [`Executor::execute`] last ran was aimed, once the
    /// executor found it, whether or not it was then sent; taken, so asked once.
    fn aimed(&mut self) -> Option<Aim> {
        None
    }

    /// Whether the user corrected the task while the outlined action waited, so the
    /// action was not run: it stays queued for the model's next turn.
    fn corrected(&mut self) -> bool {
        false
    }
}

/// Where a point action was aimed, as the executor itself found it: the window and each
/// end, and once it had a visible effect, which earlier point actions' own pixels in
/// that window it changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Aim {
    pub window: Option<u64>,
    pub ends: Vec<AimEnd>,
    /// The ends of earlier point actions in the same window, as they were aimed, whose
    /// few pixels right around them this action changed.
    pub changed: Vec<Point>,
}

/// One end of a point action: the pixel of the window's client area, and the runtime
/// identity of the UI element there, when one was found, and whether that element is
/// itself a click target, not a container such as a canvas or pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AimEnd {
    pub at: Point,
    pub element: Option<Vec<i32>>,
    pub click_target: bool,
}

/// What the observer saw after an action. Only `Changed` counts as progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evidence {
    Changed(String),
    NoChange,
    Unknown,
}

pub trait Observer {
    fn snapshot(&mut self) -> Snapshot;
    /// A screenshot of the window for this turn's prompt, when the model needs one,
    /// such as for a window whose controls UI Automation cannot read. Asked only for a
    /// model that sees images, once per turn, right after that turn's snapshot.
    fn look(&mut self) -> Option<Image> {
        None
    }

    /// What the screenshot the latest [`Observer::look`] returned shows: the window it
    /// is of and the part of its client area, in client-area pixels, when known.
    fn shown(&mut self) -> Option<(Option<u64>, Area)> {
        None
    }

    /// The open app windows, front first, each named as
    /// [`crate::actions::open::selectors`] names it, for switching between them.
    fn windows(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// The program of the window the task works in, such as `OUTLOOK.EXE`, when it
    /// can be read, so the planner sees that app's note.
    fn program(&mut self) -> Option<String> {
        None
    }

    /// Wait a bounded time for the change `action` should cause, compared
    /// with `before`.
    fn evidence(&mut self, action: &Action, before: &Snapshot) -> Evidence;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Approval {
    Approved,
    Declined,
}

pub trait Approver {
    fn approve(&mut self, request: &ApprovalRequest) -> Approval;
}

/// New words from the user while a task runs, such as a correction.
pub trait Inbox {
    fn poll(&mut self) -> Option<String>;

    /// The user asked to stop the whole task. Checked at the start of each turn,
    /// again immediately before each model request, between streamed chunks and
    /// before each action.
    fn stopped(&mut self) -> bool {
        false
    }
}

impl Inbox for () {
    fn poll(&mut self) -> Option<String> {
        None
    }
}

pub trait Clock {
    /// Monotonic time since an arbitrary fixed point.
    fn now(&self) -> Duration;
}

pub struct SystemClock(Instant);

impl Default for SystemClock {
    fn default() -> Self {
        Self(Instant::now())
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}

/// Everything a task talks to.
pub struct Boundaries<'a> {
    pub model: &'a mut dyn Model,
    pub executor: &'a mut dyn Executor,
    pub observer: &'a mut dyn Observer,
    pub approver: &'a mut dyn Approver,
    pub inbox: &'a mut dyn Inbox,
    pub clock: &'a dyn Clock,
}
