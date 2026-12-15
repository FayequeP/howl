pub mod contract;

use crate::{
    actions::contract::{Action, Operation},
    commands::same_name,
    uia::contract::{Element, Role, Snapshot, TreeQuality},
    verification::contract::Verification,
};
use contract::{
    Anchor, RecordingUnavailable, ReplayResolution, Skill, SkillRecorder, SkillReplayer, SkillStep,
    SkillStore,
};
use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct MemorySkills(HashMap<String, Skill>);

impl MemorySkills {
    pub fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.0.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }
}

impl SkillStore for MemorySkills {
    fn save(&mut self, skill: Skill) {
        self.0.insert(skill.name.clone(), skill);
    }

    fn find(&self, name: &str) -> Option<&Skill> {
        self.0.get(name)
    }
}

/// Skills persisted as one plain-text file, rewritten atomically on every save.
pub struct FileSkills {
    path: PathBuf,
    skills: BTreeMap<String, Skill>,
    write_error: Option<io::Error>,
}

impl FileSkills {
    /// Load the file at `path`; a missing file is an empty store.
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        Ok(Self {
            skills: read_skills(&path)?,
            path,
            write_error: None,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn names(&self) -> Vec<&str> {
        self.skills.keys().map(String::as_str).collect()
    }

    /// The error from the most recent failed write, if any. A later successful save clears it.
    pub fn take_write_error(&mut self) -> Option<io::Error> {
        self.write_error.take()
    }

    fn write(&self) -> io::Result<()> {
        let text = encode_skills(self.skills.values());
        let mut temporary = self.path.clone().into_os_string();
        temporary.push(".tmp");
        fs::write(&temporary, text)?;
        fs::rename(&temporary, &self.path)
    }
}

impl SkillStore for FileSkills {
    /// Merge with the file's current contents first, so saves through another store on
    /// the same path are kept. An unreadable file is left untouched.
    fn save(&mut self, skill: Skill) {
        let on_disk = read_skills(&self.path);
        if let Ok(on_disk) = &on_disk {
            self.skills.clone_from(on_disk);
        }
        self.skills.insert(skill.name.clone(), skill);
        self.write_error = on_disk.and_then(|_| self.write()).err();
    }

    fn find(&self, name: &str) -> Option<&Skill> {
        self.skills.get(name)
    }
}

fn read_skills(path: &Path) -> io::Result<BTreeMap<String, Skill>> {
    let skills = match fs::read_to_string(path) {
        Ok(text) => decode_skills(&text)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    Ok(skills
        .into_iter()
        .map(|skill| (skill.name.clone(), skill))
        .collect())
}

const FORMAT_HEADER: &str = "zipline-skills 1";

pub fn encode_skills<'a>(skills: impl IntoIterator<Item = &'a Skill>) -> String {
    let mut text = format!("{FORMAT_HEADER}\n");
    for skill in skills {
        text.push_str(&format!("skill\t{}\n", escape(&skill.name)));
        for step in &skill.steps {
            let line = match step {
                SkillStep::Act { anchor, operation } => {
                    format!(
                        "act\t{}\t{}",
                        encode_anchor(anchor),
                        encode_operation(operation)
                    )
                }
                SkillStep::SetFromParameter { anchor, parameter } => {
                    format!("param\t{}\t{}", encode_anchor(anchor), escape(parameter))
                }
                SkillStep::AppendFromParameter {
                    anchor,
                    parameter,
                    spoken,
                } => {
                    let tag = if *spoken {
                        "spoken-append-param"
                    } else {
                        "append-param"
                    };
                    format!("{tag}\t{}\t{}", encode_anchor(anchor), escape(parameter))
                }
                SkillStep::CheckPresent(anchor) => format!("check\t{}", encode_anchor(anchor)),
            };
            text.push_str(&line);
            text.push('\n');
        }
    }
    text
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeError {
    pub line: usize,
    pub message: &'static str,
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "skills line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for DecodeError {}

pub fn decode_skills(text: &str) -> Result<Vec<Skill>, DecodeError> {
    let mut lines = text
        .lines()
        .enumerate()
        .map(|(index, line)| (index + 1, line));
    match lines.next() {
        Some((_, FORMAT_HEADER)) => {}
        _ => {
            return Err(DecodeError {
                line: 1,
                message: "missing or unsupported header",
            });
        }
    }
    let mut skills: Vec<Skill> = Vec::new();
    for (line, raw) in lines {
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
        if let ["skill", name] = fields[..] {
            skills.push(Skill {
                name: name.to_string(),
                steps: Vec::new(),
            });
            continue;
        }
        let step = match fields[..] {
            ["act", role, name, ref operation @ ..] => SkillStep::Act {
                anchor: decode_anchor(role, name).ok_or(error("unknown role"))?,
                operation: decode_operation(operation).ok_or(error("unknown operation"))?,
            },
            ["param", role, name, parameter] => SkillStep::SetFromParameter {
                anchor: decode_anchor(role, name).ok_or(error("unknown role"))?,
                parameter: parameter.to_string(),
            },
            [
                tag @ ("append-param" | "spoken-append-param"),
                role,
                name,
                parameter,
            ] => SkillStep::AppendFromParameter {
                anchor: decode_anchor(role, name).ok_or(error("unknown role"))?,
                parameter: parameter.to_string(),
                spoken: tag == "spoken-append-param",
            },
            ["check", role, name] => {
                SkillStep::CheckPresent(decode_anchor(role, name).ok_or(error("unknown role"))?)
            }
            _ => return Err(error("unknown step")),
        };
        skills
            .last_mut()
            .ok_or(error("step before any skill"))?
            .steps
            .push(step);
    }
    Ok(skills)
}

fn encode_anchor(anchor: &Anchor) -> String {
    let role = match anchor.role {
        Role::Button => "button",
        Role::Edit => "edit",
        Role::Checkbox => "checkbox",
        Role::Document => "document",
        Role::Other => "other",
    };
    format!("{role}\t{}", escape(&anchor.name))
}

fn decode_anchor(role: &str, name: &str) -> Option<Anchor> {
    let role = match role {
        "button" => Role::Button,
        "edit" => Role::Edit,
        "checkbox" => Role::Checkbox,
        "document" => Role::Document,
        "other" => Role::Other,
        _ => return None,
    };
    Some(Anchor {
        role,
        name: name.to_string(),
    })
}

fn encode_operation(operation: &Operation) -> String {
    match operation {
        Operation::Invoke => "invoke".into(),
        Operation::SetValue(value) => format!("set\t{}", escape(value)),
        Operation::Append(value) => format!("append\t{}", escape(value)),
        Operation::AppendSpoken(value) => format!("spoken-append\t{}", escape(value)),
        Operation::Toggle => "toggle".into(),
        Operation::Select => "select".into(),
        Operation::Scroll { lines } => format!("scroll\t{lines}"),
        Operation::Explorer(_) => "unsupported".into(),
    }
}

fn decode_operation(fields: &[&str]) -> Option<Operation> {
    Some(match fields {
        ["invoke"] => Operation::Invoke,
        ["set", value] => Operation::SetValue(value.to_string()),
        ["append", value] => Operation::Append(value.to_string()),
        ["spoken-append", value] => Operation::AppendSpoken(value.to_string()),
        ["toggle"] => Operation::Toggle,
        ["select"] => Operation::Select,
        ["scroll", lines] => Operation::Scroll {
            lines: lines.parse().ok()?,
        },
        _ => return None,
    })
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => escaped.push_str("\\\\"),
            '\t' => escaped.push_str("\\t"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            c => escaped.push(c),
        }
    }
    escaped
}

fn unescape(text: &str) -> Option<String> {
    let mut unescaped = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            unescaped.push(c);
            continue;
        }
        unescaped.push(match chars.next()? {
            '\\' => '\\',
            't' => '\t',
            'n' => '\n',
            'r' => '\r',
            _ => return None,
        });
    }
    Some(unescaped)
}

/// Records captured steps in memory until `finish` returns them as a skill.
#[derive(Default)]
pub struct MemoryRecorder {
    recording: Option<Skill>,
}

impl MemoryRecorder {
    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }
}

impl SkillRecorder for MemoryRecorder {
    fn start(&mut self, name: &str) -> Result<(), RecordingUnavailable> {
        if self.recording.is_some() || name.trim().is_empty() {
            return Err(RecordingUnavailable);
        }
        self.recording = Some(Skill {
            name: name.trim().to_string(),
            steps: Vec::new(),
        });
        Ok(())
    }

    fn capture(&mut self, step: SkillStep) -> Result<(), RecordingUnavailable> {
        self.recording
            .as_mut()
            .ok_or(RecordingUnavailable)?
            .steps
            .push(step);
        Ok(())
    }

    fn finish(&mut self) -> Result<Skill, RecordingUnavailable> {
        match self.recording.take() {
            Some(skill) if !skill.steps.is_empty() => Ok(skill),
            _ => Err(RecordingUnavailable),
        }
    }
}

/// Turn an executed action into a step anchored on the target's role and name, not its
/// reference. A typed value equal to a parameter value is stored as that parameter.
/// Returns `None` when the target is missing or its anchor would not be unique.
pub fn step_from_action(
    action: &Action,
    snapshot: &Snapshot,
    parameters: &[(&str, &str)],
) -> Option<SkillStep> {
    let element = snapshot
        .elements
        .iter()
        .find(|element| element.reference == action.target)?;
    let anchor = unique_anchor(element, snapshot)?;
    if let Operation::SetValue(value) | Operation::Append(value) | Operation::AppendSpoken(value) =
        &action.operation
        && let Some((parameter, _)) = parameters
            .iter()
            .find(|(_, parameter_value)| !parameter_value.is_empty() && parameter_value == value)
    {
        let parameter = parameter.to_string();
        return Some(if !matches!(action.operation, Operation::SetValue(_)) {
            SkillStep::AppendFromParameter {
                anchor,
                parameter,
                spoken: matches!(action.operation, Operation::AppendSpoken(_)),
            }
        } else {
            SkillStep::SetFromParameter { anchor, parameter }
        });
    }
    Some(SkillStep::Act {
        anchor,
        operation: action.operation.clone(),
    })
}

/// A check for the first uniquely named element that appeared between two snapshots.
pub fn postcondition(before: &Snapshot, after: &Snapshot) -> Option<SkillStep> {
    after
        .elements
        .iter()
        .filter(|element| {
            !before
                .elements
                .iter()
                .any(|old| old.role == element.role && same_name(&old.name, &element.name))
        })
        .find_map(|element| unique_anchor(element, after))
        .map(SkillStep::CheckPresent)
}

/// Capture a step only after it was verified, followed by its postcondition when the UI
/// shows one. Returns whether anything was captured.
pub fn capture_verified(
    recorder: &mut dyn SkillRecorder,
    action: &Action,
    verification: Verification,
    before: &Snapshot,
    after: &Snapshot,
    parameters: &[(&str, &str)],
) -> Result<bool, RecordingUnavailable> {
    if verification != Verification::Verified {
        return Ok(false);
    }
    let Some(step) = step_from_action(action, before, parameters) else {
        return Ok(false);
    };
    recorder.capture(step)?;
    if let Some(check) = postcondition(before, after) {
        recorder.capture(check)?;
    }
    Ok(true)
}

fn unique_anchor(element: &Element, snapshot: &Snapshot) -> Option<Anchor> {
    let anchor = Anchor {
        role: element.role,
        name: element.name.clone(),
    };
    (matching(&anchor, snapshot).count() == 1).then_some(anchor)
}

fn matching<'s>(anchor: &'s Anchor, snapshot: &'s Snapshot) -> impl Iterator<Item = &'s Element> {
    let by_role = |role| {
        snapshot
            .elements
            .iter()
            .filter(move |element| element.role == role && same_name(&element.name, &anchor.name))
    };
    let mut exact = by_role(anchor.role).peekable();
    if anchor.role == Role::Other && exact.peek().is_none() {
        by_role(Role::Document).peekable()
    } else {
        exact
    }
}

/// Resolve skill steps by semantic anchor against the current snapshot, with no model.
/// Missing, duplicate or unreadable targets are `Unresolved`, never guessed.
pub struct AnchorReplayer;

impl SkillReplayer for AnchorReplayer {
    fn resolve_step(
        &self,
        step: &SkillStep,
        snapshot: &Snapshot,
        parameters: &[(&str, &str)],
    ) -> ReplayResolution {
        if snapshot.quality == TreeQuality::Unavailable {
            return ReplayResolution::Unresolved;
        }
        let (anchor, operation) = match step {
            SkillStep::CheckPresent(anchor) => {
                return ReplayResolution::Check(matching(anchor, snapshot).next().is_some());
            }
            SkillStep::Act { anchor, operation } => (anchor, operation.clone()),
            SkillStep::SetFromParameter { anchor, parameter }
            | SkillStep::AppendFromParameter {
                anchor, parameter, ..
            } => {
                let mut values = parameters
                    .iter()
                    .filter(|(name, _)| name == parameter)
                    .map(|(_, value)| *value);
                match values.next() {
                    Some(value) if values.all(|other| other == value) => {
                        let operation = match step {
                            SkillStep::AppendFromParameter { spoken: true, .. } => {
                                Operation::AppendSpoken(value.to_string())
                            }
                            SkillStep::AppendFromParameter { spoken: false, .. } => {
                                Operation::Append(value.to_string())
                            }
                            _ => Operation::SetValue(value.to_string()),
                        };
                        (anchor, operation)
                    }
                    _ => return ReplayResolution::Unresolved,
                }
            }
        };
        let mut targets = matching(anchor, snapshot);
        match (targets.next(), targets.next()) {
            (Some(target), None) => ReplayResolution::Action(Action {
                target: target.reference,
                operation,
            }),
            _ => ReplayResolution::Unresolved,
        }
    }
}

pub struct NoRecorder;

impl SkillRecorder for NoRecorder {
    fn start(&mut self, _name: &str) -> Result<(), RecordingUnavailable> {
        Err(RecordingUnavailable)
    }

    fn capture(&mut self, _step: SkillStep) -> Result<(), RecordingUnavailable> {
        Err(RecordingUnavailable)
    }

    fn finish(&mut self) -> Result<Skill, RecordingUnavailable> {
        Err(RecordingUnavailable)
    }
}

pub struct NoReplay;

impl SkillReplayer for NoReplay {
    fn resolve_step(
        &self,
        _step: &SkillStep,
        _snapshot: &Snapshot,
        _parameters: &[(&str, &str)],
    ) -> ReplayResolution {
        ReplayResolution::Unresolved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uia::contract::ElementRef;

    #[test]
    fn legacy_other_anchor_replays_against_a_document_without_guessing() {
        let anchor = Anchor {
            role: Role::Other,
            name: "Course page".into(),
        };
        let operation = Operation::Scroll { lines: 3 };
        let step = SkillStep::Act {
            anchor: anchor.clone(),
            operation: operation.clone(),
        };
        let mut snapshot = Snapshot {
            version: 2,
            quality: TreeQuality::Usable,
            elements: vec![],
        };
        assert_eq!(
            AnchorReplayer.resolve_step(&step, &snapshot, &[]),
            ReplayResolution::Unresolved
        );
        let target = ElementRef { snapshot: 2, id: 1 };
        snapshot.elements.push(Element {
            reference: target,
            role: Role::Document,
            name: anchor.name.clone(),
        });
        assert_eq!(
            AnchorReplayer.resolve_step(&step, &snapshot, &[]),
            ReplayResolution::Action(Action { target, operation })
        );
        assert_eq!(
            AnchorReplayer.resolve_step(&SkillStep::CheckPresent(anchor.clone()), &snapshot, &[]),
            ReplayResolution::Check(true)
        );
    }

    #[test]
    fn scroll_pane_with_the_document_title_can_be_recorded_and_replayed() {
        let anchor = Anchor {
            role: Role::Other,
            name: "Course page".into(),
        };
        let element = |id, role| Element {
            reference: ElementRef { snapshot: 2, id },
            role,
            name: anchor.name.clone(),
        };
        let mut snapshot = Snapshot {
            version: 2,
            quality: TreeQuality::Usable,
            elements: vec![element(1, Role::Document), element(2, Role::Other)],
        };
        let action = Action {
            target: snapshot.elements[1].reference,
            operation: Operation::Scroll { lines: 3 },
        };
        let step = step_from_action(&action, &snapshot, &[]).unwrap();
        assert_eq!(
            step,
            SkillStep::Act {
                anchor: anchor.clone(),
                operation: action.operation.clone()
            }
        );
        assert_eq!(
            AnchorReplayer.resolve_step(&step, &snapshot, &[]),
            ReplayResolution::Action(action.clone())
        );
        snapshot.elements.push(element(3, Role::Other));
        assert_eq!(step_from_action(&action, &snapshot, &[]), None);
        assert_eq!(
            AnchorReplayer.resolve_step(&step, &snapshot, &[]),
            ReplayResolution::Unresolved
        );
    }
}
