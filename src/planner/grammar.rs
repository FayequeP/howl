use super::{
    action::{ActId, StepId},
    boundary::Snapshot,
};
use std::fmt::Write;

/// GBNF for llama.cpp that forces the structure and key order of a reply, the
/// key names the parser accepts, and text that is not all blank and fits its
/// length. Text may start with up to 16 blanks, and then holds 17 fewer
/// characters. The parser still checks ids. Kept identical to the grammar in
/// docs/planner-reply-format.md.
pub const GRAMMAR: &str = r#"root    ::= (body nl)* (body | end | step nl end) nl?
body    ::= step nl (act | cancel) | act | cancel
end     ::= ask | done
nl      ::= "\n"
step    ::= "{\"step\":" id ",\"goal\":" text "}"
act     ::= "{\"act\":" id ",\"step\":" id ",\"do\":" op confirm? "}"
op      ::= click | type | toggle | select | press | scroll | open | switch | drag | double | focus | wait
click   ::= "\"click\"," target
type    ::= "\"type\"," target ",\"text\":" text
toggle  ::= "\"toggle\"," target (",\"to\":" state)?
select  ::= "\"select\",\"control\":" control ",\"option\":" name
press   ::= "\"press\"" (",\"control\":" control)? ",\"keys\":" keys
scroll  ::= "\"scroll\",\"control\":" control ",\"lines\":" lines
open    ::= "\"open\",\"app\":" app
switch  ::= "\"switch\",\"window\":" name
drag    ::= "\"drag\",\"control\":" control ",\"onto\":" control
double  ::= "\"double\"," target
focus   ::= "\"focus\"," target
wait    ::= "\"wait\",\"ms\":" ms
target  ::= "\"control\":" control | "\"name\":" name
state   ::= "\"on\"" | "\"off\"" | "\"indeterminate\""
confirm ::= ",\"confirm\":" text
cancel  ::= "{\"cancel\":" id "}"
ask     ::= "{\"ask\":" text "}"
done    ::= "{\"done\":" text "}"
control ::= id
id      ::= [1-9] [0-9]? [0-9]? [0-9]?
lines   ::= "-"? [1-9] [0-9]?
ms      ::= [1-9] [0-9]? [0-9]? [0-9]? | "10000"
keys    ::= "\"" "ctrl+"? "alt+"? "shift+"? "win+"? key "\""
key     ::= [a-z0-9] | "f" ([1-9] | "1" [0-9] | "2" [0-4]) | "enter" | "tab" | "esc" | "space" | "backspace" | "delete" | "insert" | "home" | "end" | "pageup" | "pagedown" | "up" | "down" | "left" | "right"
text    ::= "\"" (lead char{0,299} | blank{1,16} lead char{0,283}) "\""
name    ::= "\"" (lead char{0,99} | blank{1,16} lead char{0,83}) "\""
app     ::= "\"" (lead char{0,899} | blank{1,16} lead char{0,883}) "\""
lead    ::= [^"\\\x00-\x20\x7F\u0085\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000] | "\\" ["\\/]
blank   ::= [\x20\x85\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000] | "\\" [tnrf]
char    ::= [^"\\\x00-\x1F] | "\\" (["\\/bfnrt] | "u" [0-9a-fA-F] [0-9a-fA-F] [0-9a-fA-F] [0-9a-fA-F])
"#;

/// The grammar with `control` narrowed to the ids in this turn's table.
pub fn for_table(snapshot: &Snapshot) -> String {
    if snapshot.controls.is_empty() {
        return GRAMMAR.to_owned();
    }
    let ids: Vec<String> = snapshot
        .controls
        .iter()
        .map(|control| format!("\"{}\"", control.id))
        .collect();
    GRAMMAR.replace(
        "control ::= id",
        &format!("control ::= {}", ids.join(" | ")),
    )
}

/// Rules of [`GRAMMAR`] that a turn's grammar keeps: the actions, the end records and
/// the terminals. The turn's grammar writes its own `root`.
const KEPT: &[&str] = &[
    "nl", "click", "type", "toggle", "select", "press", "scroll", "open", "switch", "drag",
    "double", "focus", "wait", "state", "confirm", "cancel", "ask", "done", "control", "id",
    "lines", "ms", "keys", "key", "text", "name", "app", "lead", "blank", "char",
];

/// Actions one reply may hold, at most. A turn's grammar gives each step one action.
pub const ACTS_PER_REPLY: u32 = 8;

/// Where one turn's reply starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn {
    pub next_step: StepId,
    pub next_act: ActId,
    /// The first step that holds the plan, if any.
    pub blocked: Option<Blocked>,
    /// The held step's last action was a key press that showed no change, so its
    /// retry must be something other than a key press.
    pub retry_without_keys: bool,
}

/// A step that holds every step behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// It failed, was not confirmed or was declined: retrying it takes an action for
    /// it, with or without its step line, or a cancel.
    Held(StepId),
    /// It has no action yet, such as after its action line was rejected: an action
    /// line for it may come with or without its step line again.
    Empty(StepId),
}

/// The grammar for one turn, for a model that can constrain its output. It is stricter
/// than [`GRAMMAR`], which stays the format every reply must fit:
///
/// - Step and act ids are the next ones, in order, so none is reused or skipped.
/// - Each action names its step, so a normal turn writes action lines only. A step
///   line comes only when retrying a step that holds the plan, and even there it is
///   optional.
/// - Every action names its control by id from this turn's table.
/// - Only typing may be followed by another step. A click, toggle, select, key press,
///   scroll or app opening can change the screen, so it ends the reply and the next
///   turn shows the new controls. At most [`ACTS_PER_REPLY`] steps fit in a reply, so
///   a model that repeats itself stops and sees the screen.
/// - When a step holds the plan, the reply starts by retrying that step with one
///   action, cancelling it, or asking. A step left with no action, such as after its
///   action line was rejected, can get that action line directly.
pub fn for_turn(snapshot: &Snapshot, turn: Turn) -> String {
    let ops = Ops::of(snapshot);
    let typing = ops.typing;
    let mut grammar = String::new();
    let Turn {
        next_step,
        next_act,
        blocked,
        retry_without_keys,
    } = turn;
    match blocked {
        None => {
            grammar.push_str("root ::= (cancel nl){0,3} (p0 | end) nl?\n");
            chain(
                &mut grammar,
                "p",
                next_step,
                next_act,
                ACTS_PER_REPLY,
                typing,
            );
        }
        Some(Blocked::Held(step) | Blocked::Empty(step)) => {
            let _ = writeln!(
                grammar,
                r#"root ::= "{{\"cancel\":{step}}}" (nl (p0 | end))? nl? | retry nl? | ask nl?"#
            );
            let moves = if retry_without_keys {
                "unkeyed"
            } else {
                "move"
            };
            let _ = writeln!(
                grammar,
                "retry ::= ({} nl)? {}",
                step_line(step),
                act_line(step, next_act, Some("q0"), typing, moves)
            );
            chain(
                &mut grammar,
                "p",
                next_step,
                next_act,
                ACTS_PER_REPLY,
                typing,
            );
            chain(
                &mut grammar,
                "q",
                next_step,
                next_act + 1,
                ACTS_PER_REPLY - 1,
                typing,
            );
        }
    }
    grammar.push_str("end ::= ask | done\n");
    let _ = writeln!(grammar, "move ::= {}", ops.moves.join(" | "));
    if blocked.is_some() && retry_without_keys {
        let unkeyed: Vec<_> = ops
            .moves
            .iter()
            .filter(|op| **op != "press")
            .copied()
            .collect();
        let _ = writeln!(grammar, "unkeyed ::= {}", unkeyed.join(" | "));
    }
    grammar.push_str(&ops.rules);
    for line in for_table(snapshot).lines() {
        let name = line.split_whitespace().next().unwrap_or_default();
        if KEPT.contains(&name) && !ops.replaces(name) {
            grammar.push_str(line);
            grammar.push('\n');
        }
    }
    grammar
}

/// The actions this turn's table allows, each aimed only at controls it can work on:
/// typing at text fields, a toggle at anything else, a click at anything but a checkbox
/// whose state Howl reads, which a toggle takes to a named state, and a choice at a list
/// or menu item with that item's own name, which is what the executor accepts. A key
/// press goes where the keyboard focus is. An empty table allows no action on a control.
struct Ops {
    moves: Vec<&'static str>,
    typing: bool,
    rules: String,
}

const REPLACED: &[&str] = &[
    "click", "double", "focus", "type", "toggle", "select", "press",
];

impl Ops {
    fn of(snapshot: &Snapshot) -> Self {
        let fields: Vec<_> = snapshot
            .controls
            .iter()
            .filter(|control| matches!(control.role.as_str(), "edit" | "document"))
            .map(|control| format!("\"{}\"", control.id))
            .collect();
        let others: Vec<_> = snapshot
            .controls
            .iter()
            .filter(|control| !matches!(control.role.as_str(), "edit" | "document"))
            .map(|control| match control.role.as_str() {
                "checkbox" => format!(r#""{}" ",\"to\":" state"#, control.id),
                _ => format!("\"{}\"", control.id),
            })
            .collect();
        let clicked: Vec<_> = snapshot
            .controls
            .iter()
            .filter(|control| control.toggled().is_none())
            .map(|control| format!("\"{}\"", control.id))
            .collect();
        let items: Vec<_> = snapshot
            .controls
            .iter()
            .filter(|control| control.role == "other")
            .filter(|control| {
                let name = control.name.trim();
                !name.is_empty() && name == control.name && name.chars().count() <= 100
            })
            .map(|control| {
                let option = serde_json::to_string(&control.name).expect("a string serializes");
                let literal = format!("{},\"option\":{option}", control.id)
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"");
                format!("\"{literal}\"")
            })
            .collect();
        let mut rules = String::new();
        let mut moves = Vec::new();
        if !snapshot.controls.is_empty() {
            let all = clicked.len() == snapshot.controls.len();
            for op in ["click", "double", "focus"] {
                let on = match op {
                    "click" | "double" if clicked.is_empty() => continue,
                    "click" | "double" if !all => format!("({})", clicked.join(" | ")),
                    _ => "control".to_owned(),
                };
                moves.push(op);
                let _ = writeln!(rules, r#"{op} ::= "\"{op}\",\"control\":" {on}"#);
            }
        }
        if !fields.is_empty() {
            let _ = writeln!(
                rules,
                r#"type ::= "\"type\",\"control\":" ({}) ",\"text\":" text"#,
                fields.join(" | ")
            );
        }
        if !others.is_empty() {
            moves.push("toggle");
            let _ = writeln!(
                rules,
                r#"toggle ::= "\"toggle\",\"control\":" ({})"#,
                others.join(" | ")
            );
        }
        if !items.is_empty() {
            moves.push("select");
            let _ = writeln!(
                rules,
                r#"select ::= "\"select\",\"control\":" ({})"#,
                items.join(" | ")
            );
        }
        moves.push("press");
        if !snapshot.controls.is_empty() {
            moves.push("scroll");
        }
        moves.push("open");
        moves.push("switch");
        if snapshot.controls.len() > 1 {
            moves.push("drag");
        }
        moves.push("wait");
        rules.push_str(r#"press ::= "\"press\",\"keys\":" keys"#);
        rules.push('\n');
        rules.push_str(r#"wait ::= "\"wait\",\"ms\":" ms"#);
        rules.push('\n');
        Self {
            moves,
            typing: !fields.is_empty(),
            rules,
        }
    }

    fn replaces(&self, rule: &str) -> bool {
        REPLACED.contains(&rule)
    }
}

/// Rules `{prefix}0` to `{prefix}{count - 1}`: act `act + k` on step `step + k`, each
/// followed by the next only after typing.
fn chain(grammar: &mut String, prefix: &str, step: StepId, act: ActId, count: u32, typing: bool) {
    for k in 0..count {
        let next = (k + 1 < count).then(|| format!("{prefix}{}", k + 1));
        let _ = writeln!(
            grammar,
            "{prefix}{k} ::= {}",
            act_line(step + k, act + k, next.as_deref(), typing, "move")
        );
    }
}

/// The step line: step `step` and what the screen shows when it is done.
fn step_line(step: StepId) -> String {
    format!(r#""{{\"step\":{step},\"goal\":" text "}}""#)
}

/// One action and the step it belongs to. Typing may go on to `next` or end the reply
/// with `end`; any other action, one of the rule `moves`, ends the reply.
fn act_line(step: StepId, act: ActId, next: Option<&str>, typing: bool, moves: &str) -> String {
    let after_typing = match next {
        Some(next) => format!("(nl {next} | nl end)?"),
        None => "(nl end)?".to_owned(),
    };
    let typed = if typing {
        format!(r#"type confirm? "}}" {after_typing} | "#)
    } else {
        String::new()
    };
    format!(r#""{{\"act\":{act},\"step\":{step},\"do\":" ({typed}{moves} confirm? "}}")"#)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::{
        action::{MODIFIERS, NAMED_KEYS},
        boundary::Control,
        reply::{MAX_APP, MAX_NAME, MAX_TEXT},
    };

    fn table() -> Snapshot {
        Snapshot {
            version: 1,
            window: "Untitled - Notepad".into(),
            window_id: None,
            controls: vec![
                control(3, "edit", "Text Editor"),
                control(4, "other", "Font..."),
                control(5, "button", "Say \"hi\""),
            ],
            focus: None,
        }
    }

    fn control(id: u32, role: &str, name: &str) -> Control {
        Control {
            id,
            role: role.into(),
            name: name.into(),
            value: String::new(),
            enabled: true,
        }
    }

    #[test]
    fn each_action_is_aimed_only_at_controls_it_can_work_on() {
        let grammar = for_turn(
            &table(),
            Turn {
                next_step: 1,
                next_act: 1,
                blocked: None,
                retry_without_keys: false,
            },
        );
        assert!(grammar.contains(r#"type ::= "\"type\",\"control\":" ("3") ",\"text\":" text"#));
        assert!(grammar.contains(r#"toggle ::= "\"toggle\",\"control\":" ("4" | "5")"#));
        assert!(
            grammar
                .contains(r#"select ::= "\"select\",\"control\":" ("4,\"option\":\"Font...\"")"#)
        );
        assert!(grammar.contains(r#"press ::= "\"press\",\"keys\":" keys"#));
        assert!(grammar.contains(r#"double ::= "\"double\",\"control\":" control"#));
        assert!(grammar.contains(r#"focus ::= "\"focus\",\"control\":" control"#));
        assert!(grammar.contains(r#"wait ::= "\"wait\",\"ms\":" ms"#));
        assert!(grammar.contains(
            "move ::= click | double | focus | toggle | select | press | scroll | open | switch | drag | wait\n"
        ));

        let no_fields = Snapshot {
            controls: vec![control(5, "button", "OK")],
            ..table()
        };
        let grammar = for_turn(
            &no_fields,
            Turn {
                next_step: 1,
                next_act: 1,
                blocked: None,
                retry_without_keys: false,
            },
        );
        assert!(!grammar.contains("type"));
        assert!(
            grammar.contains(
                "move ::= click | double | focus | toggle | press | scroll | open | switch | wait\n"
            ),
            "a drag needs two controls"
        );
        assert!(!grammar.contains("select"));
    }

    #[test]
    fn a_checkbox_is_changed_only_by_naming_its_state() {
        let row = |id, value: &str| Control {
            value: value.into(),
            ..control(id, "checkbox", "Wrap")
        };
        let turn = Turn {
            next_step: 1,
            next_act: 1,
            blocked: None,
            retry_without_keys: false,
        };
        let mixed = Snapshot {
            controls: vec![row(6, "off"), row(7, "unknown"), control(8, "button", "OK")],
            ..table()
        };
        let grammar = for_turn(&mixed, turn);
        assert!(grammar.contains(
            r#"toggle ::= "\"toggle\",\"control\":" ("6" ",\"to\":" state | "7" ",\"to\":" state | "8")"#
        ));
        assert!(grammar.contains(r#"click ::= "\"click\",\"control\":" ("7" | "8")"#));
        assert!(grammar.contains(r#"double ::= "\"double\",\"control\":" ("7" | "8")"#));
        assert!(grammar.contains("\nstate   ::= "));

        let boxes = Snapshot {
            controls: vec![row(6, "off"), row(7, "on")],
            ..table()
        };
        let grammar = for_turn(&boxes, turn);
        assert!(
            grammar.contains("move ::= focus | toggle | press |"),
            "nothing to click: {grammar}"
        );
    }

    #[test]
    fn the_grammar_allows_only_keys_and_text_lengths_the_parser_accepts() {
        let rule = |name: &str| {
            GRAMMAR
                .lines()
                .find(|line| line.split_whitespace().next() == Some(name))
                .unwrap_or_else(|| panic!("no {name} rule"))
        };
        for key in NAMED_KEYS {
            assert!(rule("key").contains(&format!("\"{key}\"")), "{key}");
        }
        for modifier in MODIFIERS {
            assert!(
                rule("keys").contains(&format!("\"{modifier}+\"?")),
                "{modifier}"
            );
        }
        for (field, max) in [("text", MAX_TEXT), ("name", MAX_NAME), ("app", MAX_APP)] {
            let rule = rule(field);
            assert!(
                rule.contains(&format!("(lead char{{0,{}}} ", max - 1)),
                "{rule}"
            );
            assert!(
                rule.contains(&format!("blank{{1,16}} lead char{{0,{}}})", max - 17)),
                "{rule}"
            );
        }
        assert!(rule("lead").starts_with(r#"lead    ::= [^"\\\x00-\x20"#));
    }

    #[test]
    fn an_open_takes_an_app_as_long_as_the_parser_does_but_names_stay_short() {
        let grammar = for_turn(
            &table(),
            Turn {
                next_step: 1,
                next_act: 1,
                blocked: None,
                retry_without_keys: false,
            },
        );
        let rule = |name: &str| {
            grammar
                .lines()
                .find(|line| line.split_whitespace().next() == Some(name))
                .unwrap_or_else(|| panic!("no {name} rule in {grammar}"))
                .to_owned()
        };
        assert_eq!(rule("open"), r#"open    ::= "\"open\",\"app\":" app"#);
        assert_eq!(
            rule("switch"),
            r#"switch  ::= "\"switch\",\"window\":" name"#
        );
        assert!(rule("app").contains(&format!("lead char{{0,{}}}", MAX_APP - 1)));
        assert!(rule("name").contains(&format!("lead char{{0,{}}}", MAX_NAME - 1)));
        assert!(rule("select").contains(r#"\"option\":\"Font...\""#));
    }

    /// Runs the turn grammar through llama.cpp's own matcher. Set `GBNF_VALIDATOR` to
    /// `test-gbnf-validator` built from the llama.cpp release Howl pins (b13335).
    #[test]
    #[ignore = "needs GBNF_VALIDATOR, a llama.cpp test-gbnf-validator build"]
    fn llama_cpp_takes_long_links_to_open_but_not_long_windows_to_switch_to() {
        let validator = std::env::var("GBNF_VALIDATOR").expect("GBNF_VALIDATOR");
        let grammar = for_turn(
            &table(),
            Turn {
                next_step: 1,
                next_act: 1,
                blocked: None,
                retry_without_keys: false,
            },
        );
        let dir = std::env::temp_dir().join(format!("howl-gbnf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch directory");
        let grammar_file = dir.join("turn.gbnf");
        std::fs::write(&grammar_file, &grammar).expect("grammar written");
        let link = |len: usize| {
            let mut link = String::from("https://example.test/");
            link.extend(std::iter::repeat_n('a', len - link.len()));
            link
        };
        let fits = |op: &str, key: &str, value: &str| {
            let reply = format!(
                r#"{{"step":1,"goal":"Go"}}{}{{"act":1,"step":1,"do":"{op}","{key}":"{value}"}}"#,
                "\n"
            );
            let reply_file = dir.join("reply.jsonl");
            std::fs::write(&reply_file, &reply).expect("reply written");
            let out = std::process::Command::new(&validator)
                .arg(&grammar_file)
                .arg(&reply_file)
                .output()
                .expect("validator runs");
            let verdict = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(verdict.contains("according to the grammar."), "{verdict}");
            verdict.contains("Input string is valid according to the grammar.")
        };
        for len in [101, 235, MAX_APP] {
            let line = format!(r#"{{"act":1,"step":1,"do":"open","app":"{}"}}"#, link(len));
            assert!(crate::planner::reply::parse_line(&line).is_ok(), "{line}");
            assert!(fits("open", "app", &link(len)), "open.app of {len}");
        }
        assert!(!fits("open", "app", &link(MAX_APP + 1)));
        assert!(fits("switch", "window", &"W".repeat(MAX_NAME)));
        assert!(!fits("switch", "window", &"W".repeat(MAX_NAME + 1)));
    }

    #[test]
    fn indented_text_fits_the_grammar_and_the_parser_but_blank_text_fits_neither() {
        use crate::planner::reply::{Record, parse_line};
        let blank = GRAMMAR
            .lines()
            .find(|line| line.starts_with("blank "))
            .expect("blank rule");
        assert!(
            blank.contains(r"[\x20") && blank.contains(r#""\\" [tnrf]"#),
            "{blank}"
        );
        assert!(GRAMMAR.contains("text    ::= \"\\\"\" (lead char{0,299} | blank{1,16} lead"));
        assert_eq!(
            parse_line(r#"{"step":1,"goal":"    Hello"}"#),
            Ok(Record::Step {
                id: 1,
                goal: "    Hello".into()
            })
        );
        assert!(parse_line(r#"{"step":1,"goal":"    "}"#).is_err());
    }

    #[test]
    fn an_empty_table_allows_no_action_on_a_control() {
        let empty = Snapshot {
            controls: Vec::new(),
            ..table()
        };
        for blocked in [None, Some(Blocked::Held(2))] {
            let grammar = for_turn(
                &empty,
                Turn {
                    next_step: 4,
                    next_act: 9,
                    blocked,
                    retry_without_keys: false,
                },
            );
            assert!(
                grammar.contains("move ::= press | open | switch | wait\n"),
                "{grammar}"
            );
            for rule in ["move", "retry", "p0", "q0"] {
                let line = grammar
                    .lines()
                    .find(|line| line.starts_with(&format!("{rule} ::=")))
                    .unwrap_or_default();
                for op in [
                    "click", "double", "focus", "scroll", "toggle", "select", "type",
                ] {
                    assert!(!line.contains(op), "{line}");
                }
            }
        }
    }

    #[test]
    fn a_turn_grammar_names_controls_only_by_id() {
        for blocked in [None, Some(Blocked::Held(2))] {
            let grammar = for_turn(
                &table(),
                Turn {
                    next_step: 4,
                    next_act: 9,
                    blocked,
                    retry_without_keys: false,
                },
            );
            assert!(!grammar.contains(r#"\"name\":"#), "{grammar}");
            assert!(grammar.contains(r#"click ::= "\"click\",\"control\":" control"#));
        }
        assert!(GRAMMAR.contains(r#"target  ::= "\"control\":" control | "\"name\":" name"#));
    }

    #[test]
    fn a_turn_grammar_numbers_steps_and_acts_and_ends_after_a_click() {
        let grammar = for_turn(
            &table(),
            Turn {
                next_step: 4,
                next_act: 9,
                blocked: None,
                retry_without_keys: false,
            },
        );
        assert!(grammar.starts_with("root ::= (cancel nl){0,3} (p0 | end) nl?\n"));
        assert!(grammar.contains(
            r#"p0 ::= "{\"act\":9,\"step\":4,\"do\":" (type confirm? "}" (nl p1 | nl end)? | move confirm? "}")"#
        ));
        assert!(grammar.contains(
            r#"p7 ::= "{\"act\":16,\"step\":11,\"do\":" (type confirm? "}" (nl end)? | move confirm? "}")"#
        ));
        assert!(
            !grammar.contains(r#"\"goal\":"#),
            "a normal turn writes no step line: its act names the step"
        );
        assert!(!grammar.contains("p8 ::="));
        assert!(grammar.contains(r#"control ::= "3" | "4" | "5""#));
        assert!(!grammar.contains("body"));
        for kept in KEPT {
            assert!(grammar.contains(&format!("\n{kept} ")), "{kept}");
        }
    }

    #[test]
    fn a_held_step_must_be_retried_cancelled_or_asked_about_first() {
        let grammar = for_turn(
            &table(),
            Turn {
                next_step: 4,
                next_act: 9,
                blocked: Some(Blocked::Held(2)),
                retry_without_keys: false,
            },
        );
        assert!(grammar.starts_with(
            "root ::= \"{\\\"cancel\\\":2}\" (nl (p0 | end))? nl? | retry nl? | ask nl?\n"
        ));
        assert!(grammar.contains(
            r#"retry ::= ("{\"step\":2,\"goal\":" text "}" nl)? "{\"act\":9,\"step\":2,\"do\":" (type confirm? "}" (nl q0 | nl end)? | move confirm? "}")"#
        ));
        assert!(grammar.contains(r#"q0 ::= "{\"act\":10,"#));
        assert!(!grammar.contains("unkeyed"));

        let grammar = for_turn(
            &table(),
            Turn {
                next_step: 4,
                next_act: 9,
                blocked: Some(Blocked::Held(2)),
                retry_without_keys: true,
            },
        );
        assert!(
            grammar.contains(r#"(type confirm? "}" (nl q0 | nl end)? | unkeyed confirm? "}")"#)
        );
        assert!(
            grammar.contains(
                "unkeyed ::= click | double | focus | toggle | select | scroll | open | switch | drag | wait\n"
            )
        );
    }
}
