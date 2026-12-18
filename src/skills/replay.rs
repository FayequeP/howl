use super::{
    contract::Anchor,
    matching,
    task::{
        AppRef, BindError, Description, Place, Task, TaskOperation, TaskStep, Values, WindowMatch,
        WindowView, parameter_key, process_stem,
    },
};
use crate::{
    actions::contract::{Action, ExplorerCommand, Operation},
    commands::{named_impact, text_impact},
    safety::{
        assess_resolved_target,
        contract::{Impact, Proposal},
    },
    uia::contract::{Element, Snapshot, TreeQuality},
    verification::contract::Verification,
};
use std::{
    fmt,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(50);

/// A desktop operation for the host to carry out, mirroring the action layer's
/// `DesktopAction`: `Open` maps to `Open`, `SwitchTo` and `Press` to a
/// `WindowSelector::Window` for the window the host listed, and `WaitFor` to
/// `Wait { condition: Appears(query) }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopOperation {
    Open(AppRef),
    SwitchTo(WindowView),
    Press {
        window: WindowView,
        chord: String,
    },
    WaitFor {
        window: WindowMatch<String>,
        timeout: Duration,
    },
}

/// A step that needs the person's approval before it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmation {
    /// Zero-based step index.
    pub step: usize,
    pub description: Description,
    pub impact: Impact,
    /// The text the step will type, after parameters are filled in.
    pub value: Option<String>,
}

/// What replay needs from the engine that runs it.
pub trait ReplayHost {
    /// Visible top-level windows, front first.
    fn windows(&mut self) -> Vec<WindowView>;
    /// The UI tree of the window in front.
    fn snapshot(&mut self) -> Snapshot;
    /// Execute a resolved control action and report whether its effect was observed.
    fn act(&mut self, action: &Action) -> Result<Verification, String>;
    fn desktop(&mut self, operation: &DesktopOperation) -> Result<Verification, String>;
    /// Whether an Explorer command, with its parameters filled in, would replace an
    /// existing file or folder in the open folder. Replacing counts as a delete and asks;
    /// an error asks as unknown.
    fn replaces_existing(&mut self, command: &ExplorerCommand) -> Result<bool, String>;
    /// Ask the person; `true` only on an explicit approval of this one step.
    fn confirm(&mut self, request: &Confirmation) -> bool;
    /// Tell the person what replay is doing on its own, such as opening an app first.
    fn announce(&mut self, _message: &str) {}
    /// The zero-based step that the host calls that follow belong to.
    fn begin_step(&mut self, _step: usize) {}
    /// The step that `begin_step` named finished without stopping the replay.
    fn end_step(&mut self, _step: &TaskStep) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// The window the step expects is not open and could not be opened or brought forward.
    WindowNotFound(String),
    /// No control matches the step's anchor.
    NotFound,
    /// Several controls match the step's anchor.
    Ambiguous,
    /// The step ran but its effect was not observed.
    NotConfirmed,
    /// A control the task expects to appear did not.
    CheckFailed,
    Declined(Impact),
    Blocked(Impact),
    Failed(String),
    /// The person chose Skip when the step's action was shown. Replay goes on with the
    /// next step, so a replay never ends with it.
    Skipped,
}

/// What a host's `act` or `desktop` returns when the person chose Skip for that action:
/// it did not run, and replay goes on with the next step.
pub const SKIPPED: &str = "you skipped this step";

pub(crate) const CONTROLS_UNREADABLE: &str = "the window's controls could not be read";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayStop {
    /// Zero-based step index.
    pub step: usize,
    pub description: String,
    pub reason: StopReason,
}

impl fmt::Display for StopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StopReason::WindowNotFound(window) => write!(f, "no {window} window is open"),
            StopReason::NotFound => f.write_str("that control is not on screen"),
            StopReason::Ambiguous => f.write_str("more than one control matches"),
            StopReason::NotConfirmed => f.write_str("its effect could not be confirmed"),
            StopReason::CheckFailed => f.write_str("it did not appear"),
            StopReason::Declined(impact) => write!(f, "{} was not approved", impact_label(*impact)),
            StopReason::Blocked(impact) => {
                write!(f, "{} is never automated", impact_label(*impact))
            }
            StopReason::Failed(error) => write!(f, "{error}"),
            StopReason::Skipped => f.write_str(SKIPPED),
        }
    }
}

impl fmt::Display for ReplayStop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Stopped at step {} ({}): {}",
            self.step + 1,
            self.description,
            self.reason
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayOutcome {
    Completed,
    /// Nothing ran because a parameter value is missing or given twice.
    NotStarted {
        task: String,
        error: BindError,
    },
    Stopped(ReplayStop),
}

impl fmt::Display for ReplayOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplayOutcome::Completed => f.write_str("Done."),
            ReplayOutcome::NotStarted { task, error } => write!(f, "'{task}' {error}."),
            ReplayOutcome::Stopped(stop) => write!(f, "{stop}."),
        }
    }
}

fn impact_label(impact: Impact) -> &'static str {
    match impact {
        Impact::Routine => "this step",
        Impact::Send => "sending",
        Impact::Delete => "deleting",
        Impact::Pay => "paying",
        Impact::Permissions => "changing permissions",
        Impact::Install => "installing",
        Impact::Move => "moving",
        Impact::Unknown => "this step",
        Impact::AdminOrUac => "an administrator action",
    }
}

/// Replay a saved task. Routine steps run without asking; a step whose recorded or live
/// class is not routine asks every time; administrator prompts are refused. A step whose
/// window or control cannot be found, or whose effect is not observed, stops the replay;
/// a step whose action the host reports as [`SKIPPED`] is left out and replay goes on.
pub fn replay_task(
    task: &Task,
    supplied: &[(&str, &str)],
    host: &mut dyn ReplayHost,
    timeout: Duration,
) -> ReplayOutcome {
    let values = match task.bind(supplied) {
        Ok(values) => values,
        Err(error) => {
            return ReplayOutcome::NotStarted {
                task: task.name.clone(),
                error,
            };
        }
    };
    let mut replay = Replay {
        host,
        values: &values,
        timeout,
        context: task.home.clone(),
    };
    for (index, step) in task.steps.iter().enumerate() {
        replay.host.begin_step(index);
        match replay.step(index, step) {
            Ok(()) => replay.host.end_step(step),
            Err(StopReason::Skipped) => {}
            Err(reason) => {
                return ReplayOutcome::Stopped(ReplayStop {
                    step: index,
                    description: step.to_string(),
                    reason,
                });
            }
        }
    }
    ReplayOutcome::Completed
}

struct Replay<'a> {
    host: &'a mut dyn ReplayHost,
    values: &'a Values,
    timeout: Duration,
    /// Where the next control or key press is expected to happen.
    context: Option<Place>,
}

impl Replay<'_> {
    fn step(&mut self, index: usize, step: &TaskStep) -> Result<(), StopReason> {
        let description = step.description();
        let ask = |impact, value| Confirmation {
            step: index,
            description: description.clone(),
            impact,
            value,
        };
        match step {
            TaskStep::Control {
                anchor,
                operation,
                impact,
            } => {
                self.enter_context(index, &description)?;
                let operation = self.fill(operation)?;
                let (snapshot, front) = self.find(anchor)?;
                let target = unique(anchor, &snapshot)?;
                let (proposal, element) = assess_resolved_target(
                    &snapshot,
                    Proposal {
                        action: Action {
                            target: target.reference,
                            operation: operation.clone(),
                        },
                        impact: *impact,
                    },
                    false,
                )
                .map_err(|error| StopReason::Failed(format!("{error:?}")))?;
                let mut live = stricter(
                    proposal.impact,
                    classify_control(&element.name, &operation, front.as_ref()),
                );
                if let Operation::Explorer(command) = &operation {
                    live = stricter(
                        live,
                        match self.host.replaces_existing(command) {
                            Ok(false) => Impact::Routine,
                            Ok(true) => Impact::Delete,
                            Err(_) => Impact::Unknown,
                        },
                    );
                }
                self.approve(live, || ask(live, typed_value(&operation)))?;
                confirmed(self.host.act(&proposal.action))
            }
            TaskStep::Check { role, name } => {
                self.enter_context(index, &description)?;
                let anchor = Anchor {
                    role: *role,
                    name: name.fill(self.values).map_err(missing)?,
                };
                self.find(&anchor).map(drop).map_err(|reason| {
                    if reason == StopReason::NotFound {
                        StopReason::CheckFailed
                    } else {
                        reason
                    }
                })
            }
            TaskStep::Open {
                app,
                window,
                impact,
            } => {
                let live = stricter(*impact, classify_open(app));
                self.approve(live, || ask(live, None))?;
                let app = match app {
                    AppRef::Shell { target, .. } => AppRef::Shell {
                        target: target.clone(),
                        program: window.process.as_deref().map(process_stem),
                    },
                    app => app.clone(),
                };
                confirmed(self.host.desktop(&DesktopOperation::Open(app.clone())))?;
                self.context = Some(Place {
                    app: Some(app.clone()),
                    window: window.clone(),
                });
                self.enter_context(index, &description).map(drop)
            }
            TaskStep::SwitchTo(window) => {
                self.context = Some(Place {
                    app: window.process.clone().map(AppRef::Name),
                    window: window.clone(),
                });
                self.enter_context(index, &description).map(drop)
            }
            TaskStep::Press { chord, impact } => {
                let front = self
                    .front_window(index, &description)?
                    .ok_or_else(|| StopReason::WindowNotFound("foreground".into()))?;
                let live = stricter(*impact, classify_press(chord, &front));
                self.approve(live, || ask(live, None))?;
                confirmed(self.host.desktop(&DesktopOperation::Press {
                    window: front,
                    chord: chord.clone(),
                }))
            }
            TaskStep::WaitFor { window, timeout } => {
                let window = window.fill(self.values).map_err(missing)?;
                confirmed(self.host.desktop(&DesktopOperation::WaitFor {
                    window,
                    timeout: *timeout,
                }))
            }
        }
    }

    fn fill(&self, operation: &TaskOperation) -> Result<Operation, StopReason> {
        operation.fill(self.values).map_err(missing)
    }

    fn approve(
        &mut self,
        impact: Impact,
        request: impl FnOnce() -> Confirmation,
    ) -> Result<(), StopReason> {
        match impact {
            Impact::Routine => Ok(()),
            Impact::AdminOrUac => Err(StopReason::Blocked(impact)),
            _ if self.host.confirm(&request()) => Ok(()),
            _ => Err(StopReason::Declined(impact)),
        }
    }

    /// The live window in front, after entering the expected window when there is one. A
    /// step without a saved window is still checked against the real front window.
    fn front_window(
        &mut self,
        index: usize,
        description: &Description,
    ) -> Result<Option<WindowView>, StopReason> {
        match self.enter_context(index, description)? {
            Some(front) => Ok(Some(front)),
            None => Ok(self.host.windows().into_iter().next()),
        }
    }

    /// Make sure the window in front is the one the task expects, switching to an open
    /// match or opening the app first. Returns the window in front when one is expected.
    fn enter_context(
        &mut self,
        index: usize,
        description: &Description,
    ) -> Result<Option<WindowView>, StopReason> {
        let Some(place) = self.context.clone() else {
            return Ok(None);
        };
        let window = place.window.fill(self.values).map_err(missing)?;
        let label = window.to_string();
        let not_found = || StopReason::WindowNotFound(label.clone());
        let windows = self.host.windows();
        if let Some(front) = windows.first().filter(|front| window.matches(front)) {
            return Ok(Some(front.clone()));
        }
        if !windows.iter().any(|open| window.matches(open)) {
            let app = place.app.as_ref().ok_or_else(not_found)?;
            let impact = classify_open(app);
            self.approve(impact, || Confirmation {
                step: index,
                description: Description::default()
                    .words("open ")
                    .given(app.label())
                    .words(" for ")
                    .then(description.clone()),
                impact,
                value: None,
            })?;
            self.host
                .announce(&format!("Opening {} first.", app.label()));
            confirmed(self.host.desktop(&DesktopOperation::Open(app.clone())))?;
        }
        let windows = self.host.windows();
        if let Some(front) = windows.first().filter(|front| window.matches(front)) {
            return Ok(Some(front.clone()));
        }
        let open = windows
            .into_iter()
            .find(|open| window.matches(open))
            .ok_or_else(not_found)?;
        self.host.announce(&format!("Switching to {label} first."));
        confirmed(self.host.desktop(&DesktopOperation::SwitchTo(open.clone())))?;
        match self.host.windows().into_iter().next() {
            Some(front) if window.matches(&front) => Ok(Some(front)),
            _ => Err(not_found()),
        }
    }

    /// Wait up to the timeout for the anchor to appear in the window in front, and return
    /// that window's controls with the window itself. The front window is read before and
    /// after the controls and must be the same both times, and must be the expected window
    /// when there is one, so a dialog that opens meanwhile is judged as itself.
    fn find(&mut self, anchor: &Anchor) -> Result<(Snapshot, Option<WindowView>), StopReason> {
        let expected = match &self.context {
            Some(place) => Some(place.window.fill(self.values).map_err(missing)?),
            None => None,
        };
        let deadline = Instant::now() + self.timeout;
        loop {
            let before = self.host.windows().into_iter().next();
            let snapshot = self.host.snapshot();
            let front = self.host.windows().into_iter().next();
            let steady = before == front;
            let expected_front = expected
                .as_ref()
                .is_none_or(|window| front.as_ref().is_some_and(|front| window.matches(front)));
            let readable = snapshot.quality != TreeQuality::Unavailable;
            if steady && expected_front && readable && matching(anchor, &snapshot).next().is_some()
            {
                return Ok((snapshot, front));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(match &expected {
                    Some(window) if !expected_front => {
                        StopReason::WindowNotFound(window.to_string())
                    }
                    _ if !readable => StopReason::Failed(CONTROLS_UNREADABLE.into()),
                    _ => StopReason::NotFound,
                });
            }
            std::thread::sleep(POLL.min(deadline - now));
        }
    }
}

fn unique<'s>(anchor: &'s Anchor, snapshot: &'s Snapshot) -> Result<&'s Element, StopReason> {
    let mut targets = matching(anchor, snapshot);
    match (targets.next(), targets.next()) {
        (Some(target), None) => Ok(target),
        (Some(_), Some(_)) => Err(StopReason::Ambiguous),
        (None, _) => Err(StopReason::NotFound),
    }
}

fn missing(error: super::task::MissingParameters) -> StopReason {
    StopReason::Failed(format!("missing a value for '{}'", error.0.join("', '")))
}

fn confirmed(result: Result<Verification, String>) -> Result<(), StopReason> {
    match result {
        Ok(Verification::Verified) => Ok(()),
        Ok(Verification::Unknown) => Err(StopReason::NotConfirmed),
        Err(error) if error == SKIPPED => Err(StopReason::Skipped),
        Err(error) => Err(StopReason::Failed(error)),
    }
}

fn types_text(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::SetValue(_) | Operation::Append(_) | Operation::AppendSpoken(_)
    )
}

pub(crate) fn typed_value(operation: &Operation) -> Option<String> {
    match operation {
        Operation::SetValue(value) | Operation::Append(value) | Operation::AppendSpoken(value) => {
            Some(value.clone())
        }
        _ => None,
    }
}

/// The stricter of two classes: an administrator prompt wins, then any class that is not
/// routine, keeping the first when both are.
pub fn stricter(first: Impact, second: Impact) -> Impact {
    match (first, second) {
        (Impact::AdminOrUac, _) | (_, Impact::AdminOrUac) => Impact::AdminOrUac,
        (Impact::Routine, other) => other,
        (first, _) => first,
    }
}

const DIALOG_CLASS: &str = "#32770";
const SHELLS: &[&str] = &[
    "cmd",
    "powershell",
    "pwsh",
    "wt",
    "windowsterminal",
    "conhost",
    "openconsole",
];
const ADMIN_TOOLS: &[&str] = &["regedit", "mmc", "taskmgr", "control"];

/// Plain confirmations whose effect only the dialog knows.
const CONFIRM_BUTTONS: &[&str] = &[
    "ok",
    "yes",
    "yes to all",
    "continue",
    "confirm",
    "proceed",
    "apply",
    "run",
    "go",
    "done",
    "finish",
    "replace",
    "retry",
    "try again",
];

fn is_dialog(window: Option<&WindowView>) -> bool {
    window.is_some_and(|window| window.class.trim() == DIALOG_CLASS)
}

/// The class a control action gets from the control and the live window it is in. On a
/// standard dialog, a button such as "Yes" takes the dialog title's class, and a plain
/// confirmation under a title that names no class is unknown, as Enter on it would be.
pub fn classify_control(name: &str, operation: &Operation, window: Option<&WindowView>) -> Impact {
    let named = named_impact(name);
    let Some(dialog) = window.filter(|_| is_dialog(window)) else {
        return named;
    };
    if types_text(operation) {
        return named;
    }
    let title = text_impact(&dialog.title);
    let confirmation = CONFIRM_BUTTONS.contains(&parameter_key(name).as_str());
    let dialog_impact = match title {
        Impact::Routine if confirmation => Impact::Unknown,
        title => title,
    };
    stricter(named, dialog_impact)
}

/// Class a program launch. Shells, admin tools, installers and programs given only by
/// path or shell target are not routine; the class it was saved with still applies.
pub fn classify_open(app: &AppRef) -> Impact {
    match app {
        AppRef::Path(_) | AppRef::Shell { .. } => Impact::Unknown,
        AppRef::Name(name) => {
            let stem = process_stem(name);
            if SHELLS.contains(&stem.as_str()) || ADMIN_TOOLS.contains(&stem.as_str()) {
                Impact::Unknown
            } else {
                named_impact(name)
            }
        }
    }
}

/// Programs where Enter and Space only edit text, move around or compute, outside their
/// dialogs. An app where Enter can send or run something from an ordinary window, such as
/// a code editor's terminal or an office app's chat pane, does not belong here.
const EDITORS: &[&str] = &["notepad", "notepad++", "wordpad", "calc", "calculatorapp"];

#[derive(Debug, Default, PartialEq, Eq)]
struct Chord {
    ctrl: bool,
    shift: bool,
    alt: bool,
    key: String,
}

/// Read a chord the way the action layer does: modifiers in any order, key names in any
/// case and their aliases (\`Spacebar\`, \`Del\`, \`Return\`). \`None\` for anything it would
/// refuse, such as two keys, a repeated modifier or the Windows key.
fn parse_chord(text: &str) -> Option<Chord> {
    let text = text.trim();
    let (text, trailing_plus) = match text.strip_suffix("++") {
        Some(rest) => (rest, true),
        None if text == "+" => ("", true),
        None => (text, false),
    };
    let mut chord = Chord::default();
    let mut key = trailing_plus.then(|| "plus".to_owned());
    for token in text.split('+').map(str::trim) {
        if token.is_empty() && trailing_plus && text.is_empty() {
            continue;
        }
        let lower = token.to_lowercase();
        let flag = match lower.as_str() {
            "ctrl" | "control" => &mut chord.ctrl,
            "shift" => &mut chord.shift,
            "alt" => &mut chord.alt,
            _ => {
                if key.is_some() {
                    return None;
                }
                key = Some(key_name(&lower)?);
                continue;
            }
        };
        if *flag {
            return None;
        }
        *flag = true;
    }
    chord.key = key?;
    Some(chord)
}

/// Ctrl+Z in any spelling.
pub(crate) fn is_undo(chord: &str) -> bool {
    parse_chord(chord)
        .is_some_and(|chord| chord.ctrl && !chord.shift && !chord.alt && chord.key == "z")
}

fn key_name(token: &str) -> Option<String> {
    let name = match token {
        "enter" | "return" => "enter",
        "tab" => "tab",
        "esc" | "escape" => "escape",
        "space" | "spacebar" => "space",
        "backspace" => "backspace",
        "delete" | "del" => "delete",
        "insert" | "ins" => "insert",
        "home" => "home",
        "end" => "end",
        "pageup" | "pgup" => "pageup",
        "pagedown" | "pgdn" => "pagedown",
        "up" | "arrowup" => "up",
        "down" | "arrowdown" => "down",
        "left" | "arrowleft" => "left",
        "right" | "arrowright" => "right",
        "plus" | "=" => "plus",
        "minus" | "-" => "minus",
        "comma" | "," => "comma",
        "period" | "." => "period",
        other => {
            let mut characters = other.chars();
            return match (characters.next(), characters.as_str()) {
                (Some('a'..='z' | '0'..='9'), "") => Some(other.to_owned()),
                (Some('f'), number) => number
                    .parse::<u8>()
                    .ok()
                    .filter(|n| (1..=24).contains(n))
                    .map(|n| format!("f{n}")),
                _ => None,
            };
        }
    };
    Some(name.to_owned())
}

/// Class a key press from the chord, read in any spelling, and the live window it goes
/// to, following the action layer's notes. Closing keys and keys into a shell are unknown;
/// Delete, and Backspace, Ctrl+X or Ctrl+D in Explorer, delete; Ctrl+Enter and Alt+S send.
/// Enter and Space press whatever has focus, so they take a standard dialog's class, are
/// routine only in a plain editor or the calculator, and are unknown everywhere else, since
/// they send in chat apps and run commands in terminals.
pub fn classify_press(chord: &str, window: &WindowView) -> Impact {
    let Some(Chord {
        ctrl,
        shift,
        alt,
        key,
    }) = parse_chord(chord)
    else {
        return Impact::Unknown;
    };
    let key = key.as_str();
    let navigation = !alt
        && (matches!(
            key,
            "tab" | "up" | "down" | "left" | "right" | "home" | "end" | "pageup" | "pagedown"
        ) || (key == "f1" && !ctrl)
            || (ctrl && !shift && matches!(key, "f" | "c" | "a")));
    if navigation {
        return Impact::Routine;
    }
    let process = process_stem(&window.process);
    if SHELLS.contains(&process.as_str()) {
        return Impact::Unknown;
    }
    let explorer = process == "explorer";
    let pressed = if key == "delete"
        || (explorer && (key == "backspace" || (ctrl && matches!(key, "x" | "d"))))
    {
        Impact::Delete
    } else if (ctrl && key == "enter") || (alt && key == "s") {
        Impact::Send
    } else if (alt && key == "f4") || (ctrl && matches!(key, "w" | "f4")) || key == "escape" {
        Impact::Unknown
    } else {
        Impact::Routine
    };
    let title = text_impact(&window.title);
    let presses_focus = matches!(key, "enter" | "space") && !ctrl && !alt;
    let presses_button = matches!(key, "enter" | "space") || (alt && key.chars().count() == 1);
    if window.class.trim() == DIALOG_CLASS && presses_button {
        let dialog = if title == Impact::Routine {
            Impact::Unknown
        } else {
            title
        };
        return stricter(pressed, dialog);
    }
    if presses_focus && !(EDITORS.contains(&process.as_str()) && title == Impact::Routine) {
        return stricter(pressed, Impact::Unknown);
    }
    pressed
}
