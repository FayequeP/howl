pub mod contract;

use crate::{
    actions::contract::{Action, Operation},
    safety::contract::{Impact, Proposal},
    uia::contract::{Element, Role, Snapshot, TreeQuality},
};
use contract::{CommandResolver, Resolution};

/// Deterministic command grammar: fixed verbs matched against accessible names, no model.
///
/// Supported forms (case-insensitive; target names match exactly after normalization):
/// - `click|press|invoke|tap|open|choose <name>`, or a bare common button word (`save`, `ok`, ...)
/// - `type|enter|write|input <text> in|into <field>`, `set <field> to <text>`,
///   `clear <field>`, and `type <text>` when exactly one edit field is present
///   (quote text that contains ` in `/` into `)
/// - `toggle <checkbox>`
/// - `select <name>`
/// - `scroll up|down [<n> [lines]] in <name>`
pub struct Grammar;

const INVOKE_VERBS: &[&str] = &["click", "press", "invoke", "tap", "open", "choose", "hit"];
const TYPE_VERBS: &[&str] = &["type", "enter", "write", "input"];
const BARE_BUTTONS: &[&str] = &[
    "ok", "cancel", "save", "close", "apply", "next", "back", "finish", "done", "yes", "no",
    "retry", "skip", "continue", "submit", "send", "print", "undo", "redo", "refresh", "search",
];
const DEFAULT_SCROLL_LINES: i32 = 3;
const SENTENCE_END: [char; 3] = ['.', '!', '?'];

impl CommandResolver for Grammar {
    fn resolve(&self, command: &str, snapshot: &Snapshot) -> Resolution {
        if snapshot.quality == TreeQuality::Unavailable {
            return Resolution::Unmatched;
        }
        let command = trim_command(command);
        let Some((verb, rest)) = split_verb(command) else {
            return Resolution::Unmatched;
        };
        let verb = verb.to_ascii_lowercase();
        let verb = verb.as_str();

        if INVOKE_VERBS.contains(&verb) {
            return pick(snapshot, rest, &[Role::Button, Role::Other], |_| {
                Operation::Invoke
            });
        }
        if TYPE_VERBS.contains(&verb) {
            return resolve_type(snapshot, rest);
        }
        match verb {
            "set" => match split_keyword(rest, &[" to "], Occurrence::First) {
                Some((field, text)) => set_value(snapshot, field, text),
                None => Resolution::Unmatched,
            },
            "clear" => set_value(snapshot, rest, ""),
            "toggle" => pick(snapshot, rest, &[Role::Checkbox], |_| Operation::Toggle),
            "select" => pick(snapshot, rest, &[Role::Other, Role::Button], |_| {
                Operation::Select
            }),
            "scroll" => resolve_scroll(snapshot, rest),
            _ if rest.is_empty() && BARE_BUTTONS.contains(&verb) => {
                pick(snapshot, verb, &[Role::Button], |_| Operation::Invoke)
            }
            _ => Resolution::Unmatched,
        }
    }
}

/// Normalize an accessible name or a spoken target: case, whitespace, access-key `&`,
/// and trailing `.`/`!`/`?`/`…`/`:` are ignored.
pub fn normalize_name(name: &str) -> String {
    let mut name = name.replace('&', "").to_lowercase();
    loop {
        let trimmed = name
            .trim()
            .trim_end_matches(SENTENCE_END)
            .trim_end_matches('…')
            .trim_end_matches(':')
            .trim();
        if trimmed.len() == name.len() {
            break;
        }
        name = trimmed.to_string();
    }
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn same_name(a: &str, b: &str) -> bool {
    let (a, b) = (normalize_name(a), normalize_name(b));
    !a.is_empty() && a == b
}

/// Trusted impact for an operation on a named target. Text can only raise caution:
/// an unrecognized name stays routine, and any risky keyword requires confirmation.
pub fn impact_for(name: &str, operation: &Operation) -> Impact {
    const RULES: &[(Impact, &[&str])] = &[
        (
            Impact::AdminOrUac,
            &[
                "run as administrator",
                "run as admin",
                "user account control",
            ],
        ),
        (
            Impact::Install,
            &["install", "uninstall", "setup", "update now", "restart now"],
        ),
        (
            Impact::Pay,
            &[
                "pay",
                "buy",
                "purchase",
                "checkout",
                "check out",
                "order",
                "subscribe",
                "donate",
            ],
        ),
        (
            Impact::Delete,
            &[
                "delete",
                "remove",
                "erase",
                "discard",
                "empty",
                "format",
                "wipe",
                "reset",
                "overwrite",
            ],
        ),
        (
            Impact::Send,
            &[
                "send", "post", "publish", "share", "submit", "reply", "forward", "upload",
            ],
        ),
        (
            Impact::Permissions,
            &[
                "allow",
                "grant",
                "permission",
                "authorize",
                "accept",
                "trust",
                "sign in",
            ],
        ),
    ];
    if matches!(operation, Operation::SetValue(_) | Operation::Scroll { .. }) {
        return Impact::Routine;
    }
    let name = normalize_name(name);
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let phrase = format!(" {} ", words.join(" "));
    for (impact, keywords) in RULES {
        if keywords
            .iter()
            .any(|keyword| phrase.contains(&format!(" {keyword} ")))
        {
            return *impact;
        }
    }
    Impact::Routine
}

fn trim_command(command: &str) -> &str {
    let mut command = command.trim();
    for prefix in ["please ", "zipline "] {
        if let Some(rest) = strip_prefix_ci(command, prefix) {
            command = rest.trim_start();
        }
    }
    command
}

fn split_verb(command: &str) -> Option<(&str, &str)> {
    if command.is_empty() {
        return None;
    }
    Some(match command.split_once(char::is_whitespace) {
        Some((verb, rest)) => (verb, rest.trim()),
        None => (command.trim_end_matches(SENTENCE_END), ""),
    })
}

#[derive(Clone, Copy)]
enum Occurrence {
    First,
    Last,
}

/// Split at the first or last keyword outside double quotes, case-insensitively.
/// A leading quoted segment is kept whole.
fn split_keyword<'a>(
    text: &'a str,
    keywords: &[&str],
    occurrence: Occurrence,
) -> Option<(&'a str, &'a str)> {
    if let Some((quoted, after)) = leading_quote(text) {
        let lower = after.to_ascii_lowercase();
        return keywords.iter().find_map(|keyword| {
            let keyword = keyword.trim_start();
            lower
                .starts_with(keyword)
                .then(|| (quoted, after[keyword.len()..].trim()))
        });
    }
    let lower = text.to_ascii_lowercase();
    let matches = keywords
        .iter()
        .flat_map(|keyword| {
            lower
                .match_indices(keyword)
                .map(move |(index, _)| (index, keyword.len()))
        })
        .filter(|(index, _)| text[..*index].matches('"').count().is_multiple_of(2));
    match occurrence {
        Occurrence::First => matches.min_by_key(|(index, _)| *index),
        Occurrence::Last => matches.max_by_key(|(index, _)| *index),
    }
    .map(|(index, len)| (text[..index].trim(), text[index + len..].trim()))
}

fn leading_quote(text: &str) -> Option<(&str, &str)> {
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let end = text[1..].find(quote)? + 1;
    Some((&text[1..end], text[end + 1..].trim_start()))
}

fn unquote(text: &str) -> &str {
    match leading_quote(text) {
        Some((inner, rest)) if rest.trim_end_matches(SENTENCE_END).is_empty() => inner,
        _ => text,
    }
}

fn strip_target(target: &str) -> &str {
    let mut target = unquote(target.trim());
    if let Some(rest) = strip_prefix_ci(target, "the ") {
        target = rest.trim_start();
    }
    for suffix in [
        " button",
        " field",
        " box",
        " checkbox",
        " check box",
        " tab",
        " item",
        " link",
    ] {
        let Some(split) = target.len().checked_sub(suffix.len()) else {
            continue;
        };
        if let (Some(head), Some(tail)) = (target.get(..split), target.get(split..))
            && !head.trim().is_empty()
            && tail.eq_ignore_ascii_case(suffix)
        {
            return head.trim_end();
        }
    }
    target
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
        .filter(|rest| !rest.trim().is_empty())
}

/// Find the single element named `target`, trying roles in order of preference.
/// A tier with several matches is ambiguous; never fall through past it.
fn find<'s>(
    snapshot: &'s Snapshot,
    target: &str,
    roles: &[Role],
) -> Result<&'s Element, Resolution> {
    let target = target.trim().trim_end_matches(SENTENCE_END);
    let mut targets = vec![normalize_name(unquote(target))];
    let stripped = normalize_name(strip_target(target));
    if !targets.contains(&stripped) {
        targets.push(stripped);
    }
    for target in targets.iter().filter(|target| !target.is_empty()) {
        for role in roles {
            let mut matches = snapshot.elements.iter().filter(|element| {
                element.role == *role && normalize_name(&element.name) == *target
            });
            if let Some(element) = matches.next() {
                return match matches.next() {
                    Some(_) => Err(Resolution::Ambiguous),
                    None => Ok(element),
                };
            }
        }
    }
    Err(Resolution::Unmatched)
}

fn propose(element: &Element, operation: Operation) -> Resolution {
    Resolution::Action(Proposal {
        impact: impact_for(&element.name, &operation),
        action: Action {
            target: element.reference,
            operation,
        },
    })
}

fn pick(
    snapshot: &Snapshot,
    target: &str,
    roles: &[Role],
    operation: impl FnOnce(&Element) -> Operation,
) -> Resolution {
    match find(snapshot, target, roles) {
        Ok(element) => propose(element, operation(element)),
        Err(resolution) => resolution,
    }
}

fn set_value(snapshot: &Snapshot, field: &str, text: &str) -> Resolution {
    pick(snapshot, field, &[Role::Edit], |_| {
        Operation::SetValue(unquote(text).to_string())
    })
}

fn resolve_type(snapshot: &Snapshot, rest: &str) -> Resolution {
    if let Some((text, field)) = split_keyword(rest, &[" into ", " in "], Occurrence::Last)
        && !field.is_empty()
    {
        return set_value(snapshot, field, text);
    }
    if rest.is_empty() {
        return Resolution::Unmatched;
    }
    let mut edits = snapshot
        .elements
        .iter()
        .filter(|element| element.role == Role::Edit);
    match (edits.next(), edits.next()) {
        (Some(field), None) => propose(field, Operation::SetValue(unquote(rest).to_string())),
        (Some(_), Some(_)) => Resolution::Ambiguous,
        (None, _) => Resolution::Unmatched,
    }
}

fn resolve_scroll(snapshot: &Snapshot, rest: &str) -> Resolution {
    let Some((motion, target)) = split_keyword(rest, &[" in ", " on "], Occurrence::First) else {
        return Resolution::Unmatched;
    };
    let mut words = motion.split_whitespace().map(str::to_ascii_lowercase);
    let sign = match words.next().as_deref() {
        Some("down") => 1,
        Some("up") => -1,
        _ => return Resolution::Unmatched,
    };
    let lines = match words.next() {
        None => DEFAULT_SCROLL_LINES,
        Some(count) => match count.parse::<i32>() {
            Ok(count) if (1..=1000).contains(&count) => count,
            _ => return Resolution::Unmatched,
        },
    };
    if !matches!(words.next().as_deref(), None | Some("line" | "lines")) || words.next().is_some() {
        return Resolution::Unmatched;
    }
    pick(snapshot, target, &[Role::Other, Role::Edit], |_| {
        Operation::Scroll {
            lines: sign * lines,
        }
    })
}
