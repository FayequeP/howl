use super::contract::Anchor;
use super::{
    DecodeError, decode_anchor, decode_skills, encode_anchor, escape,
    task::{AppRef, Place, Task, TaskOperation, TaskStep, Template, TitleMatch, WindowMatch},
    unescape,
};
use crate::safety::contract::Impact;
use std::{path::PathBuf, time::Duration};

pub const LEGACY_HEADER: &str = "howlpc-skills 1";
pub const TASKS_HEADER: &str = "howlpc-skills 2";
/// Headers of files saved before the app was renamed from Zipline to Howl.
pub const ZIPLINE_LEGACY_HEADER: &str = "zipline-skills 1";
pub const ZIPLINE_TASKS_HEADER: &str = "zipline-skills 2";

/// Write tasks in the current format (version 2).
pub fn encode_tasks<'a>(tasks: impl IntoIterator<Item = &'a Task>) -> String {
    let mut text = format!("{TASKS_HEADER}\n");
    for task in tasks {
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
            line(encode_step(step));
        }
    }
    text
}

/// Read a skills file of any supported version; version 1 skills become tasks with no
/// app identity and routine recorded impact.
pub fn decode_tasks(text: &str) -> Result<Vec<Task>, DecodeError> {
    match text.lines().next() {
        Some(LEGACY_HEADER | ZIPLINE_LEGACY_HEADER) => {
            Ok(decode_skills(text)?.iter().map(Task::from_skill).collect())
        }
        Some(TASKS_HEADER | ZIPLINE_TASKS_HEADER) => decode_v2(text),
        _ => Err(DecodeError {
            line: 1,
            message: "missing or unsupported header",
        }),
    }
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

fn decode_v2(text: &str) -> Result<Vec<Task>, DecodeError> {
    let mut tasks: Vec<Task> = Vec::new();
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
            tasks.push(Task {
                name: name.to_owned(),
                home: None,
                steps: Vec::new(),
            });
            continue;
        }
        let task = tasks.last_mut().ok_or(error("step before any task"))?;
        let anchor = |role, name| decode_anchor(role, name).ok_or(error("unknown role"));
        let impact = |name| decode_impact(name).ok_or(error("unknown impact"));
        let window = |fields| decode_window(fields).ok_or(error("invalid window"));
        let step = match fields[..] {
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
            ["control", level, role, name, ref operation @ ..] => TaskStep::Control {
                anchor: anchor(role, name)?,
                operation: decode_operation(operation).ok_or(error("unknown operation"))?,
                impact: impact(level)?,
            },
            ["check", role, name] => TaskStep::Check {
                role: anchor(role, "")?.role,
                name: Template::parse(name).ok_or(error("invalid check name"))?,
            },
            ["open", level, kind, app, ref rest @ ..] => TaskStep::Open {
                app: decode_app(kind, app).ok_or(error("invalid app"))?,
                window: window(rest)?,
                impact: impact(level)?,
            },
            ["switch", ref rest @ ..] => TaskStep::SwitchTo(window(rest)?),
            ["press", level, chord] if !chord.trim().is_empty() => TaskStep::Press {
                chord: chord.to_owned(),
                impact: impact(level)?,
            },
            ["wait", millis, ref rest @ ..] => TaskStep::WaitFor {
                timeout: Duration::from_millis(millis.parse().map_err(|_| error("invalid wait"))?),
                window: window(rest)?,
            },
            _ => return Err(error("unknown step")),
        };
        task.steps.push(step);
    }
    Ok(tasks)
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
