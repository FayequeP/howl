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
op      ::= click | type | toggle | select | press | scroll | open | drag
click   ::= "\"click\"," target
type    ::= "\"type\"," target ",\"text\":" text
toggle  ::= "\"toggle\"," target
select  ::= "\"select\",\"control\":" control ",\"option\":" name
press   ::= "\"press\"" (",\"control\":" control)? ",\"keys\":" keys
scroll  ::= "\"scroll\",\"control\":" control ",\"lines\":" lines
open    ::= "\"open\",\"app\":" name
drag    ::= "\"drag\",\"control\":" control ",\"onto\":" control
target  ::= "\"control\":" control | "\"name\":" name
confirm ::= ",\"confirm\":" text
cancel  ::= "{\"cancel\":" id "}"
ask     ::= "{\"ask\":" text "}"
done    ::= "{\"done\":" text "}"
control ::= id
id      ::= [1-9] [0-9]? [0-9]? [0-9]?
lines   ::= "-"? [1-9] [0-9]?
keys    ::= "\"" "ctrl+"? "alt+"? "shift+"? "win+"? key "\""
key     ::= [a-z0-9] | "f" ([1-9] | "1" [0-9] | "2" [0-4]) | "enter" | "tab" | "esc" | "space" | "backspace" | "delete" | "insert" | "home" | "end" | "pageup" | "pagedown" | "up" | "down" | "left" | "right"
text    ::= "\"" (lead char{0,299} | blank{1,16} lead char{0,283}) "\""
name    ::= "\"" (lead char{0,99} | blank{1,16} lead char{0,83}) "\""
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
    "nl", "click", "type", "toggle", "select", "press", "scroll", "open", "drag", "confirm",
    "cancel", "ask", "done", "control", "id", "lines", "keys", "key", "text", "name", "lead",
    "blank", "char",
];

/// Actions one reply may hold, at most. The grammar gives each step one action.
pub const ACTS_PER_REPLY: u32 = 8;

/// Steps a turn's grammar allows after an action that can change the screen. A small
/// model given more repeats its last step, and each guess past the screen it can
/// foresee only fails when it plays.
pub const LOOKAHEAD: u32 = 2;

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
    /// It failed, was not confirmed or was declined: retrying it needs its step line.
    Held(StepId),
    /// It has no action yet, such as after its action line was rejected: an action
    /// line for it may come with or without its step line again.
    Empty(StepId),
}

/// The grammar for one turn, for a model that can constrain its output. It is stricter
/// than [`GRAMMAR`], which stays the format every reply must fit:
///
/// - Step and act ids are the next ones, in order, so none is reused or skipped.
/// - Each step has one action, right after its step line.
/// - Actions on this turn's screen name their control by id. A click, toggle, select,
///   scroll, drag or app opening can change the screen, so the actions after it may also
///   name a click, typing or toggle's control by its visible name, which Howl finds when
///   the action plays. At most [`LOOKAHEAD`] steps follow it, and at most
///   [`ACTS_PER_REPLY`] steps fit in a reply, so a model that repeats itself stops and
///   sees the screen.
/// - A key press ends the reply: Howl often cannot see what it did, and nothing planned
///   behind an unconfirmed action plays.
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
            let mut retry = pair(
                step,
                next_act,
                Then {
                    typed: Some("q0"),
                    moved: Some(&format!("q0n{LOOKAHEAD}")),
                },
                typing.then_some("type"),
                "move",
                !retry_without_keys,
            );
            if matches!(blocked, Some(Blocked::Empty(_))) {
                retry = retry.replacen(" nl ", " nl)? ", 1);
                retry.insert(0, '(');
            }
            let _ = writeln!(grammar, "retry ::= {retry}");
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
    grammar.push_str(NAMED);
    if typing {
        grammar.push_str("typed ::= type | ntype\n");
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
/// typing at text fields, a toggle at anything else, and a choice at a list or menu item
/// with that item's own name, which is what the executor accepts. A key press goes
/// where the keyboard focus is. An empty table allows no action on a control.
struct Ops {
    moves: Vec<&'static str>,
    typing: bool,
    rules: String,
}

const REPLACED: &[&str] = &["click", "type", "toggle", "select", "press"];

/// Actions that name their control, for a screen an earlier action of the reply opens.
const NAMED: &str = r#"later ::= move | nclick | ntoggle
nclick ::= "\"click\",\"name\":" name
ntype ::= "\"type\",\"name\":" name ",\"text\":" text
ntoggle ::= "\"toggle\",\"name\":" name
"#;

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
            moves.push("click");
            rules.push_str(r#"click ::= "\"click\",\"control\":" control"#);
            rules.push('\n');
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
        if !snapshot.controls.is_empty() {
            moves.push("scroll");
        }
        moves.push("open");
        if snapshot.controls.len() > 1 {
            moves.push("drag");
        }
        rules.push_str(r#"press ::= "\"press\",\"keys\":" keys"#);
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

/// Rules for step `step + k` with act `act + k`, for `k` from 0 to `count - 1`:
/// `{prefix}{k}` for a step on this turn's screen, and `{prefix}{k}n{d}` for a step
/// after one that can change it, with `d` steps left to that screen including this one.
/// Typing keeps the screen the next step is on; any other action leads to steps that may
/// name their controls.
fn chain(grammar: &mut String, prefix: &str, step: StepId, act: ActId, count: u32, typing: bool) {
    for k in 0..count {
        let more = k + 1 < count;
        let here = more.then(|| format!("{prefix}{}", k + 1));
        let ahead = |left: u32| (more && left > 0).then(|| format!("{prefix}{}n{left}", k + 1));
        let _ = writeln!(
            grammar,
            "{prefix}{k} ::= {}",
            pair(
                step + k,
                act + k,
                Then {
                    typed: here.as_deref(),
                    moved: ahead(LOOKAHEAD).as_deref(),
                },
                typing.then_some("type"),
                "move",
                true,
            )
        );
        for left in 1..=LOOKAHEAD {
            let next = ahead(left - 1);
            let _ = writeln!(
                grammar,
                "{prefix}{k}n{left} ::= {}",
                pair(
                    step + k,
                    act + k,
                    Then {
                        typed: next.as_deref(),
                        moved: next.as_deref(),
                    },
                    Some(if typing { "typed" } else { "ntype" }),
                    "later",
                    true,
                )
            );
        }
    }
}

/// The rule a reply may go on with after a step's action: after typing, or after one of
/// the actions that can change the screen. `None` when the reply is full.
struct Then<'a> {
    typed: Option<&'a str>,
    moved: Option<&'a str>,
}

/// A step line and its one action: typing by the rule `typed`, which may also end the
/// reply with `end`, one of the rule `moves`, or a key press when `keys` allows it, which
/// ends the reply.
fn pair(
    step: StepId,
    act: ActId,
    then: Then<'_>,
    typed: Option<&str>,
    moves: &str,
    keys: bool,
) -> String {
    let after_typing = match then.typed {
        Some(next) => format!("(nl {next} | nl end)?"),
        None => "(nl end)?".to_owned(),
    };
    let typed = match typed {
        Some(rule) => format!(r#"{rule} confirm? "}}" {after_typing} | "#),
        None => String::new(),
    };
    let after_move = match then.moved {
        Some(next) => format!(" (nl {next})?"),
        None => String::new(),
    };
    let press = if keys { r#" | press confirm? "}""# } else { "" };
    format!(
        r#""{{\"step\":{step},\"goal\":" text "}}" nl "{{\"act\":{act},\"step\":{step},\"do\":" ({typed}{moves} confirm? "}}"{after_move}{press})"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::{
        action::{MODIFIERS, NAMED_KEYS},
        boundary::Control,
        reply::{MAX_NAME, MAX_TEXT},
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
        assert!(grammar.contains("move ::= click | toggle | select | scroll | open | drag\n"));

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
        assert!(!grammar.lines().any(|line| line.starts_with("type ::=")));
        assert!(
            !grammar
                .lines()
                .any(|line| line.starts_with("p0 ") && line.contains("type"))
        );
        assert!(
            grammar.contains("move ::= click | toggle | scroll | open\n"),
            "a drag needs two controls"
        );
        assert!(!grammar.contains("select"));
        assert!(grammar.contains("move ::= click | toggle | scroll | open\n"));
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
        for (field, max) in [("text", MAX_TEXT), ("name", MAX_NAME)] {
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
            assert!(grammar.contains("move ::= open\n"), "{grammar}");
            for rule in ["move", "retry", "p0", "q0"] {
                let line = grammar
                    .lines()
                    .find(|line| line.starts_with(&format!("{rule} ::=")))
                    .unwrap_or_default();
                for op in ["click", "scroll", "toggle", "select", "type"] {
                    assert!(!line.contains(op), "{line}");
                }
            }
        }
    }

    #[test]
    fn after_an_action_that_can_change_the_screen_a_reply_goes_on_by_control_names() {
        let grammar = for_turn(
            &table(),
            Turn {
                next_step: 4,
                next_act: 9,
                blocked: None,
                retry_without_keys: false,
            },
        );
        let rule = |name: &str| {
            grammar
                .lines()
                .find(|line| line.starts_with(&format!("{name} ::= ")))
                .unwrap_or_else(|| panic!("no {name} rule in {grammar}"))
        };
        assert!(
            rule("p0").ends_with(
                r#"(type confirm? "}" (nl p1 | nl end)? | move confirm? "}" (nl p1n2)? | press confirm? "}")"#
            ),
            "{}",
            rule("p0")
        );
        assert!(rule("p1n2").starts_with(
            r#"p1n2 ::= "{\"step\":5,\"goal\":" text "}" nl "{\"act\":10,\"step\":5,\"do\":" "#
        ));
        assert!(
            rule("p1n2").ends_with(
                r#"(typed confirm? "}" (nl p2n1 | nl end)? | later confirm? "}" (nl p2n1)? | press confirm? "}")"#
            ),
            "{}",
            rule("p1n2")
        );
        assert!(
            rule("p2n1").ends_with(
                r#"(typed confirm? "}" (nl end)? | later confirm? "}" | press confirm? "}")"#
            ),
            "at most {LOOKAHEAD} steps follow a screen change: {}",
            rule("p2n1")
        );
        assert!(rule("p7n2").ends_with(
            r#"(typed confirm? "}" (nl end)? | later confirm? "}" | press confirm? "}")"#
        ));
        assert_eq!(rule("later"), "later ::= move | nclick | ntoggle");
        assert_eq!(rule("typed"), "typed ::= type | ntype");
        assert_eq!(rule("nclick"), r#"nclick ::= "\"click\",\"name\":" name"#);
        assert_eq!(
            rule("ntype"),
            r#"ntype ::= "\"type\",\"name\":" name ",\"text\":" text"#
        );
        assert_eq!(
            rule("ntoggle"),
            r#"ntoggle ::= "\"toggle\",\"name\":" name"#
        );
        assert_eq!(
            rule("click"),
            r#"click ::= "\"click\",\"control\":" control"#
        );
        for current in ["p0", "move", "type", "toggle", "select"] {
            assert!(!rule(current).contains("name"), "{}", rule(current));
        }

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
        assert!(grammar.contains(
            r#"(ntype confirm? "}" (nl p2n1 | nl end)? | later confirm? "}" (nl p2n1)? | press confirm? "}")"#
        ));
        assert!(!grammar.contains("typed ::="));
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
            r#"p0 ::= "{\"step\":4,\"goal\":" text "}" nl "{\"act\":9,\"step\":4,\"do\":" (type confirm? "}" (nl p1 | nl end)? | move confirm? "}" (nl p1n2)? | press confirm? "}")"#
        ));
        assert!(grammar.contains(
            r#"p7n2 ::= "{\"step\":11,\"goal\":" text "}" nl "{\"act\":16,\"step\":11,\"do\":" (typed confirm? "}" (nl end)? | later confirm? "}" | press confirm? "}")"#
        ));
        assert!(!grammar.contains("p8"));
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
            r#"retry ::= "{\"step\":2,\"goal\":" text "}" nl "{\"act\":9,\"step\":2,\"do\":" (type confirm? "}" (nl q0 | nl end)? | move confirm? "}" (nl q0n2)? | press confirm? "}")"#
        ));
        assert!(grammar.contains(r#"q0 ::= "{\"step\":4,\"goal\":" text "}" nl "{\"act\":10,"#));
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
        let retry = grammar
            .lines()
            .find(|line| line.starts_with("retry ::= "))
            .unwrap();
        assert!(
            retry.ends_with(
                r#"(type confirm? "}" (nl q0 | nl end)? | move confirm? "}" (nl q0n2)?)"#
            ),
            "a retry after a key press that showed no change is no key press: {retry}"
        );
    }
}
