use super::{
    contract::{Anchor, SkillStep},
    postcondition,
    replay::{classify_control, classify_open, classify_press, is_undo, stricter},
    task::{
        AppRef, Place, Task, TaskOperation, TaskStep, Template, TitleMatch, WindowMatch,
        WindowView, is_parameter_name, parameter_key, process_stem,
    },
    unique_anchor,
};
use crate::{
    actions::contract::{Action, Operation},
    safety::contract::Impact,
    uia::contract::Snapshot,
};
use std::{fmt, time::Duration};

/// How a step the engine attempted ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It ran and its effect was observed.
    Verified,
    /// It ran but no effect was observed.
    Unconfirmed,
    /// It did not run: refused, declined, blocked or failed.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Executed {
    /// A control action, with the window's controls just before and just after it.
    Control {
        action: Action,
        before: Snapshot,
        after: Snapshot,
    },
    /// An app launch and the window it produced, when one was attributed to it.
    Open {
        app: AppRef,
        window: Option<WindowView>,
    },
    SwitchTo(WindowView),
    /// A key or chord such as `Ctrl+S`.
    Press(String),
    WaitFor {
        window: WindowMatch<String>,
        timeout: Duration,
    },
}

/// One step the engine attempted while doing a task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalEntry {
    /// The window in front when the step ran.
    pub window: WindowView,
    pub step: Executed,
    pub outcome: Outcome,
    /// The class trusted code gave the step before it ran (not a confirm-everything
    /// default for live targets).
    pub impact: Impact,
}

/// The engine's record of what it did during the task a person asks to remember, whether
/// the steps came from voice, typed requests or a planner.
pub trait ActionJournal {
    /// The task's steps, oldest first.
    fn entries(&self) -> Vec<JournalEntry>;
}

impl ActionJournal for [JournalEntry] {
    fn entries(&self) -> Vec<JournalEntry> {
        self.to_vec()
    }
}

impl ActionJournal for Vec<JournalEntry> {
    fn entries(&self) -> Vec<JournalEntry> {
        self.clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordError {
    EmptyName,
    /// No verified step was left to save.
    NothingToSave,
    InvalidParameter(String),
    /// A parameter's value never appeared in a saved step, so it would change nothing.
    UnusedParameter(String),
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecordError::EmptyName => f.write_str("the task needs a name"),
            RecordError::NothingToSave => {
                f.write_str("no step was confirmed, so nothing was saved")
            }
            RecordError::InvalidParameter(name) => {
                write!(f, "'{name}' cannot be used as a parameter name")
            }
            RecordError::UnusedParameter(name) => {
                write!(f, "the value given for '{name}' was not used in any step")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    pub task: Task,
    /// Steps that were left out, each with the reason, to tell the person.
    pub skipped: Vec<String>,
}

enum Draft {
    Control {
        anchor: Anchor,
        operation: TaskOperation,
        impact: Impact,
        check: Option<Anchor>,
        window: WindowView,
    },
    Open {
        app: AppRef,
        window: WindowMatch,
        impact: Impact,
    },
    SwitchTo(WindowView),
    Press {
        chord: String,
        impact: Impact,
        window: WindowView,
    },
    WaitFor {
        window: WindowMatch,
        timeout: Duration,
    },
}

/// Turn what the engine did into a saved task named `name`. Steps that failed or whose
/// effect was not observed are left out, a value typed again into the same control keeps
/// only the last value, a toggle undone by a second toggle and a step undone with Ctrl+Z
/// are both dropped, and each parameter's value is replaced by the parameter wherever it
/// appears in the saved text.
pub fn record_task(
    name: &str,
    journal: &dyn ActionJournal,
    parameters: &[(&str, &str)],
) -> Result<Recording, RecordError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(RecordError::EmptyName);
    }
    if let Some((invalid, _)) = parameters.iter().find(|(name, _)| !is_parameter_name(name)) {
        return Err(RecordError::InvalidParameter((*invalid).to_owned()));
    }
    let mut skipped = Vec::new();
    let mut drafts: Vec<Draft> = Vec::new();
    for entry in journal.entries() {
        let label = entry_label(&entry);
        match entry.outcome {
            Outcome::Verified => {}
            Outcome::Unconfirmed => {
                skipped.push(format!("{label}: its effect was not confirmed"));
                continue;
            }
            Outcome::Failed => {
                skipped.push(format!("{label}: it did not run"));
                continue;
            }
        }
        let draft = match entry.step {
            Executed::Control {
                action,
                before,
                after,
            } => {
                let Some(element) = before
                    .elements
                    .iter()
                    .find(|element| element.reference == action.target)
                else {
                    skipped.push(format!("{label}: its control was not in the snapshot"));
                    continue;
                };
                let Some(anchor) = unique_anchor(element, &before) else {
                    skipped.push(format!("{label}: its control's name is not unique"));
                    continue;
                };
                let impact = stricter(
                    entry.impact,
                    classify_control(&element.name, &action.operation, Some(&entry.window)),
                );
                let check = match postcondition(&before, &after) {
                    Some(SkillStep::CheckPresent(anchor)) => Some(anchor),
                    _ => None,
                };
                Draft::Control {
                    anchor,
                    operation: TaskOperation::from_operation(&action.operation, parameters),
                    impact,
                    check,
                    window: entry.window,
                }
            }
            Executed::Open { app, window } => {
                let window = match &window {
                    Some(window) => window_match(window, parameters),
                    None => WindowMatch::process(app_stem(&app)),
                };
                Draft::Open {
                    impact: stricter(entry.impact, classify_open(&app)),
                    app,
                    window,
                }
            }
            Executed::SwitchTo(window) => Draft::SwitchTo(window),
            Executed::Press(chord) => {
                if is_undo(&chord)
                    && drafts
                        .last()
                        .is_some_and(|last| undoes_edit(last, &entry.window, parameters))
                {
                    let undone = drafts.pop().expect("last draft exists");
                    skipped.push(format!("{}: it was undone", draft_label(&undone)));
                    continue;
                }
                Draft::Press {
                    impact: stricter(entry.impact, classify_press(&chord, &entry.window)),
                    chord,
                    window: entry.window,
                }
            }
            Executed::WaitFor { window, timeout } => Draft::WaitFor {
                window: WindowMatch {
                    process: window.process,
                    title: window.title.map(|title| match title {
                        TitleMatch::Exact(text) => {
                            TitleMatch::Exact(Template::from_values(&text, parameters))
                        }
                        TitleMatch::Contains(text) => {
                            TitleMatch::Contains(Template::from_values(&text, parameters))
                        }
                    }),
                },
                timeout,
            },
        };
        drafts.push(draft);
    }
    let drafts = drop_corrections(drafts, parameters, &mut skipped);

    let mut home: Option<Place> = None;
    let mut context: Option<WindowMatch> = None;
    let mut steps = Vec::new();
    for draft in drafts {
        match draft {
            Draft::Control {
                anchor,
                operation,
                impact,
                check,
                window,
            } => {
                let window = window_match(&window, parameters);
                enter(&mut context, window, &mut steps, &mut home);
                steps.push(TaskStep::Control {
                    anchor,
                    operation,
                    impact,
                });
                steps.extend(check.map(|check| TaskStep::Check {
                    role: check.role,
                    name: Template::from_values(&check.name, parameters),
                }));
            }
            Draft::Press {
                chord,
                impact,
                window,
            } => {
                let window = window_match(&window, parameters);
                enter(&mut context, window, &mut steps, &mut home);
                steps.push(TaskStep::Press { chord, impact });
            }
            Draft::SwitchTo(window) => {
                let window = window_match(&window, parameters);
                enter(&mut context, window, &mut steps, &mut home);
            }
            Draft::Open {
                app,
                window,
                impact,
            } => {
                steps.push(TaskStep::Open {
                    app,
                    window: window.clone(),
                    impact,
                });
                context = Some(window);
            }
            Draft::WaitFor { window, timeout } => steps.push(TaskStep::WaitFor { window, timeout }),
        }
    }
    // A run that only switched windows is a task that switches to that window.
    if steps.is_empty()
        && let Some(home) = home.take()
    {
        steps.push(TaskStep::SwitchTo(home.window));
    }
    if steps.is_empty() {
        return Err(RecordError::NothingToSave);
    }
    let task = Task {
        name: name.to_owned(),
        home,
        steps,
    };
    let used: Vec<String> = task.parameters().into_iter().map(parameter_key).collect();
    if let Some((unused, _)) = parameters
        .iter()
        .find(|(name, value)| value.is_empty() || !used.contains(&parameter_key(name)))
    {
        return Err(RecordError::UnusedParameter((*unused).to_owned()));
    }
    Ok(Recording { task, skipped })
}

/// Expect `window` from here on: the first window becomes the task's home, and a later
/// change of window is saved as a switch.
fn enter(
    context: &mut Option<WindowMatch>,
    window: WindowMatch,
    steps: &mut Vec<TaskStep>,
    home: &mut Option<Place>,
) {
    match context {
        Some(current) if *current == window => return,
        None if steps.is_empty() => {
            *home = Some(Place {
                app: window.process.clone().map(AppRef::Name),
                window: window.clone(),
            });
        }
        _ => steps.push(TaskStep::SwitchTo(window.clone())),
    }
    *context = Some(window);
}

/// Windows are remembered by process when it is known, since titles change with the open
/// document; otherwise by exact title.
fn window_match(window: &WindowView, parameters: &[(&str, &str)]) -> WindowMatch {
    if process_stem(&window.process).is_empty() {
        WindowMatch {
            process: None,
            title: Some(TitleMatch::Exact(Template::from_values(
                window.title.trim(),
                parameters,
            ))),
        }
    } else {
        WindowMatch::process(process_stem(&window.process))
    }
}

fn app_stem(app: &AppRef) -> String {
    match app {
        AppRef::Name(name) => process_stem(name),
        AppRef::Path(path) => process_stem(&path.to_string_lossy()),
        AppRef::Shell { target, .. } => match crate::actions::open::shell_window(target) {
            crate::actions::desktop::ShellWindow::Program(stem) => stem,
            _ => String::new(),
        },
    }
}

/// Whether Ctrl+Z pressed in \`window\` undoes \`last\`: only typing into a control of that
/// same window is taken as undone. Any other undo is kept as a key press.
fn undoes_edit(last: &Draft, window: &WindowView, parameters: &[(&str, &str)]) -> bool {
    matches!(
        last,
        Draft::Control {
            operation: TaskOperation::Set(_) | TaskOperation::Append(_) | TaskOperation::AppendSpoken(_),
            window: edited,
            ..
        } if window_match(edited, parameters) == window_match(window, parameters)
    )
}

/// A value typed again into the same control of the same window keeps only the last value,
/// and two toggles of the same control in a row cancel out.
fn drop_corrections(
    drafts: Vec<Draft>,
    parameters: &[(&str, &str)],
    skipped: &mut Vec<String>,
) -> Vec<Draft> {
    let mut kept: Vec<Draft> = Vec::new();
    for draft in drafts {
        if let (
            Draft::Control {
                anchor,
                operation,
                window,
                ..
            },
            Some(Draft::Control {
                anchor: previous,
                operation: earlier,
                window: earlier_window,
                ..
            }),
        ) = (&draft, kept.last())
            && anchor == previous
            && window_match(window, parameters) == window_match(earlier_window, parameters)
        {
            match (earlier, operation) {
                (TaskOperation::Set(_), TaskOperation::Set(_)) => {
                    let earlier = kept.pop().expect("last draft exists");
                    skipped.push(format!("{}: it was corrected", draft_label(&earlier)));
                }
                (TaskOperation::Toggle, TaskOperation::Toggle) => {
                    let earlier = kept.pop().expect("last draft exists");
                    skipped.push(format!(
                        "{}: the next toggle undid it",
                        draft_label(&earlier)
                    ));
                    skipped.push(format!(
                        "{}: it undid the toggle before it",
                        draft_label(&draft)
                    ));
                    continue;
                }
                _ => {}
            }
        }
        kept.push(draft);
    }
    kept
}

fn entry_label(entry: &JournalEntry) -> String {
    match &entry.step {
        Executed::Control { action, before, .. } => {
            let name = before
                .elements
                .iter()
                .find(|element| element.reference == action.target)
                .map_or("an unknown control", |element| element.name.as_str());
            format!("{} \"{name}\"", operation_verb(&action.operation))
        }
        Executed::Open { app, .. } => format!("open {}", app.label()),
        Executed::SwitchTo(window) => format!("switch to \"{}\"", window.title),
        Executed::Press(chord) => format!("press {chord}"),
        Executed::WaitFor { window, .. } => format!("wait for window {window}"),
    }
}

fn draft_label(draft: &Draft) -> String {
    match draft {
        Draft::Control {
            anchor,
            operation,
            impact,
            ..
        } => TaskStep::Control {
            anchor: anchor.clone(),
            operation: operation.clone(),
            impact: *impact,
        }
        .to_string(),
        Draft::Open { app, .. } => format!("open {}", app.label()),
        Draft::SwitchTo(window) => format!("switch to \"{}\"", window.title),
        Draft::Press { chord, .. } => format!("press {chord}"),
        Draft::WaitFor { window, .. } => format!("wait for window {window}"),
    }
}

fn operation_verb(operation: &Operation) -> &'static str {
    match operation {
        Operation::Invoke => "press",
        Operation::DoubleClick => "double-click",
        Operation::Focus => "focus",
        Operation::SetValue(_) => "type into",
        Operation::Append(_) | Operation::AppendSpoken(_) => "add to",
        Operation::Toggle => "toggle",
        Operation::Select => "select",
        Operation::Scroll { .. } => "scroll",
        Operation::Explorer(_) => "file command in",
    }
}
