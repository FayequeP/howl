use crate::{
    actions::{
        contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
        gesture::{Gesture, GestureExecutor, GestureWords},
    },
    commands::{
        contract::{CommandResolver, Resolution},
        gestures::{GestureResolution, resolve_gesture},
    },
    safety::contract::{Decision, Impact, Proposal, SafetyGate},
    uia::contract::{Bounds, Element, Snapshot, Toggled, UiEvents, UiReader},
    verification::contract::{Verification, Verifier},
};
use std::{path::PathBuf, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepOutcome {
    Unmatched,
    Ambiguous,
    NeedsConfirmation(Impact),
    Blocked,
    ActionFailed(ActionError),
    Completed(Verification),
    /// The user stopped the command before this step ran.
    Stopped,
    /// A guide answer outlined a control and ran nothing.
    Shown,
    /// Refused before anything was outlined or run: the step would put text into a
    /// password field, or into a focused control that cannot be shown not to be one.
    PasswordField,
    /// The user chose Skip when the step was shown before it ran: nothing ran, and the
    /// instruction goes on with its next step.
    Skipped,
    /// The window could not be read, so nothing was attempted: not the same as a
    /// Blocked step, which is an administrator refusal or a password field.
    UnreadWindow,
}

pub struct Engine<'a> {
    pub reader: &'a mut dyn UiReader,
    pub events: &'a mut dyn UiEvents,
    pub commands: &'a dyn CommandResolver,
    pub safety: &'a dyn SafetyGate,
    pub actions: &'a mut dyn ActionExecutor,
    pub verifier: &'a mut dyn Verifier,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillStop {
    /// The step's anchor or parameter is missing, duplicated, or the tree is unreadable.
    Unresolved,
    PostconditionFailed,
    NeedsConfirmation(Impact),
    Blocked,
    ActionFailed(ActionError),
    Unverified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillOutcome {
    Completed,
    Stopped { step: usize, reason: SkillStop },
}

/// The window the instruction loop reads, acts on and listens to. When an action opens
/// a dialog, the scope can move to that dialog so the next step is resolved, outlined
/// and safety-checked against the dialog itself.
pub trait Scope: UiReader + UiEvents {
    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError>;

    /// Whether acting on `element` must take the user's screen even when a background
    /// pattern could carry it, as [`ActionExecutor::must_take_screen`] says. Asked only
    /// by the no-focus-first route.
    fn must_take_screen(&mut self, _element: &Element) -> bool {
        false
    }

    /// The image name of the process that owns the scope's window, for the activity
    /// log's window label, which names a window by its program and never by its title.
    fn window_process(&mut self) -> Option<String> {
        None
    }

    /// True only for a scope with no effects outside an in-memory fixture.
    fn is_simulated(&self) -> bool {
        false
    }

    /// The scope's window title, when it has one.
    fn title(&mut self) -> Option<String> {
        None
    }

    /// Called just before `action` runs on `target`, so the scope can note what it needs
    /// to tell afterwards whether the action had an effect or opened a dialog.
    fn before_action(&mut self, _action: &Action, _target: &Element) {}

    /// Evidence of the last action's effect other than a UI event, such as Explorer
    /// showing the folder that was opened.
    fn effect_seen(&mut self) -> bool {
        false
    }

    /// What identifies the scope's window (its window handle), when it has one.
    fn window_id(&mut self) -> Option<u64> {
        None
    }

    /// The file the last action wrote, by the file itself: a Save As whose dialog closed
    /// and whose file is new or changed since, and no longer changing. Asked once, right
    /// after the action, and `None` when `stopped` becomes true before a proof is ready.
    /// With it, what the dialog's file-name box held as Save was pressed.
    fn saved_file(&mut self, _stopped: &dyn Fn() -> bool) -> Option<(PathBuf, String)> {
        None
    }

    /// Whether the window that [`Scope::window_id`] named `window` no longer exists.
    /// False when that cannot be told.
    fn window_gone(&mut self, _window: u64) -> bool {
        false
    }

    /// When the last action opened a dialog, make it the scope and return its title.
    fn follow_dialog(&mut self) -> Option<String> {
        None
    }

    /// True when `element` of the latest snapshot opens a menu: a menu bar or menu item,
    /// or a menu button, that can expand.
    fn opens_menu(&mut self, _element: &Element) -> bool {
        false
    }

    /// The executor for clicks, drags and menus in this scope, when it has one.
    fn gestures(&mut self) -> Option<&mut dyn GestureExecutor> {
        None
    }
}

/// What a resolver found for one step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolved {
    Proposal(Proposal),
    /// An action a model suggested. It always asks before running.
    Suggested(Action),
    /// A right or double click, drag or menu choice. Every control it touches is
    /// checked as a click on that control.
    Gesture(Gesture),
    Ambiguous,
    Unmatched,
}

impl Resolved {
    /// The gesture or menu choice `command` names, or `None` when it is not gesture
    /// wording or names no control.
    pub fn gesture(command: &str, snapshot: &Snapshot) -> Option<Self> {
        match resolve_gesture(command, snapshot) {
            GestureResolution::Gesture(proposal) => Some(Resolved::Gesture(proposal.gesture)),
            GestureResolution::Ambiguous(_) => Some(Resolved::Ambiguous),
            GestureResolution::Unmatched => None,
        }
    }
}

impl From<Resolution> for Resolved {
    fn from(resolution: Resolution) -> Self {
        match resolution {
            Resolution::Action(proposal) => Resolved::Proposal(proposal),
            Resolution::Ambiguous => Resolved::Ambiguous,
            Resolution::Unmatched => Resolved::Unmatched,
        }
    }
}

/// One step of an instruction: how to find its action in the scope's current snapshot.
/// The typed box, speech, the CLI, the planner and replay all hand the loop a step.
pub struct Step<'a> {
    resolve: Box<dyn FnMut(&Snapshot) -> Resolved + 'a>,
}

impl<'a> Step<'a> {
    pub fn new(resolve: impl FnMut(&Snapshot) -> Resolved + 'a) -> Self {
        Self {
            resolve: Box::new(resolve),
        }
    }

    /// A command in words: gesture and menu wording first, then `resolver`.
    pub fn command(command: &'a str, resolver: &'a dyn CommandResolver) -> Self {
        Self::new(move |snapshot| {
            Resolved::gesture(command, snapshot)
                .unwrap_or_else(|| resolver.resolve(command, snapshot).into())
        })
    }

    /// What the step would act on in `snapshot`. The loop calls it before each run; a
    /// caller may call it to judge a step before anything acts.
    pub fn resolve(&mut self, snapshot: &Snapshot) -> Resolved {
        (self.resolve)(snapshot)
    }
}

/// The action the loop is about to run, as shown to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned<'a> {
    pub target: &'a Element,
    /// For a gesture, `Invoke`: each control it touches is checked as a click.
    pub operation: &'a Operation,
    /// The gesture this control is part of, when the step is a gesture.
    pub gesture: Option<&'a Gesture>,
    /// That gesture in words, naming every control it touches.
    pub words: Option<&'a GestureWords>,
    pub impact: Impact,
    pub bounds: Option<Bounds>,
    /// The user approved this exact action.
    pub approved: bool,
}

/// What the user chose for an action shown before it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proceed {
    Act,
    /// Leave this action out and go on with the next step.
    Skip,
    Stop,
}

/// What the operator decided about an action whose target was read again right
/// before it runs, after it was outlined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterWait {
    /// Run it as shown.
    Act,
    /// Run it: the user approved a question asked after the outline.
    Approved,
    /// End the step as needing the user's confirmation of this impact: the control
    /// changed into one that asks, and the host's own approval flow asks about it.
    Confirm(Impact),
    /// End the step.
    Stop,
}

impl From<bool> for Proceed {
    /// `true` acts, `false` stops.
    fn from(act: bool) -> Self {
        if act { Proceed::Act } else { Proceed::Stop }
    }
}

/// The user's side of the loop.
pub trait Operator {
    /// A sensitive action is about to run. Return `true` only when the user approved
    /// this exact action; `false` stops the step with `NeedsConfirmation`.
    fn confirm(&mut self, planned: &Planned<'_>) -> bool;

    /// Outline the target before acting. Anything but `Act` ends the step before the
    /// action runs.
    fn about_to_act(&mut self, _planned: &Planned<'_>) -> Proceed {
        Proceed::Act
    }

    /// Howl is about to take the user's screen for `planned`, which the background
    /// route could not carry: say so, and give the user the chance to stop first.
    /// `window` is the program of the window it acts in, for the log, never its title.
    /// Anything but `Act` keeps the action from running.
    fn needs_screen(&mut self, _planned: &Planned<'_>, _window: Option<&str>) -> Proceed {
        Proceed::Act
    }

    /// Each stage of the loop as it happens.
    fn stage(&mut self, _stage: Stage) {}

    /// The user asked to stop. A gesture checks this while it holds a key or button.
    fn stopped(&self) -> bool {
        false
    }

    /// Whether the screen is read again after the action was outlined and before it
    /// runs, because the outline may have waited for the user (a preview, or a pause)
    /// while the screen changed. Off by default.
    fn waits_for_screen(&self) -> bool {
        false
    }

    /// `now` is the control the outlined action reaches, found again by identity on
    /// `screen`, the fresh read, or `None` when it is gone. Returns whether the action
    /// may still run.
    fn recheck(
        &mut self,
        _planned: &Planned<'_>,
        _now: Option<&Element>,
        _screen: &Snapshot,
    ) -> AfterWait {
        AfterWait::Act
    }

    /// Whether the control about to be toggled, read once nothing more waits for the
    /// user, already `reads` as the action wants it: then nothing is sent.
    fn already_set(&mut self, _reads: Toggled) -> bool {
        false
    }

    /// Whether what the action was checked against, read again from `scope` once nothing
    /// more waits for the user, is no longer so: then nothing is sent. `screen` is the
    /// latest snapshot.
    fn outdated(&mut self, _screen: &Snapshot, _scope: &mut dyn Scope) -> bool {
        false
    }

    /// The command is paused because the user touched the mouse or keyboard. A drag in
    /// progress cancels on it, as on a stop.
    fn paused(&self) -> bool {
        false
    }
}

/// Asks nobody: every sensitive action stops with `NeedsConfirmation`.
pub struct NoOperator;

impl Operator for NoOperator {
    fn confirm(&mut self, _planned: &Planned<'_>) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Resolved,
    Checked(Decision),
    Outlined,
    Acted,
    Verified(Verification),
    DialogFollowed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub route: Route,
    /// Ask before a routine action on a live (not simulated) scope.
    pub confirm_live: bool,
    pub timeout: Duration,
}

/// What happened to one step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub outcome: StepOutcome,
    /// The snapshot the step was resolved against.
    pub before: Snapshot,
    pub target: Option<Element>,
    pub operation: Option<Operation>,
    /// The gesture the step ran. `target` is then the control it last checked, such as
    /// the menu item that needed confirmation. A gesture that ends `Unmatched` or
    /// `Ambiguous` opened its menu and found no item, or several, with the name given:
    /// the menu was opened and closed again, and nothing was chosen.
    pub gesture: Option<Gesture>,
    pub impact: Option<Impact>,
    /// Where the target is on screen, read when the step ended.
    pub bounds: Option<Bounds>,
    pub approved: bool,
    pub suggested: bool,
    /// The title of a dialog the action opened, which is now the scope.
    pub dialog: Option<String>,
    /// The user skipped a menu's item in preview after Go opened the menu: it opened and
    /// closed again, and the item was not chosen.
    pub menu_opened: bool,
    /// The step stopped after its control was read again, changed, once the outline
    /// waited for the user: nothing ran on the control it was planned for.
    pub changed_while_waiting: bool,
}

/// The one instruction loop: resolve, check safety, outline, act, verify, follow a dialog
/// the action opened, report. The tray, the CLI and `Engine` all run steps through it.
pub struct InstructionLoop<'a> {
    pub scope: &'a mut dyn Scope,
    pub safety: &'a dyn SafetyGate,
    pub verifier: &'a mut dyn Verifier,
    pub operator: &'a mut dyn Operator,
    pub settings: Settings,
}

/// Joins a separate reader, event source and executor into one [`Scope`].
pub struct SplitScope<'a> {
    pub reader: &'a mut dyn UiReader,
    pub events: &'a mut dyn UiEvents,
    pub actions: &'a mut dyn ActionExecutor,
}
