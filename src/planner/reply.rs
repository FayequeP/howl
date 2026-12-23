use super::action::{ActId, Action, ControlId, Op, Point, Pointer, StepId, UNAIMED, valid_keys};
use crate::{uia::contract::Toggled, vision::Area};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::{Map, Value};
use std::fmt;

/// Longest line the parser accepts, in bytes.
pub const MAX_LINE_BYTES: usize = 1000;
pub(crate) const MAX_TEXT: usize = 300;
pub(crate) const MAX_NAME: usize = 100;
/// Longest app, folder, path, link or mail draft an open names: as much of a reply line
/// as is left around it. What it opens is then judged as [`crate::actions::open::target`]
/// reads it, which takes longer text still.
pub(crate) const MAX_APP: usize = 900;
const MAX_ID: u64 = 9999;
/// Longest wait the planner may ask for, in milliseconds.
pub(crate) const MAX_WAIT_MS: u64 = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    Step { id: StepId, goal: String },
    Act(Action),
    Cancel(StepId),
    Ask(String),
    Done(String),
}

impl Record {
    fn ends_reply(&self) -> Option<&'static str> {
        match self {
            Record::Ask(_) => Some("ask"),
            Record::Done(_) => Some("done"),
            _ => None,
        }
    }
}

/// A record and the 1-based line it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    pub line: usize,
    pub record: Record,
}

/// A rejected line: what was wrong with it, in words meant for the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineError {
    pub line: usize,
    pub problem: String,
}

impl LineError {
    /// The one message the model gets back before its retry.
    pub fn feedback(&self) -> String {
        format!(
            "Line {} was rejected: {}. Lines before it were kept; nothing after it was read. Reply again from that line.",
            self.line, self.problem
        )
    }
}

/// Parses a streamed reply into records, one complete line at a time.
///
/// Push text as it arrives and pull records until `next_record` returns
/// `None`; call `finish` when the stream ends so a last line without a
/// newline counts. After an error, or after `ask` or `done` has been
/// followed by another line, the parser yields nothing more.
#[derive(Debug, Default)]
pub struct ReplyParser {
    pending: String,
    line: usize,
    finished: bool,
    stopped: bool,
    ended_by: Option<&'static str>,
    records: usize,
}

impl ReplyParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &str) {
        if !self.finished {
            self.pending.push_str(chunk);
        }
    }

    pub fn finish(&mut self) {
        self.finished = true;
    }

    /// The reply ended with `ask` or `done`.
    pub fn ended_by(&self) -> Option<&'static str> {
        self.ended_by
    }

    pub fn next_record(&mut self) -> Option<Result<Parsed, LineError>> {
        while !self.stopped {
            let line = match self.pending.find('\n') {
                Some(end) => {
                    let line: String = self.pending.drain(..=end).collect();
                    line
                }
                None if self.pending.len() > MAX_LINE_BYTES => {
                    return Some(self.fail(self.line + 1, "it is longer than 1000 bytes".into()));
                }
                None if self.finished && !self.pending.is_empty() => {
                    std::mem::take(&mut self.pending)
                }
                None if self.finished && self.records == 0 => {
                    return Some(
                        self.fail(1, "the reply is empty; write at least one line".into()),
                    );
                }
                None => return None,
            };
            self.line += 1;
            if line.len() > MAX_LINE_BYTES + 1 {
                return Some(self.fail(self.line, "it is longer than 1000 bytes".into()));
            }
            let text = line.trim();
            if text.is_empty() || is_fence(text) {
                continue;
            }
            if let Some(kind) = self.ended_by {
                return Some(self.fail(self.line, format!("nothing may follow \"{kind}\"")));
            }
            return Some(match parse_line(text) {
                Ok(record) => {
                    self.records += 1;
                    self.ended_by = record.ends_reply();
                    Ok(Parsed {
                        line: self.line,
                        record,
                    })
                }
                Err(problem) => self.fail(self.line, problem),
            });
        }
        None
    }

    fn fail(&mut self, line: usize, problem: String) -> Result<Parsed, LineError> {
        self.stopped = true;
        Err(LineError { line, problem })
    }
}

/// Parse a whole reply at once: every record, or the first error.
pub fn parse_reply(reply: &str) -> Result<Vec<Parsed>, LineError> {
    let mut parser = ReplyParser::new();
    parser.push(reply);
    parser.finish();
    let mut records = Vec::new();
    while let Some(item) = parser.next_record() {
        records.push(item?);
    }
    Ok(records)
}

fn is_fence(text: &str) -> bool {
    matches!(text, "```" | "```json" | "```jsonl" | "```jsonlines")
}

/// A JSON object's members in the order written, duplicates included.
struct Members(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Members {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MembersVisitor;
        impl<'de> Visitor<'de> for MembersVisitor {
            type Value = Members;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Members, A::Error> {
                let mut members = Vec::new();
                while let Some(member) = map.next_entry::<String, Value>()? {
                    members.push(member);
                }
                Ok(Members(members))
            }
        }
        deserializer.deserialize_map(MembersVisitor)
    }
}

/// Parse one non-blank line. The problem text is written for the model.
pub fn parse_line(text: &str) -> Result<Record, String> {
    let Ok(Members(members)) = serde_json::from_str::<Members>(text) else {
        return Err("it is not one JSON object".into());
    };
    let mut order = Vec::new();
    let mut fields = Map::new();
    for (key, value) in members {
        if fields.contains_key(&key) {
            return Err(format!("\"{key}\" appears twice"));
        }
        order.push(key.clone());
        fields.insert(key, value);
    }
    let record = parse_fields(&fields)?;
    let expected = key_order(&record, &fields);
    if order != expected {
        let expected: Vec<String> = expected.iter().map(|key| format!("\"{key}\"")).collect();
        return Err(format!(
            "keys must come in this order: {}",
            expected.join(", ")
        ));
    }
    Ok(record)
}

/// The key order the specification and grammar prescribe for a record.
fn key_order(record: &Record, fields: &Map<String, Value>) -> Vec<&'static str> {
    match record {
        Record::Step { .. } => vec!["step", "goal"],
        Record::Act(_) => {
            let mut order = vec!["act", "step", "do"];
            order.extend(
                ACT_KEYS[3..]
                    .iter()
                    .filter(|key| fields.contains_key(**key)),
            );
            order
        }
        Record::Cancel(_) => vec!["cancel"],
        Record::Ask(_) => vec!["ask"],
        Record::Done(_) => vec!["done"],
    }
}

fn parse_fields(fields: &Map<String, Value>) -> Result<Record, String> {
    let line = Line { fields };
    if fields.contains_key("act") {
        line.only("an act", &ACT_KEYS)?;
        return line.act().map(Record::Act);
    }
    if fields.contains_key("step") {
        line.only("a step", &["step", "goal"])?;
        return Ok(Record::Step {
            id: line.id("step")?,
            goal: line.text("goal", MAX_TEXT)?,
        });
    }
    if fields.contains_key("cancel") {
        line.only("a cancel", &["cancel"])?;
        return Ok(Record::Cancel(line.id("cancel")?));
    }
    if fields.contains_key("ask") {
        line.only("an ask", &["ask"])?;
        return Ok(Record::Ask(line.text("ask", MAX_TEXT)?));
    }
    if fields.contains_key("done") {
        line.only("a done", &["done"])?;
        return Ok(Record::Done(line.text("done", MAX_TEXT)?));
    }
    Err("it must start with \"step\", \"act\", \"cancel\", \"ask\" or \"done\"".into())
}

const ACT_KEYS: [&str; 18] = [
    "act", "step", "do", "control", "name", "onto", "at", "to", "box", "text", "option", "keys",
    "lines", "ms", "app", "window", "what", "confirm",
];
/// Largest coordinate or size a point or box may name, in screenshot pixels.
const MAX_PIXEL: u64 = 9999;
const VERBS: &str =
    "click, double, focus, type, toggle, select, press, scroll, open, switch, drag, wait";

struct Line<'a> {
    fields: &'a Map<String, Value>,
}

impl Line<'_> {
    fn only(&self, kind: &str, allowed: &[&str]) -> Result<(), String> {
        match self
            .fields
            .keys()
            .find(|key| !allowed.contains(&key.as_str()))
        {
            Some(key) => Err(format!("\"{key}\" is not allowed in {kind} line")),
            None => Ok(()),
        }
    }

    fn get(&self, field: &str) -> Result<&Value, String> {
        self.fields
            .get(field)
            .ok_or_else(|| format!("\"{field}\" is missing"))
    }

    fn id(&self, field: &str) -> Result<u32, String> {
        match self.get(field)?.as_u64() {
            Some(id @ 1..=MAX_ID) => Ok(id as u32),
            _ => Err(format!("\"{field}\" must be a whole number from 1 to 9999")),
        }
    }

    fn text(&self, field: &str, max: usize) -> Result<String, String> {
        let Some(text) = self.get(field)?.as_str() else {
            return Err(format!("\"{field}\" must be text"));
        };
        if text.trim().is_empty() {
            return Err(format!("\"{field}\" must not be empty"));
        }
        if text.chars().count() > max {
            return Err(format!("\"{field}\" is longer than {max} characters"));
        }
        Ok(text.to_owned())
    }

    fn act(&self) -> Result<Action, String> {
        let id: ActId = self.id("act")?;
        let step: StepId = self.id("step")?;
        let verb = self.get("do")?.as_str().unwrap_or_default();
        let pointed = self.fields.contains_key("at");
        let (needs, optional): (&[&str], &[&str]) = match verb {
            "click" | "double" if pointed => (&["at", "what"], &[]),
            "hover" => (&["at", "what"], &[]),
            "drag" if pointed => (&["at", "to", "what"], &[]),
            "scroll" if pointed => (&["at", "lines", "what"], &[]),
            "inspect" => (&[], &["box"]),
            "copy" => (&["box"], &[]),
            "click" | "double" | "focus" => (&[], &["control", "name"]),
            "toggle" => (&[], &["control", "name", "to"]),
            "type" => (&["text"], &["control", "name"]),
            "select" => (&["control", "option"], &[]),
            "press" => (&["keys"], &["control"]),
            "scroll" => (&["control", "lines"], &[]),
            "open" => (&["app"], &[]),
            "switch" => (&["window"], &[]),
            "drag" => (&["control", "onto"], &[]),
            "wait" => (&["ms"], &[]),
            _ => return Err(format!("\"do\" must be one of {VERBS}")),
        };
        let fields = &ACT_KEYS[3..ACT_KEYS.len() - 1];
        if let Some(field) = fields.iter().find(|field| {
            self.fields.contains_key(**field) && !needs.contains(field) && !optional.contains(field)
        }) {
            return Err(format!("\"{verb}\" does not take \"{field}\""));
        }
        if let Some(field) = needs
            .iter()
            .find(|field| !self.fields.contains_key(**field))
        {
            return Err(format!("\"{verb}\" needs \"{field}\""));
        }
        let lines = |line: &Self| match line.get("lines")?.as_i64() {
            Some(lines @ -99..=99) if lines != 0 => Ok(lines as i32),
            _ => Err("\"lines\" must be a whole number from -99 to 99, not 0".to_owned()),
        };
        if pointed {
            let pointer = match verb {
                "click" => Pointer::Click,
                "double" => Pointer::Double,
                "hover" => Pointer::Hover,
                "scroll" => Pointer::Scroll(lines(self)?),
                _ => Pointer::Drag(self.point("to")?),
            };
            return self.action(
                id,
                step,
                Op::Point {
                    at: self.point("at")?,
                    pointer,
                    what: self.text("what", MAX_NAME)?,
                },
                None,
            );
        }
        let name = match (
            optional.contains(&"name"),
            self.fields.contains_key("control"),
            self.fields.contains_key("name"),
        ) {
            (true, true, true) => {
                return Err(format!(
                    "\"{verb}\" takes \"control\" or \"name\", not both"
                ));
            }
            (true, false, false) => {
                return Err(format!("\"{verb}\" needs \"control\" or \"name\""));
            }
            (_, _, true) => Some(self.text("name", MAX_NAME)?),
            _ => None,
        };
        let control = |line: &Self| -> Result<ControlId, String> {
            match name {
                Some(_) => Ok(UNAIMED),
                None => line.id("control"),
            }
        };
        let op = match verb {
            "click" => Op::Click {
                control: control(self)?,
            },
            "double" => Op::Double {
                control: control(self)?,
            },
            "focus" => Op::Focus {
                control: control(self)?,
            },
            "wait" => Op::Wait { ms: self.millis()? },
            "toggle" => Op::Toggle {
                control: control(self)?,
                to: match self.fields.get("to") {
                    Some(to) => Some(
                        to.as_str()
                            .and_then(Toggled::named)
                            .ok_or("\"to\" must be \"on\", \"off\" or \"indeterminate\"")?,
                    ),
                    None => None,
                },
            },
            "type" => Op::Type {
                control: control(self)?,
                text: self.text("text", MAX_TEXT)?,
            },
            "select" => Op::Select {
                control: control(self)?,
                option: self.text("option", MAX_NAME)?,
            },
            "press" => {
                let control = match self.fields.contains_key("control") {
                    true => Some(control(self)?),
                    false => None,
                };
                let Some(keys) = self.get("keys")?.as_str() else {
                    return Err("\"keys\" must be text".into());
                };
                if !valid_keys(keys) {
                    return Err(format!(
                        "\"{keys}\" is not a key or chord like \"enter\" or \"ctrl+s\""
                    ));
                }
                Op::Press {
                    control,
                    keys: keys.to_owned(),
                }
            }
            "scroll" => Op::Scroll {
                control: control(self)?,
                lines: lines(self)?,
            },
            "drag" => Op::Drag {
                control: control(self)?,
                onto: self.id("onto")?,
            },
            "inspect" => Op::Inspect {
                area: match self.fields.contains_key("box") {
                    true => Some(self.area()?),
                    false => None,
                },
            },
            "copy" => Op::Copy { area: self.area()? },
            "switch" => Op::Switch {
                window: self.text("window", MAX_NAME)?,
            },
            _ => Op::Open {
                app: self.text("app", MAX_APP)?,
            },
        };
        self.action(id, step, op, name)
    }

    /// Whole numbers from 0 to 9999 in a list of exactly `count`.
    fn pixels(&self, field: &str, count: usize) -> Result<Vec<u32>, String> {
        let problem =
            || format!("\"{field}\" must be a list of {count} whole numbers from 0 to 9999");
        let list = self.get(field)?.as_array().ok_or_else(problem)?;
        if list.len() != count {
            return Err(problem());
        }
        list.iter()
            .map(|value| match value.as_u64() {
                Some(pixel @ 0..=MAX_PIXEL) => Ok(pixel as u32),
                _ => Err(problem()),
            })
            .collect()
    }

    fn point(&self, field: &str) -> Result<Point, String> {
        let xy = self.pixels(field, 2)?;
        Ok(Point { x: xy[0], y: xy[1] })
    }

    /// Whole milliseconds from 1 to [`MAX_WAIT_MS`].
    fn millis(&self) -> Result<u32, String> {
        match self.get("ms")?.as_u64() {
            Some(ms) if (1..=MAX_WAIT_MS).contains(&ms) => Ok(ms as u32),
            _ => Err(format!(
                "\"ms\" must be a whole number from 1 to {MAX_WAIT_MS}"
            )),
        }
    }

    fn area(&self) -> Result<Area, String> {
        let [x, y, width, height] = self.pixels("box", 4)?[..] else {
            unreachable!("four numbers were checked");
        };
        if width == 0 || height == 0 {
            return Err("\"box\" must have a width and height of at least 1".into());
        }
        Ok(Area {
            x,
            y,
            width,
            height,
        })
    }

    fn action(
        &self,
        id: ActId,
        step: StepId,
        op: Op,
        name: Option<String>,
    ) -> Result<Action, String> {
        let confirm = match self.fields.contains_key("confirm") {
            true => Some(self.text("confirm", MAX_TEXT)?),
            false => None,
        };
        Ok(Action {
            id,
            step,
            op,
            confirm,
            name,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(line: &str) -> String {
        parse_line(line).unwrap_err()
    }

    #[test]
    fn an_open_takes_a_link_as_long_as_a_reply_line_can_hold() {
        for length in [101, 235, 600] {
            let link = format!(
                "https://example.test/{}",
                "a".repeat(length - "https://example.test/".len())
            );
            let line = format!(r#"{{"act":1,"step":1,"do":"open","app":"{link}"}}"#);
            assert_eq!(
                parse_line(&line),
                Ok(Record::Act(Action {
                    id: 1,
                    step: 1,
                    op: Op::Open { app: link },
                    confirm: None,
                    name: None,
                })),
                "{length}"
            );
        }
        assert_eq!(
            parse_line(&format!(
                r#"{{"act":1,"step":1,"do":"switch","window":"{}"}}"#,
                "w".repeat(MAX_NAME + 1)
            )),
            Err(format!("\"window\" is longer than {MAX_NAME} characters")),
            "a window name keeps its own cap"
        );
    }

    #[test]
    fn each_record_kind_parses() {
        assert_eq!(
            parse_line(r#"{"step":2,"goal":"Email is set"}"#),
            Ok(Record::Step {
                id: 2,
                goal: "Email is set".into()
            })
        );
        assert_eq!(
            parse_line(r#"{"act":3,"step":2,"do":"press","keys":"ctrl+s","confirm":"Save?"}"#),
            Ok(Record::Act(Action {
                id: 3,
                step: 2,
                op: Op::Press {
                    control: None,
                    keys: "ctrl+s".into()
                },
                confirm: Some("Save?".into()),
                name: None,
            }))
        );
        assert_eq!(parse_line(r#"{"cancel":4}"#), Ok(Record::Cancel(4)));
        assert_eq!(
            parse_line(r#"{"ask":"Which?"}"#),
            Ok(Record::Ask("Which?".into()))
        );
        assert_eq!(
            parse_line(r#"{"done":"Ok."}"#),
            Ok(Record::Done("Ok.".into()))
        );
    }

    #[test]
    fn a_switch_names_an_open_window() {
        assert_eq!(
            parse_line(r#"{"act":5,"step":2,"do":"switch","window":"Budget.xlsx - Excel"}"#),
            Ok(Record::Act(Action {
                id: 5,
                step: 2,
                op: Op::Switch {
                    window: "Budget.xlsx - Excel".into()
                },
                confirm: None,
                name: None,
            }))
        );
        assert_eq!(
            parse_line(r#"{"act":5,"step":2,"do":"switch","app":"Excel"}"#),
            Err(r#""switch" does not take "app""#.into())
        );
    }

    #[test]
    fn a_drag_names_the_control_and_where_it_goes() {
        assert_eq!(
            parse_line(r#"{"act":4,"step":3,"do":"drag","control":12,"onto":15}"#),
            Ok(Record::Act(Action {
                id: 4,
                step: 3,
                op: Op::Drag {
                    control: 12,
                    onto: 15
                },
                confirm: None,
                name: None,
            }))
        );
        for (line, expected) in [
            (
                r#"{"act":4,"step":3,"do":"drag","control":12}"#,
                "\"drag\" needs \"onto\"",
            ),
            (
                r#"{"act":4,"step":3,"do":"drag","onto":15}"#,
                "\"drag\" needs \"control\"",
            ),
            (
                r#"{"act":4,"step":3,"do":"click","control":12,"onto":15}"#,
                "\"click\" does not take \"onto\"",
            ),
            (
                r#"{"act":4,"step":3,"do":"drag","onto":15,"control":12}"#,
                "keys must come in this order: \"act\", \"step\", \"do\", \"control\", \"onto\"",
            ),
            (
                r#"{"act":4,"step":3,"do":"drag","control":12,"onto":0}"#,
                "\"onto\" must be a whole number from 1 to 9999",
            ),
        ] {
            assert_eq!(problem(line), expected, "{line}");
        }
    }

    #[test]
    fn a_double_click_focus_and_wait_each_take_their_own_fields() {
        assert_eq!(
            parse_line(r#"{"act":6,"step":2,"do":"double","control":12}"#),
            Ok(Record::Act(Action {
                id: 6,
                step: 2,
                op: Op::Double { control: 12 },
                confirm: None,
                name: None,
            }))
        );
        assert_eq!(
            parse_line(r#"{"act":7,"step":2,"do":"focus","name":"Search"}"#),
            Ok(Record::Act(Action {
                id: 7,
                step: 2,
                op: Op::Focus { control: UNAIMED },
                confirm: None,
                name: Some("Search".into()),
            }))
        );
        for ms in [1, 1500, MAX_WAIT_MS as u32] {
            assert_eq!(
                parse_line(&format!(r#"{{"act":8,"step":2,"do":"wait","ms":{ms}}}"#)),
                Ok(Record::Act(Action {
                    id: 8,
                    step: 2,
                    op: Op::Wait { ms },
                    confirm: None,
                    name: None,
                })),
                "{ms}"
            );
        }
        for (line, expected) in [
            (r#"{"act":9,"step":2,"do":"wait"}"#, r#""wait" needs "ms""#),
            (
                r#"{"act":9,"step":2,"do":"wait","ms":0}"#,
                r#""ms" must be a whole number from 1 to 10000"#,
            ),
            (
                r#"{"act":9,"step":2,"do":"wait","ms":10001}"#,
                r#""ms" must be a whole number from 1 to 10000"#,
            ),
            (
                r#"{"act":9,"step":2,"do":"wait","ms":1.5}"#,
                r#""ms" must be a whole number from 1 to 10000"#,
            ),
            (
                r#"{"act":9,"step":2,"do":"focus"}"#,
                r#""focus" needs "control" or "name""#,
            ),
            (
                r#"{"act":9,"step":2,"do":"double","control":3,"text":"x"}"#,
                r#""double" does not take "text""#,
            ),
            (
                r#"{"act":9,"step":2,"do":"wait","ms":100,"control":3}"#,
                r#""wait" does not take "control""#,
            ),
            (
                r#"{"act":9,"step":2,"do":"wait","ms":100,"what":"x"}"#,
                r#""wait" does not take "what""#,
            ),
        ] {
            assert_eq!(problem(line), expected, "{line}");
        }
    }

    #[test]
    fn point_actions_name_pixels_of_the_screenshot_and_what_is_there() {
        let act = |line: &str| match parse_line(line) {
            Ok(Record::Act(action)) => action.op,
            other => panic!("{line}: {other:?}"),
        };
        let at = Point { x: 120, y: 340 };
        let what = || "blue clip".to_owned();
        assert_eq!(
            act(r#"{"act":4,"step":2,"do":"click","at":[120,340],"what":"blue clip"}"#),
            Op::Point {
                at,
                pointer: Pointer::Click,
                what: what()
            }
        );
        assert_eq!(
            act(r#"{"act":4,"step":2,"do":"double","at":[120,340],"what":"blue clip"}"#),
            Op::Point {
                at,
                pointer: Pointer::Double,
                what: what()
            }
        );
        assert_eq!(
            act(r#"{"act":4,"step":2,"do":"hover","at":[120,340],"what":"blue clip"}"#),
            Op::Point {
                at,
                pointer: Pointer::Hover,
                what: what()
            }
        );
        assert_eq!(
            act(r#"{"act":4,"step":2,"do":"scroll","at":[120,340],"lines":-3,"what":"blue clip"}"#),
            Op::Point {
                at,
                pointer: Pointer::Scroll(-3),
                what: what()
            }
        );
        assert_eq!(
            act(
                r#"{"act":4,"step":2,"do":"drag","at":[120,340],"to":[480,0],"what":"blue clip","confirm":"Move it?"}"#
            ),
            Op::Point {
                at,
                pointer: Pointer::Drag(Point { x: 480, y: 0 }),
                what: what()
            }
        );
        assert_eq!(
            act(r#"{"act":4,"step":2,"do":"inspect"}"#),
            Op::Inspect { area: None }
        );
        assert_eq!(
            act(r#"{"act":4,"step":2,"do":"inspect","box":[10,20,300,200]}"#),
            Op::Inspect {
                area: Some(Area {
                    x: 10,
                    y: 20,
                    width: 300,
                    height: 200
                })
            }
        );
        for (line, expected) in [
            (
                r#"{"act":4,"step":2,"do":"click","at":[120,340]}"#,
                r#""click" needs "what""#,
            ),
            (
                r#"{"act":4,"step":2,"do":"hover","what":"x"}"#,
                r#""hover" needs "at""#,
            ),
            (
                r#"{"act":4,"step":2,"do":"drag","at":[1,2],"what":"x"}"#,
                r#""drag" needs "to""#,
            ),
            (
                r#"{"act":4,"step":2,"do":"click","control":3,"at":[1,2],"what":"x"}"#,
                r#""click" does not take "control""#,
            ),
            (
                r#"{"act":4,"step":2,"do":"click","at":[1],"what":"x"}"#,
                r#""at" must be a list of 2 whole numbers from 0 to 9999"#,
            ),
            (
                r#"{"act":4,"step":2,"do":"click","at":[-1,2],"what":"x"}"#,
                r#""at" must be a list of 2 whole numbers from 0 to 9999"#,
            ),
            (
                r#"{"act":4,"step":2,"do":"inspect","box":[1,2,0,5]}"#,
                r#""box" must have a width and height of at least 1"#,
            ),
            (
                r#"{"act":4,"step":2,"do":"click","what":"x","at":[1,2]}"#,
                r#"keys must come in this order: "act", "step", "do", "at", "what""#,
            ),
        ] {
            assert_eq!(problem(line), expected, "{line}");
        }
    }

    #[test]
    fn a_click_type_or_toggle_may_name_its_control_instead_of_giving_its_id() {
        assert_eq!(
            parse_line(r#"{"act":5,"step":4,"do":"type","name":"File name","text":"report"}"#),
            Ok(Record::Act(Action {
                id: 5,
                step: 4,
                op: Op::Type {
                    control: UNAIMED,
                    text: "report".into()
                },
                confirm: None,
                name: Some("File name".into()),
            }))
        );
        for line in [
            r#"{"act":5,"step":4,"do":"click","name":"Save As..."}"#,
            r#"{"act":5,"step":4,"do":"toggle","name":"Word Wrap","confirm":"Wrap?"}"#,
        ] {
            assert!(parse_line(line).is_ok(), "{line}");
        }
        for (line, expected) in [
            (
                r#"{"act":5,"step":4,"do":"click","control":3,"name":"Save"}"#,
                r#""click" takes "control" or "name", not both"#,
            ),
            (
                r#"{"act":5,"step":4,"do":"click"}"#,
                r#""click" needs "control" or "name""#,
            ),
            (
                r#"{"act":5,"step":4,"do":"scroll","name":"List","lines":3}"#,
                r#""scroll" does not take "name""#,
            ),
            (
                r#"{"act":5,"step":4,"do":"type","text":"report","name":"File name"}"#,
                r#"keys must come in this order: "act", "step", "do", "name", "text""#,
            ),
            (
                r#"{"act":5,"step":4,"do":"click","name":" "}"#,
                r#""name" must not be empty"#,
            ),
        ] {
            assert_eq!(problem(line), expected, "{line}");
        }
    }

    #[test]
    fn problems_name_the_field_and_the_fix() {
        let cases = [
            ("not json", "it is not one JSON object"),
            ("[1]", "it is not one JSON object"),
            (
                r#"{"goal":"x"}"#,
                r#"it must start with "step", "act", "cancel", "ask" or "done""#,
            ),
            (
                r#"{"step":1,"goal":"x","why":"y"}"#,
                r#""why" is not allowed in a step line"#,
            ),
            (r#"{"step":1}"#, r#""goal" is missing"#),
            (
                r#"{"step":0,"goal":"x"}"#,
                r#""step" must be a whole number from 1 to 9999"#,
            ),
            (
                r#"{"step":1.5,"goal":"x"}"#,
                r#""step" must be a whole number from 1 to 9999"#,
            ),
            (r#"{"step":1,"goal":7}"#, r#""goal" must be text"#),
            (r#"{"step":1,"goal":"  "}"#, r#""goal" must not be empty"#),
            (
                r#"{"act":1,"step":1,"do":"tap","control":3}"#,
                r#""do" must be one of click, double, focus, type, toggle, select, press, scroll, open, switch, drag, wait"#,
            ),
            (
                r#"{"act":1,"step":1,"do":"type","control":3}"#,
                r#""type" needs "text""#,
            ),
            (
                r#"{"act":1,"step":1,"do":"click","control":3,"text":"x"}"#,
                r#""click" does not take "text""#,
            ),
            (
                r#"{"act":1,"step":1,"do":"press","keys":"Ctrl+S"}"#,
                r#""Ctrl+S" is not a key or chord like "enter" or "ctrl+s""#,
            ),
            (
                r#"{"act":1,"step":1,"do":"scroll","control":3,"lines":0}"#,
                r#""lines" must be a whole number from -99 to 99, not 0"#,
            ),
            (
                r#"{"act":1,"step":1,"do":"click","control":3,"confirm":false}"#,
                r#""confirm" must be text"#,
            ),
            (
                r#"{"act":1,"step":1,"do":"click","control":3,"note":"x"}"#,
                r#""note" is not allowed in an act line"#,
            ),
            (
                r#"{"ask":"x","done":"y"}"#,
                r#""done" is not allowed in an ask line"#,
            ),
        ];
        for (line, expected) in cases {
            assert_eq!(problem(line), expected, "{line}");
        }
        let long = format!(r#"{{"step":1,"goal":"{}"}}"#, "x".repeat(301));
        assert_eq!(problem(&long), r#""goal" is longer than 300 characters"#);
    }

    #[test]
    fn records_arrive_as_soon_as_their_line_is_complete() {
        let mut parser = ReplyParser::new();
        parser.push(r#"{"step":1,"goal":"A"}"#);
        assert_eq!(parser.next_record(), None);
        parser.push("\n{\"act\":1,\"step\":1,");
        assert!(matches!(
            parser.next_record(),
            Some(Ok(Parsed { line: 1, .. }))
        ));
        assert_eq!(parser.next_record(), None);
        parser.push(r#""do":"click","control":4}"#);
        assert_eq!(parser.next_record(), None);
        parser.finish();
        assert!(matches!(
            parser.next_record(),
            Some(Ok(Parsed {
                line: 2,
                record: Record::Act(_)
            }))
        ));
        assert_eq!(parser.next_record(), None);
    }

    #[test]
    fn fences_and_blank_lines_are_skipped_and_errors_stop_the_parser() {
        let reply = "```jsonl\n\n{\"step\":1,\"goal\":\"A\"}\n{\"act\":1}\n{\"cancel\":1}\n```";
        let mut parser = ReplyParser::new();
        parser.push(reply);
        parser.finish();
        assert!(matches!(
            parser.next_record(),
            Some(Ok(Parsed { line: 3, .. }))
        ));
        let error = parser.next_record().unwrap().unwrap_err();
        assert_eq!(error.line, 4);
        assert_eq!(error.problem, r#""step" is missing"#);
        assert_eq!(
            error.feedback(),
            r#"Line 4 was rejected: "step" is missing. Lines before it were kept; nothing after it was read. Reply again from that line."#
        );
        assert_eq!(parser.next_record(), None);
    }

    #[test]
    fn a_toggle_may_name_the_state_it_wants() {
        let toggle = |to: &str| {
            parse_line(&format!(
                r#"{{"act":1,"step":1,"do":"toggle","control":3{to}}}"#
            ))
            .map(|record| match record {
                Record::Act(Action {
                    op: Op::Toggle { to, .. },
                    ..
                }) => to,
                other => panic!("{other:?}"),
            })
        };
        assert_eq!(toggle(""), Ok(None));
        assert_eq!(toggle(r#","to":"on""#), Ok(Some(Toggled::On)));
        assert_eq!(toggle(r#","to":"off""#), Ok(Some(Toggled::Off)));
        assert_eq!(
            toggle(r#","to":"indeterminate""#),
            Ok(Some(Toggled::Indeterminate))
        );
        for wrong in [r#","to":"unknown""#, r#","to":[1,2]"#] {
            assert_eq!(
                toggle(wrong),
                Err(r#""to" must be "on", "off" or "indeterminate""#.into())
            );
        }
    }

    #[test]
    fn keys_out_of_order_or_written_twice_are_refused() {
        for (line, expected) in [
            (
                r#"{"goal":"x","step":1}"#,
                r#"keys must come in this order: "step", "goal""#,
            ),
            (
                r#"{"act":1,"do":"click","step":1,"control":3}"#,
                r#"keys must come in this order: "act", "step", "do", "control""#,
            ),
            (
                r#"{"act":1,"step":1,"do":"press","keys":"tab","control":3}"#,
                r#"keys must come in this order: "act", "step", "do", "control", "keys""#,
            ),
            (
                r#"{"act":1,"step":1,"do":"click","confirm":"Sure?","control":3}"#,
                r#"keys must come in this order: "act", "step", "do", "control", "confirm""#,
            ),
            (
                r#"{"act":1,"step":1,"do":"click","control":1,"control":3}"#,
                r#""control" appears twice"#,
            ),
            (
                r#"{"step":1,"goal":"a","goal":"b"}"#,
                r#""goal" appears twice"#,
            ),
        ] {
            assert_eq!(problem(line), expected, "{line}");
        }
        assert!(
            parse_line(
                r#"{"act":1,"step":1,"do":"press","control":3,"keys":"tab","confirm":"Sure?"}"#
            )
            .is_ok()
        );
    }

    #[test]
    fn an_empty_reply_is_an_error() {
        for reply in ["", "\n\n", "```json\n```\n"] {
            let error = parse_reply(reply).unwrap_err();
            assert_eq!(
                (error.line, error.problem.as_str()),
                (1, "the reply is empty; write at least one line"),
                "{reply:?}"
            );
        }
    }

    #[test]
    fn nothing_may_follow_ask_or_done() {
        let error = parse_reply("{\"done\":\"Ok.\"}\n{\"cancel\":1}\n").unwrap_err();
        assert_eq!(
            (error.line, error.problem.as_str()),
            (2, r#"nothing may follow "done""#)
        );
        assert!(parse_reply("{\"ask\":\"Which?\"}\n\n").is_ok());
    }

    #[test]
    fn an_overlong_line_fails_before_its_newline_arrives() {
        let mut parser = ReplyParser::new();
        parser.push(&format!(
            r#"{{"step":1,"goal":"{}"#,
            "x".repeat(MAX_LINE_BYTES)
        ));
        let error = parser.next_record().unwrap().unwrap_err();
        assert_eq!(
            (error.line, error.problem.as_str()),
            (1, "it is longer than 1000 bytes")
        );
    }
}
