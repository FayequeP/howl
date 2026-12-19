use super::contract::Anchor;
use super::{
    DecodeError, decode_anchor, decode_skills, encode_anchor, escape,
    task::{AppRef, Place, Task, TaskOperation, TaskStep, Template, TitleMatch, WindowMatch},
    unescape,
};
use crate::safety::contract::Impact;
use std::{collections::BTreeSet, path::PathBuf, time::Duration};

pub const LEGACY_HEADER: &str = "howlpc-skills 1";
pub const TASKS_HEADER: &str = "howlpc-skills 2";
/// The version that records who gave the text of each saved write.
pub const MARKED_HEADER: &str = "howlpc-skills 3";
/// Headers of files saved before the app was renamed from Zipline to Howl.
pub const ZIPLINE_LEGACY_HEADER: &str = "zipline-skills 1";
pub const ZIPLINE_TASKS_HEADER: &str = "zipline-skills 2";

/// The mark on a saved write whose text the person gave.
const GIVEN: &str = "given";
/// The mark on a saved write whose text the person did not give.
const NOT_GIVEN: &str = "not-given";

/// What a saved-tasks file holds: its tasks, and the names of tasks with a text
/// write saved as routine and no record that the person gave the text, which replay
/// must refuse until they are saved again.
#[derive(Debug, Default)]
pub struct SavedTasks {
    pub tasks: Vec<Task>,
    pub needs_saving_again: BTreeSet<String>,
}

/// Write tasks in version 2, recording nothing about who gave a write's text.
pub fn encode_tasks<'a>(tasks: impl IntoIterator<Item = &'a Task>) -> String {
    let (_, body) = task_lines(tasks, &|_| false);
    format!("{TASKS_HEADER}\n{body}")
}

/// Write tasks recording who gave each text write: a task not in `unmarked` gets
/// its text writes marked, and the file is version 3 when any is. A task in
/// `unmarked` keeps its old lines, so a rewrite for another task never marks it.
pub fn encode_saved_tasks<'a>(
    tasks: impl IntoIterator<Item = &'a Task>,
    unmarked: &BTreeSet<String>,
) -> String {
    let (marked, body) = task_lines(tasks, &|task: &Task| !unmarked.contains(&task.name));
    let header = if marked { MARKED_HEADER } else { TASKS_HEADER };
    format!("{header}\n{body}")
}

fn task_lines<'a>(
    tasks: impl IntoIterator<Item = &'a Task>,
    marked: &dyn Fn(&Task) -> bool,
) -> (bool, String) {
    let mut any_marked = false;
    let mut text = String::new();
    for task in tasks {
        let mark = marked(task);
        let mut line = |fields: Vec<String>| {
            text.push_str(&fields.join("\t"));
            text.push('\n');
        };
        line(vec!["task".into(), escape(&task.name)]);
        if let Some(home) = &task.home {
            let (kind, app) = match &home.app {
                Some(app) => encode_app(app),
                None => ("none", String::new()),
            };
            let mut fields = vec!["home".into(), kind.into(), app];
            fields.extend(encode_window(&home.window));
            line(fields);
        }
        for step in &task.steps {
            if let TaskStep::Control {
                anchor,
                operation,
                impact,
            } = step
                && mark
                && writes_text(operation)
            {
                any_marked = true;
                let mark = if *impact == Impact::Routine {
                    GIVEN
                } else {
                    NOT_GIVEN
                };
                let mut fields = vec![
                    "write".into(),
                    impact_name(*impact).into(),
                    mark.into(),
                    encode_anchor(anchor),
                ];
                fields.extend(encode_operation(operation));
                line(fields);
                continue;
            }
            line(encode_step(step));
        }
    }
    (any_marked, text)
}

/// Read a skills file of any supported version; version 1 skills become tasks with no
/// app identity and routine recorded impact.
pub fn decode_tasks(text: &str) -> Result<Vec<Task>, DecodeError> {
    decode_saved_tasks(text).map(|saved| saved.tasks)
}

/// Read a skills file of any supported version with what its marks say about the
/// text writes that cannot be trusted to replay unasked.
pub fn decode_saved_tasks(text: &str) -> Result<SavedTasks, DecodeError> {
    match text.lines().next() {
        Some(LEGACY_HEADER | ZIPLINE_LEGACY_HEADER) => {
            let tasks: Vec<Task> = decode_skills(text)?.iter().map(Task::from_skill).collect();
            let needs_saving_again = tasks
                .iter()
                .filter(|task| task.steps.iter().any(unmarked_routine_write))
                .map(|task| task.name.clone())
                .collect();
            Ok(SavedTasks {
                tasks,
                needs_saving_again,
            })
        }
        Some(TASKS_HEADER | ZIPLINE_TASKS_HEADER) => decode_body(text, false),
        Some(MARKED_HEADER) => decode_body(text, true),
        Some(header) if is_newer(header) => Err(DecodeError {
            line: 1,
            message: "this saved-tasks file was made by a newer version of Howl",
        }),
        _ => Err(DecodeError {
            line: 1,
            message: "missing or unsupported header",
        }),
    }
}

/// Whether `header` names a version after the newest this build reads.
fn is_newer(header: &str) -> bool {
    header
        .strip_prefix("howlpc-skills ")
        .and_then(|version| version.trim().parse::<u32>().ok())
        .is_some_and(|version| version > 3)
}

/// Whether this task holds a routine text write with no record that the person
/// gave the text, so replay must refuse it until it is saved again.
pub fn needs_saving_again(task: &Task) -> bool {
    task.steps.iter().any(unmarked_routine_write)
}

/// A text write saved as routine with no record that the person gave the text:
/// the model may have chosen it, so replay cannot run it unasked.
fn unmarked_routine_write(step: &TaskStep) -> bool {
    matches!(
        step,
        TaskStep::Control {
            operation,
            impact: Impact::Routine,
            ..
        } if writes_text(operation)
    )
}

/// Whether this operation types text a person could have given or a model chosen.
pub(crate) fn writes_text(operation: &TaskOperation) -> bool {
    matches!(
        operation,
        TaskOperation::Set(_) | TaskOperation::Append(_) | TaskOperation::AppendSpoken(_)
    )
}

fn encode_step(step: &TaskStep) -> Vec<String> {
    let mut fields: Vec<String> = Vec::new();
    match step {
        TaskStep::Control {
            anchor,
            operation,
            impact,
        } => {
            fields.extend(["control".into(), impact_name(*impact).into()]);
            fields.push(encode_anchor(anchor));
            fields.extend(encode_operation(operation));
        }
        TaskStep::Check { role, name } => fields.extend([
            "check".into(),
            encode_anchor(&Anchor {
                role: *role,
                name: name.to_string(),
            }),
        ]),
        TaskStep::Open {
            app,
            window,
            impact,
        } => {
            let (kind, app) = encode_app(app);
            fields.extend(["open".into(), impact_name(*impact).into(), kind.into(), app]);
            fields.extend(encode_window(window));
        }
        TaskStep::SwitchTo(window) => {
            fields.push("switch".into());
            fields.extend(encode_window(window));
        }
        TaskStep::Press { chord, impact } => {
            fields.extend(["press".into(), impact_name(*impact).into(), escape(chord)]);
        }
        TaskStep::WaitFor { window, timeout } => {
            fields.extend(["wait".into(), timeout.as_millis().to_string()]);
            fields.extend(encode_window(window));
        }
    }
    fields
}

fn decode_body(text: &str, recorded: bool) -> Result<SavedTasks, DecodeError> {
    let mut saved = SavedTasks::default();
    for (index, raw) in text.lines().enumerate().skip(1) {
        let line = index + 1;
        if raw.is_empty() {
            continue;
        }
        let error = |message| DecodeError { line, message };
        let fields = raw
            .split('\t')
            .map(unescape)
            .collect::<Option<Vec<_>>>()
            .ok_or(error("invalid escape"))?;
        let fields: Vec<&str> = fields.iter().map(String::as_str).collect();
        if let ["task", name] = fields[..] {
            saved.tasks.push(Task {
                name: name.to_owned(),
                home: None,
                steps: Vec::new(),
            });
            continue;
        }
        let task = saved
            .tasks
            .last_mut()
            .ok_or(error("step before any task"))?;
        let anchor = |role, name| decode_anchor(role, name).ok_or(error("unknown role"));
        let impact = |name| decode_impact(name).ok_or(error("unknown impact"));
        let window = |fields| decode_window(fields).ok_or(error("invalid window"));
        let (step, marked) = match fields[..] {
            ["home", kind, app, ref rest @ ..] if task.home.is_none() && task.steps.is_empty() => {
                task.home = Some(Place {
                    app: match kind {
                        "none" if app.is_empty() => None,
                        kind => Some(decode_app(kind, app).ok_or(error("invalid app"))?),
                    },
                    window: window(rest)?,
                });
                continue;
            }
            ["control", level, role, name, ref operation @ ..] => (
                TaskStep::Control {
                    anchor: anchor(role, name)?,
                    operation: decode_operation(operation).ok_or(error("unknown operation"))?,
                    impact: impact(level)?,
                },
                false,
            ),
            ["write", level, mark, role, name, ref operation @ ..] if recorded => {
                let operation = decode_operation(operation).ok_or(error("unknown operation"))?;
                if !writes_text(&operation) {
                    return Err(error("unknown step"));
                }
                (
                    TaskStep::Control {
                        anchor: anchor(role, name)?,
                        operation,
                        impact: impact(level)?,
                    },
                    mark == GIVEN,
                )
            }
            ["check", role, name] => (
                TaskStep::Check {
                    role: anchor(role, "")?.role,
                    name: Template::parse(name).ok_or(error("invalid check name"))?,
                },
                false,
            ),
            ["open", level, kind, app, ref rest @ ..] => (
                TaskStep::Open {
                    app: decode_app(kind, app).ok_or(error("invalid app"))?,
                    window: window(rest)?,
                    impact: impact(level)?,
                },
                false,
            ),
            ["switch", ref rest @ ..] => (TaskStep::SwitchTo(window(rest)?), false),
            ["press", level, chord] if !chord.trim().is_empty() => (
                TaskStep::Press {
                    chord: chord.to_owned(),
                    impact: impact(level)?,
                },
                false,
            ),
            ["wait", millis, ref rest @ ..] => (
                TaskStep::WaitFor {
                    timeout: Duration::from_millis(
                        millis.parse().map_err(|_| error("invalid wait"))?,
                    ),
                    window: window(rest)?,
                },
                false,
            ),
            _ => return Err(error("unknown step")),
        };
        if !marked && unmarked_routine_write(&step) {
            saved.needs_saving_again.insert(task.name.clone());
        }
        task.steps.push(step);
    }
    Ok(saved)
}

fn impact_name(impact: Impact) -> &'static str {
    match impact {
        Impact::Routine => "routine",
        Impact::Send => "send",
        Impact::Delete => "delete",
        Impact::Pay => "pay",
        Impact::Permissions => "permissions",
        Impact::Install => "install",
        Impact::Move => "move",
        Impact::Unknown => "unknown",
        Impact::AdminOrUac => "admin",
    }
}

fn decode_impact(name: &str) -> Option<Impact> {
    Some(match name {
        "routine" => Impact::Routine,
        "send" => Impact::Send,
        "delete" => Impact::Delete,
        "pay" => Impact::Pay,
        "permissions" => Impact::Permissions,
        "install" => Impact::Install,
        "move" => Impact::Move,
        "unknown" => Impact::Unknown,
        "admin" => Impact::AdminOrUac,
        _ => return None,
    })
}

fn encode_app(app: &AppRef) -> (&'static str, String) {
    match app {
        AppRef::Name(name) => ("name", escape(name)),
        AppRef::Path(path) => ("path", escape(&path.to_string_lossy())),
        AppRef::Shell { target, .. } => ("shell", escape(target)),
    }
}

fn decode_app(kind: &str, app: &str) -> Option<AppRef> {
    match kind {
        "name" if !app.trim().is_empty() => Some(AppRef::Name(app.to_owned())),
        "path" if !app.trim().is_empty() => Some(AppRef::Path(PathBuf::from(app))),
        "shell" if !app.trim().is_empty() => Some(AppRef::Shell {
            target: app.to_owned(),
            program: None,
        }),
        _ => None,
    }
}

fn encode_window(window: &WindowMatch) -> [String; 3] {
    let (kind, title) = match &window.title {
        None => ("none", String::new()),
        Some(TitleMatch::Exact(title)) => ("exact", title.to_string()),
        Some(TitleMatch::Contains(title)) => ("contains", title.to_string()),
    };
    [
        escape(window.process.as_deref().unwrap_or_default()),
        kind.into(),
        escape(&title),
    ]
}

fn decode_window(fields: &[&str]) -> Option<WindowMatch> {
    let [process, kind, title] = fields else {
        return None;
    };
    let window = WindowMatch {
        process: (!process.trim().is_empty()).then(|| (*process).to_owned()),
        title: match *kind {
            "none" if title.is_empty() => None,
            "exact" => Some(TitleMatch::Exact(Template::parse(title)?)),
            "contains" => Some(TitleMatch::Contains(Template::parse(title)?)),
            _ => return None,
        },
    };
    (window.process.is_some() || window.title.is_some()).then_some(window)
}

fn encode_operation(operation: &TaskOperation) -> Vec<String> {
    let text = |template: &Template| escape(&template.to_string());
    match operation {
        TaskOperation::Invoke => vec!["invoke".into()],
        TaskOperation::DoubleClick => vec!["double-click".into()],
        TaskOperation::Focus => vec!["focus".into()],
        TaskOperation::Set(value) => vec!["set".into(), text(value)],
        TaskOperation::Append(value) => vec!["append".into(), text(value)],
        TaskOperation::AppendSpoken(value) => vec!["spoken-append".into(), text(value)],
        TaskOperation::Toggle => vec!["toggle".into()],
        TaskOperation::Select => vec!["select".into()],
        TaskOperation::Scroll { lines } => vec!["scroll".into(), lines.to_string()],
        TaskOperation::CreateFolder(name) => vec!["create-folder".into(), text(name)],
        TaskOperation::Rename { item, name } => vec!["rename".into(), text(item), text(name)],
        TaskOperation::Move { item, folder } => vec!["move".into(), text(item), text(folder)],
    }
}

fn decode_operation(fields: &[&str]) -> Option<TaskOperation> {
    let text = |value: &str| Template::parse(value);
    Some(match *fields {
        ["invoke"] => TaskOperation::Invoke,
        ["double-click"] => TaskOperation::DoubleClick,
        ["focus"] => TaskOperation::Focus,
        ["set", value] => TaskOperation::Set(text(value)?),
        ["append", value] => TaskOperation::Append(text(value)?),
        ["spoken-append", value] => TaskOperation::AppendSpoken(text(value)?),
        ["toggle"] => TaskOperation::Toggle,
        ["select"] => TaskOperation::Select,
        ["scroll", lines] => TaskOperation::Scroll {
            lines: lines.parse().ok()?,
        },
        ["create-folder", name] => TaskOperation::CreateFolder(text(name)?),
        ["rename", item, name] => TaskOperation::Rename {
            item: text(item)?,
            name: text(name)?,
        },
        ["move", item, folder] => TaskOperation::Move {
            item: text(item)?,
            folder: text(folder)?,
        },
        _ => return None,
    })
}
