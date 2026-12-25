use super::{
    super::{uia::contract::Toggled, vision::Area},
    action::{Action, ControlId, Point},
    safety::ApprovalRequest,
};
use std::{
    fmt,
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

impl Control {
    /// What a checkbox reads as; `None` for any other control and for a checkbox whose
    /// state could not be read.
    pub fn toggled(&self) -> Option<Toggled> {
        (self.role == "checkbox")
            .then(|| Toggled::named(&self.value))
            .flatten()
    }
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

/// Why a model could not reply. [`ModelFailure::message`] is the text to show, and
/// the kind lets a caller pick its own fixed words for it without reading that text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelFailure {
    /// No ChatGPT sign-in is saved for the chosen account.
    NotSignedIn,
    /// The ChatGPT sign-in was rejected or could not be renewed.
    SignInExpired,
    /// Signed in, but the user has not allowed plan usage.
    NoPlanPermission,
    MissingKey,
    WrongKey,
    /// Quota, billing or rate limit.
    Quota,
    /// A cloud service could not be reached.
    Network,
    /// A server on this PC is not answering.
    Unreachable,
    /// The provider or the model declined the request.
    Refused,
    ModelNotFound,
    ServiceError,
    BadReply,
    CutOff,
    InvalidSettings,
    CredentialStore,
}

impl ModelFailure {
    pub fn message(self) -> &'static str {
        match self {
            Self::NotSignedIn => "You are not signed in with ChatGPT. Sign in from model settings.",
            Self::SignInExpired => {
                "Your ChatGPT sign-in has expired. Sign in again from model settings."
            }
            Self::NoPlanPermission => {
                "Your ChatGPT sign-in does not allow Howl to use your plan. Sign in again and allow plan usage."
            }
            Self::MissingKey => "No API key is saved for this model. Add one in model settings.",
            Self::WrongKey => "The API key was not accepted. Check it in model settings.",
            Self::Quota => {
                "The provider says your quota or rate limit is used up. Try again later, or check your plan and billing."
            }
            Self::Network => {
                "Could not reach the model service. Check your internet connection and try again."
            }
            Self::Unreachable => {
                "The model server on this PC is not answering. Check that it is running at the address in model settings."
            }
            Self::Refused => "The model service refused this request.",
            Self::ModelNotFound => {
                "The model name in model settings was not found. Check the name and your access to it."
            }
            Self::ServiceError => "The model service had a problem. Try again later.",
            Self::BadReply => "The model sent a reply Howl could not read.",
            Self::CutOff => "The model's reply was cut off before it finished.",
            Self::InvalidSettings => {
                "The model settings are not valid. Choose the model again in model settings."
            }
            Self::CredentialStore => {
                "Could not read or save the key or sign-in in Windows Credential Manager."
            }
        }
    }
}

impl fmt::Display for ModelFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ModelFailure {}

/// A failure to get a reply from a model: the text to show, and the fixed kind when
/// the provider knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelError {
    pub text: String,
    pub failure: Option<ModelFailure>,
}

impl ModelError {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            failure: None,
        }
    }

    /// The reply to a request that was withheld before it was sent.
    pub fn not_sent() -> Self {
        Self::new("the request was not sent")
    }

    /// A provider failure, with the planner's own full stop left to its message.
    pub fn from_failure(failure: ModelFailure) -> Self {
        Self {
            text: failure.message().trim_end_matches('.').to_owned(),
            failure: Some(failure),
        }
    }
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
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
    /// Nothing was sent: right before it would have been, the control already read as the
    /// action wants it, as this says.
    AlreadySet(String),
    /// Nothing was sent, or nothing shows it was.
    Failed(String),
    /// Sent, but it did not finish, such as keys Windows took only part of or a drag
    /// that moved nothing.
    Unfinished(String),
}

pub trait Executor {
    /// `table` is the snapshot the action was checked against.
    fn execute(&mut self, action: &Action, table: &Snapshot) -> Execution;

    /// Called before [`Executor::execute`] with what the Save As dialog's file-name box held
    /// when the action, which saves under it, was checked: unless the box still holds that
    /// when the action is about to be sent, nothing may be sent. `None` for any other action.
    fn saves_under(&mut self, _held: Option<Option<String>>) {}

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

/// What the observer saw after an action. Only `Changed` and `Opened` count as progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evidence {
    Changed(String),
    /// The action opened a dialog, which the task now works in.
    Opened(String),
    /// The action saved the file at `path`, as the file itself shows, with `named` in the
    /// dialog's file-name box.
    Saved {
        path: String,
        named: String,
    },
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

    /// Whether `control` of the latest snapshot is a menu, or a menu item that opens one.
    fn opens_menu(&mut self, _control: ControlId) -> bool {
        false
    }

    /// The file-name box of the standard Save As dialog the latest snapshot shows, and
    /// what it holds, `None` when that cannot be read. By what Windows says of the dialog
    /// and the box: a control that is only labelled so is none.
    fn save_name(&mut self) -> Option<(ControlId, Option<String>)> {
        None
    }

    /// Wait a bounded time for the change `action` should cause, compared
    /// with `before`.
    fn evidence(&mut self, action: &Action, before: &Snapshot) -> Evidence;

    /// Whether the window a snapshot named `window` no longer exists. False when that
    /// cannot be told.
    fn window_gone(&mut self, _window: u64) -> bool {
        false
    }

    /// Whether [`Observer::pause`] can let time pass. Only then is an action held back
    /// for another look at the screen.
    fn can_pause(&self) -> bool {
        false
    }

    /// Let a moment pass before the screen is read again, sending nothing. False when no
    /// more time may pass, such as once the user stopped or corrected the task.
    fn pause(&mut self) -> bool {
        false
    }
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
