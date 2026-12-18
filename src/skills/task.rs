use super::contract::{Anchor, Skill, SkillStep};
use crate::{
    actions::contract::{ExplorerCommand, Operation},
    safety::contract::Impact,
    uia::contract::Role,
};
use std::{collections::BTreeMap, fmt, path::PathBuf, time::Duration};

/// Text saved with a task, where `{name}` stands for a parameter supplied at replay.
/// A literal brace is written `{{` or `}}`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Template(Vec<Piece>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    Parameter(String),
}

impl Template {
    pub fn literal(text: impl Into<String>) -> Self {
        let mut template = Self::default();
        template.push_text(&text.into());
        template
    }

    pub fn parameter(name: impl Into<String>) -> Self {
        Self(vec![Piece::Parameter(name.into())])
    }

    /// Store `text` with every occurrence of a parameter's value replaced by that
    /// parameter, longest value first. Empty values are ignored.
    pub fn from_values(text: &str, parameters: &[(&str, &str)]) -> Self {
        let mut values: Vec<_> = parameters
            .iter()
            .filter(|(name, value)| !value.is_empty() && is_parameter_name(name))
            .collect();
        values.sort_by_key(|(_, value)| std::cmp::Reverse(value.len()));
        let mut template = Self::default();
        let mut rest = text;
        'scan: while !rest.is_empty() {
            for (name, value) in &values {
                if let Some(tail) = rest.strip_prefix(*value) {
                    template.0.push(Piece::Parameter((*name).to_owned()));
                    rest = tail;
                    continue 'scan;
                }
            }
            let next = rest.chars().next().expect("rest is not empty");
            template.push_text(&next.to_string());
            rest = &rest[next.len_utf8()..];
        }
        template
    }

    /// Parse the saved form; `None` for an unbalanced brace or an invalid parameter name.
    pub fn parse(text: &str) -> Option<Self> {
        let mut template = Self::default();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '{' if chars.peek() == Some(&'{') => {
                    chars.next();
                    template.push_text("{");
                }
                '}' if chars.peek() == Some(&'}') => {
                    chars.next();
                    template.push_text("}");
                }
                '{' => {
                    let mut name = String::new();
                    loop {
                        match chars.next()? {
                            '}' => break,
                            c => name.push(c),
                        }
                    }
                    if !is_parameter_name(&name) {
                        return None;
                    }
                    template.0.push(Piece::Parameter(name));
                }
                '}' => return None,
                c => template.push_text(&c.to_string()),
            }
        }
        Some(template)
    }

    pub fn pieces(&self) -> &[Piece] {
        &self.0
    }

    pub fn parameters(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter_map(|piece| match piece {
            Piece::Parameter(name) => Some(name.as_str()),
            Piece::Text(_) => None,
        })
    }

    /// The text when the template has no parameters.
    pub fn as_literal(&self) -> Option<String> {
        self.0
            .iter()
            .map(|piece| match piece {
                Piece::Text(text) => Some(text.as_str()),
                Piece::Parameter(_) => None,
            })
            .collect()
    }

    /// The parameter name when the template is exactly one parameter.
    pub fn as_parameter(&self) -> Option<&str> {
        match &self.0[..] {
            [Piece::Parameter(name)] => Some(name),
            _ => None,
        }
    }

    pub fn fill(&self, values: &Values) -> Result<String, MissingParameters> {
        let mut text = String::new();
        let mut missing = Vec::new();
        for piece in &self.0 {
            match piece {
                Piece::Text(literal) => text.push_str(literal),
                Piece::Parameter(name) => match values.get(name) {
                    Some(value) => text.push_str(value),
                    None => missing.push(name.clone()),
                },
            }
        }
        if missing.is_empty() {
            Ok(text)
        } else {
            Err(MissingParameters(missing))
        }
    }

    fn push_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(Piece::Text(last)) = self.0.last_mut() {
            last.push_str(text);
        } else {
            self.0.push(Piece::Text(text.to_owned()));
        }
    }
}

impl fmt::Display for Template {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for piece in &self.0 {
            match piece {
                Piece::Text(text) => f.write_str(&text.replace('{', "{{").replace('}', "}}"))?,
                Piece::Parameter(name) => write!(f, "{{{name}}}")?,
            }
        }
        Ok(())
    }
}

pub(crate) fn is_parameter_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.contains(['{', '}'])
}

/// Parameter names compare ignoring case, spacing and punctuation, so a spoken "file name"
/// supplies `File_Name`.
pub fn parameter_key(name: &str) -> String {
    name.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parameter values supplied for one replay.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Values(BTreeMap<String, String>);

impl Values {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(&parameter_key(name)).map(String::as_str)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingParameters(pub Vec<String>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindError {
    /// The task needs these parameters and no value was given.
    Missing(Vec<String>),
    /// Different values were given for the same parameter.
    Conflicting(String),
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BindError::Missing(names) => {
                let names: Vec<_> = names.iter().map(|name| format!("'{name}'")).collect();
                write!(f, "needs a value for {}", names.join(" and "))
            }
            BindError::Conflicting(name) => write!(f, "was given two values for '{name}'"),
        }
    }
}

/// A program that can be opened, mirroring the action layer's app specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppRef {
    /// A program name such as `notepad`.
    Name(String),
    /// An absolute path to the program.
    Path(PathBuf),
    /// What the shell opens, as a Start menu entry (`shell:AppsFolder\<id>`), folder,
    /// file or link is opened. `program` is the process its window shows up in, when
    /// known: a replay takes it from the window the step expects, so the window is told
    /// apart by the same evidence the recorded launch used.
    Shell {
        target: String,
        program: Option<String>,
    },
}

impl AppRef {
    /// The app exactly as it opens, for the planner finishing a replay; never for a log,
    /// a question or a notice, which use [`AppRef::label`].
    pub fn operand(&self) -> String {
        match self {
            AppRef::Shell { target, .. } => target.clone(),
            app => app.label(),
        }
    }

    /// The app as people and the activity log are told it: a shell target with a mail
    /// draft's recipients and words, or a link's query, hidden (see
    /// [`crate::actions::open::for_log`]).
    pub fn label(&self) -> String {
        match self {
            AppRef::Name(name) => name.clone(),
            AppRef::Path(path) => path.display().to_string(),
            AppRef::Shell { target, .. } => crate::actions::open::for_log(target),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TitleMatch<T = Template> {
    Exact(T),
    Contains(T),
}

/// A top-level window by process, title or both, mirroring the action layer's window query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowMatch<T = Template> {
    /// `notepad`, `notepad.exe` or a full path all match `Notepad.exe`.
    pub process: Option<String>,
    pub title: Option<TitleMatch<T>>,
}

impl WindowMatch {
    pub fn process(name: impl Into<String>) -> Self {
        Self {
            process: Some(name.into()),
            title: None,
        }
    }

    pub fn fill(&self, values: &Values) -> Result<WindowMatch<String>, MissingParameters> {
        Ok(WindowMatch {
            process: self.process.clone(),
            title: match &self.title {
                None => None,
                Some(TitleMatch::Exact(title)) => Some(TitleMatch::Exact(title.fill(values)?)),
                Some(TitleMatch::Contains(title)) => {
                    Some(TitleMatch::Contains(title.fill(values)?))
                }
            },
        })
    }

    fn parameters(&self) -> impl Iterator<Item = &str> {
        self.title.iter().flat_map(|title| match title {
            TitleMatch::Exact(title) | TitleMatch::Contains(title) => title.parameters(),
        })
    }
}

impl WindowMatch<String> {
    /// Case-insensitive, like the action layer: a match needs a non-empty criterion and
    /// every given criterion to hold.
    pub fn matches(&self, window: &WindowView) -> bool {
        let process = self.process.as_deref().map(process_stem);
        let title = match &self.title {
            Some(TitleMatch::Exact(text) | TitleMatch::Contains(text)) => text.trim(),
            None => "",
        };
        if process.as_deref().is_none_or(str::is_empty) && title.is_empty() {
            return false;
        }
        let window_title = window.title.trim().to_lowercase();
        let title_ok = match &self.title {
            None => true,
            Some(TitleMatch::Exact(text)) => window_title == text.trim().to_lowercase(),
            Some(TitleMatch::Contains(text)) => window_title.contains(&text.trim().to_lowercase()),
        };
        let process_ok = process.is_none_or(|stem| stem == process_stem(&window.process));
        title_ok && process_ok
    }
}

impl<T: fmt::Display> WindowMatch<T> {
    /// The window in words, with its title or program kept apart.
    pub fn description(&self) -> Description {
        let quoted = |before: &str, title: &T, after: &str| {
            Description::default()
                .words(format!("\"{before}"))
                .given(title.to_string())
                .words(format!("{after}\""))
        };
        match (&self.process, &self.title) {
            (_, Some(TitleMatch::Exact(title))) => quoted("", title, ""),
            (_, Some(TitleMatch::Contains(title))) => quoted("…", title, "…"),
            (Some(process), None) => Description::default().given(process_stem(process)),
            (None, None) => Description::default().words("any window"),
        }
    }
}

impl<T: fmt::Display> fmt::Display for WindowMatch<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.description().fmt(f)
    }
}

/// `C:\Windows\notepad.EXE` and `Notepad` both become `notepad`.
pub fn process_stem(name: &str) -> String {
    let file = name.trim().rsplit(['\\', '/']).next().unwrap_or_default();
    let lower = file.to_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_owned()
}

/// A visible top-level window as the host reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowView {
    pub title: String,
    /// The window class, such as `#32770` for a standard dialog.
    pub class: String,
    /// The process image name, such as `notepad.exe`; empty when unknown.
    pub process: String,
}

/// Where a task, or the steps after an open or switch, expect to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// How to start the app when no matching window is open; `None` when it cannot be started.
    pub app: Option<AppRef>,
    pub window: WindowMatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskOperation {
    Invoke,
    DoubleClick,
    Focus,
    Set(Template),
    Append(Template),
    AppendSpoken(Template),
    Toggle,
    Select,
    Scroll { lines: i32 },
    CreateFolder(Template),
    Rename { item: Template, name: Template },
    Move { item: Template, folder: Template },
}

impl TaskOperation {
    /// Save an executed operation, replacing parameter values in its text.
    pub fn from_operation(operation: &Operation, parameters: &[(&str, &str)]) -> Self {
        let text = |value: &str| Template::from_values(value, parameters);
        match operation {
            Operation::Invoke => TaskOperation::Invoke,
            Operation::DoubleClick => TaskOperation::DoubleClick,
            Operation::Focus => TaskOperation::Focus,
            Operation::SetValue(value) => TaskOperation::Set(text(value)),
            Operation::Append(value) => TaskOperation::Append(text(value)),
            Operation::AppendSpoken(value) => TaskOperation::AppendSpoken(text(value)),
            Operation::Toggle => TaskOperation::Toggle,
            Operation::Select => TaskOperation::Select,
            Operation::Scroll { lines } => TaskOperation::Scroll { lines: *lines },
            Operation::Explorer(ExplorerCommand::CreateFolder(name)) => {
                TaskOperation::CreateFolder(text(name))
            }
            Operation::Explorer(ExplorerCommand::Rename { item, name }) => TaskOperation::Rename {
                item: text(item),
                name: text(name),
            },
            Operation::Explorer(ExplorerCommand::Move { item, folder }) => TaskOperation::Move {
                item: text(item),
                folder: text(folder),
            },
        }
    }

    pub fn fill(&self, values: &Values) -> Result<Operation, MissingParameters> {
        Ok(match self {
            TaskOperation::Invoke => Operation::Invoke,
            TaskOperation::DoubleClick => Operation::DoubleClick,
            TaskOperation::Focus => Operation::Focus,
            TaskOperation::Set(value) => Operation::SetValue(value.fill(values)?),
            TaskOperation::Append(value) => Operation::Append(value.fill(values)?),
            TaskOperation::AppendSpoken(value) => Operation::AppendSpoken(value.fill(values)?),
            TaskOperation::Toggle => Operation::Toggle,
            TaskOperation::Select => Operation::Select,
            TaskOperation::Scroll { lines } => Operation::Scroll { lines: *lines },
            TaskOperation::CreateFolder(name) => {
                Operation::Explorer(ExplorerCommand::CreateFolder(name.fill(values)?))
            }
            TaskOperation::Rename { item, name } => Operation::Explorer(ExplorerCommand::Rename {
                item: item.fill(values)?,
                name: name.fill(values)?,
            }),
            TaskOperation::Move { item, folder } => Operation::Explorer(ExplorerCommand::Move {
                item: item.fill(values)?,
                folder: folder.fill(values)?,
            }),
        })
    }

    fn templates(&self) -> Vec<&Template> {
        match self {
            TaskOperation::Set(value)
            | TaskOperation::Append(value)
            | TaskOperation::AppendSpoken(value)
            | TaskOperation::CreateFolder(value) => vec![value],
            TaskOperation::Rename { item, name: other }
            | TaskOperation::Move {
                item,
                folder: other,
            } => vec![item, other],
            TaskOperation::Invoke
            | TaskOperation::DoubleClick
            | TaskOperation::Focus
            | TaskOperation::Toggle
            | TaskOperation::Select
            | TaskOperation::Scroll { .. } => Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskStep {
    /// Act on a control in the current window. `impact` is the class recorded when the
    /// task was saved; replay re-checks the live control and asks for anything not routine.
    Control {
        anchor: Anchor,
        operation: TaskOperation,
        impact: Impact,
    },
    /// A control with this role and name must be present in the current window (within the
    /// replay timeout) before replay continues. The name may hold parameters.
    Check { role: Role, name: Template },
    /// Start a program; later steps expect `window`.
    Open {
        app: AppRef,
        window: WindowMatch,
        impact: Impact,
    },
    /// Bring a window to the front; later steps expect it.
    SwitchTo(WindowMatch),
    /// Press a key or chord, such as `Ctrl+S`, in the current window.
    Press { chord: String, impact: Impact },
    /// Wait until a window appears, without making it the current window.
    WaitFor {
        window: WindowMatch,
        timeout: Duration,
    },
}

impl TaskStep {
    pub fn recorded_impact(&self) -> Impact {
        match self {
            TaskStep::Control { impact, .. }
            | TaskStep::Open { impact, .. }
            | TaskStep::Press { impact, .. } => *impact,
            TaskStep::Check { .. } | TaskStep::SwitchTo(_) | TaskStep::WaitFor { .. } => {
                Impact::Routine
            }
        }
    }

    fn parameters(&self) -> Vec<&str> {
        match self {
            TaskStep::Control { operation, .. } => operation
                .templates()
                .into_iter()
                .flat_map(Template::parameters)
                .collect(),
            TaskStep::Open { window, .. }
            | TaskStep::SwitchTo(window)
            | TaskStep::WaitFor { window, .. } => window.parameters().collect(),
            TaskStep::Check { name, .. } => name.parameters().collect(),
            TaskStep::Press { .. } => Vec::new(),
        }
    }
}

impl TaskStep {
    /// The step in words, with the text the person or an app gave kept apart.
    pub fn description(&self) -> Description {
        match self {
            TaskStep::Control {
                anchor, operation, ..
            } => {
                let target = anchor_label(anchor.role, &anchor.name);
                let quoted = |words: &str, text: String| {
                    Description::default()
                        .words(format!("{words} \""))
                        .given(text)
                        .words("\"")
                };
                match operation {
                    TaskOperation::Invoke => Description::default().words("press ").then(target),
                    TaskOperation::DoubleClick => {
                        Description::default().words("double-click ").then(target)
                    }
                    TaskOperation::Focus => Description::default().words("focus ").then(target),
                    TaskOperation::Set(value) => quoted("type", value.to_string())
                        .words(" into ")
                        .then(target),
                    TaskOperation::Append(value) | TaskOperation::AppendSpoken(value) => {
                        quoted("add", value.to_string()).words(" to ").then(target)
                    }
                    TaskOperation::Toggle => Description::default().words("toggle ").then(target),
                    TaskOperation::Select => Description::default().words("select ").then(target),
                    TaskOperation::Scroll { lines } => Description::default()
                        .words("scroll ")
                        .then(target)
                        .words(format!(" by {lines}")),
                    TaskOperation::CreateFolder(name) => quoted("create folder", name.to_string())
                        .words(" in ")
                        .then(target),
                    TaskOperation::Rename { item, name } => quoted("rename", item.to_string())
                        .then(quoted(" to", name.to_string()))
                        .words(" in ")
                        .then(target),
                    TaskOperation::Move { item, folder } => quoted("move", item.to_string())
                        .then(quoted(" to", folder.to_string()))
                        .words(" in ")
                        .then(target),
                }
            }
            TaskStep::Check { role, name } => Description::default()
                .words("check that ")
                .then(anchor_label(*role, &name.to_string()))
                .words(" appears"),
            TaskStep::Open { app, .. } => Description::default().words("open ").given(app.label()),
            TaskStep::SwitchTo(window) => Description::default()
                .words("switch to ")
                .then(window.description()),
            TaskStep::Press { chord, .. } => Description::default().words("press ").keys(chord),
            TaskStep::WaitFor { window, .. } => Description::default()
                .words("wait for window ")
                .then(window.description()),
        }
    }
}

impl TaskStep {
    /// The step as the planner is told it when it finishes a replay: as it is described,
    /// but with what an open opens exactly, so a link's query or a draft's words survive.
    pub fn for_planner(&self) -> String {
        match self {
            TaskStep::Open { app, .. } => Description::default()
                .words("open ")
                .given(app.operand())
                .to_string(),
            step => step.to_string(),
        }
    }
}

impl fmt::Display for TaskStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.description().fmt(f)
    }
}

/// A control by its kind and its quoted name.
fn anchor_label(role: Role, name: &str) -> Description {
    Description::default().control(role, name)
}

/// A description in parts: Howl's own words, and the text the person or an app gave or
/// the keys a step presses, kept apart so a record of it can write each one its own way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Description(Vec<Part>);

/// One part of a [`Description`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// Howl's own words.
    Words(String),
    /// A name, value, title, app or path that the person or an app gave.
    Given(String),
    /// Keys a step presses.
    Keys(String),
    /// A control by its kind and its quoted name, which an app or the recording gave.
    Control { role: Role, name: String },
}

impl Description {
    /// Acting on the control `name`, of kind `role`, that a step was not saved with.
    pub fn acting_on(role: Role, name: &str) -> Self {
        Description::default().words("act on ").control(role, name)
    }

    pub fn words(self, words: impl Into<String>) -> Self {
        self.push(Part::Words(words.into()))
    }

    pub fn given(self, text: impl Into<String>) -> Self {
        self.push(Part::Given(text.into()))
    }

    pub fn control(self, role: Role, name: impl Into<String>) -> Self {
        self.push(Part::Control {
            role,
            name: name.into(),
        })
    }

    pub fn keys(self, keys: impl Into<String>) -> Self {
        self.push(Part::Keys(keys.into()))
    }

    pub fn then(mut self, rest: Description) -> Self {
        self.0.extend(rest.0);
        self
    }

    pub fn parts(&self) -> &[Part] {
        &self.0
    }

    fn push(mut self, part: Part) -> Self {
        self.0.push(part);
        self
    }
}

impl fmt::Display for Description {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|part| match part {
            Part::Words(text) | Part::Given(text) | Part::Keys(text) => f.write_str(text),
            Part::Control { role, name } => {
                let kind = match role {
                    Role::Button => "button",
                    Role::Edit => "field",
                    Role::Checkbox => "checkbox",
                    Role::Document => "document",
                    Role::Other => "item",
                };
                write!(f, "{kind} \"{name}\"")
            }
        })
    }
}

/// A saved task: where it runs, and the steps that replay it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub name: String,
    /// The app and window the first step expects; `None` for tasks saved before app
    /// identity existed, which replay in whatever window is in front.
    pub home: Option<Place>,
    pub steps: Vec<TaskStep>,
}

impl Task {
    /// Parameter names in first-use order, each once.
    pub fn parameters(&self) -> Vec<&str> {
        let mut names: Vec<&str> = Vec::new();
        let home = self.home.iter().flat_map(|home| home.window.parameters());
        for name in home.chain(self.steps.iter().flat_map(TaskStep::parameters)) {
            if !names
                .iter()
                .any(|known| parameter_key(known) == parameter_key(name))
            {
                names.push(name);
            }
        }
        names
    }

    /// Match supplied values to this task's parameters. Extra values are ignored.
    pub fn bind(&self, supplied: &[(&str, &str)]) -> Result<Values, BindError> {
        let mut values = BTreeMap::new();
        let mut missing = Vec::new();
        for name in self.parameters() {
            let key = parameter_key(name);
            let mut given = supplied
                .iter()
                .filter(|(supplied, _)| parameter_key(supplied) == key)
                .map(|(_, value)| *value);
            match given.next() {
                Some(value) if given.all(|other| other == value) => {
                    values.insert(key, value.to_owned());
                }
                Some(_) => return Err(BindError::Conflicting(name.to_owned())),
                None => missing.push(name.to_owned()),
            }
        }
        if missing.is_empty() {
            Ok(Values(values))
        } else {
            Err(BindError::Missing(missing))
        }
    }

    pub fn from_skill(skill: &Skill) -> Self {
        let steps = skill
            .steps
            .iter()
            .map(|step| match step {
                SkillStep::Act { anchor, operation } => TaskStep::Control {
                    anchor: anchor.clone(),
                    operation: TaskOperation::from_operation(operation, &[]),
                    impact: Impact::Routine,
                },
                SkillStep::SetFromParameter { anchor, parameter } => TaskStep::Control {
                    anchor: anchor.clone(),
                    operation: TaskOperation::Set(Template::parameter(parameter)),
                    impact: Impact::Routine,
                },
                SkillStep::AppendFromParameter {
                    anchor,
                    parameter,
                    spoken,
                } => TaskStep::Control {
                    anchor: anchor.clone(),
                    operation: if *spoken {
                        TaskOperation::AppendSpoken(Template::parameter(parameter))
                    } else {
                        TaskOperation::Append(Template::parameter(parameter))
                    },
                    impact: Impact::Routine,
                },
                SkillStep::CheckPresent(anchor) => TaskStep::Check {
                    role: anchor.role,
                    name: Template::literal(&anchor.name),
                },
            })
            .collect();
        Self {
            name: skill.name.clone(),
            home: None,
            steps,
        }
    }

    /// The older skill form, for code that still replays skills. `None` when a step needs
    /// something that form cannot hold: a desktop step, a recorded impact other than
    /// routine, or text mixing parameters with other text.
    pub fn to_skill(&self) -> Option<Skill> {
        let steps = self
            .steps
            .iter()
            .map(|step| match step {
                TaskStep::Check { role, name } => Some(SkillStep::CheckPresent(Anchor {
                    role: *role,
                    name: name.as_literal()?,
                })),
                TaskStep::Control {
                    anchor,
                    operation,
                    impact: Impact::Routine,
                } => legacy_step(anchor, operation),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Skill {
            name: self.name.clone(),
            steps,
        })
    }
}

fn legacy_step(anchor: &Anchor, operation: &TaskOperation) -> Option<SkillStep> {
    let anchor = anchor.clone();
    let parameter = |value: &Template| value.as_parameter().map(str::to_owned);
    Some(match operation {
        TaskOperation::Set(value) if value.as_literal().is_none() => SkillStep::SetFromParameter {
            anchor,
            parameter: parameter(value)?,
        },
        TaskOperation::Append(value) | TaskOperation::AppendSpoken(value)
            if value.as_literal().is_none() =>
        {
            SkillStep::AppendFromParameter {
                anchor,
                parameter: parameter(value)?,
                spoken: matches!(operation, TaskOperation::AppendSpoken(_)),
            }
        }
        TaskOperation::CreateFolder(_)
        | TaskOperation::Rename { .. }
        | TaskOperation::Move { .. } => {
            return None;
        }
        operation => SkillStep::Act {
            anchor,
            operation: operation.fill(&Values::default()).ok()?,
        },
    })
}
