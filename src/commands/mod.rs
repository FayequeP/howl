pub mod contract;
pub mod ranker;
pub mod speech;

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
const GRAMMAR_WORDS: &[&str] = &[
    "set",
    "to",
    "clear",
    "toggle",
    "select",
    "scroll",
    "up",
    "down",
    "in",
    "into",
    "on",
    "line",
    "lines",
    "the",
    "please",
    "zipline",
    "button",
    "field",
    "box",
    "checkbox",
    "check",
    "tab",
    "item",
    "link",
    "uh",
    "um",
    "erm",
    "hey",
    "okay",
    "can",
    "could",
    "would",
    "will",
    "you",
    "for",
    "me",
    "thanks",
    "thank",
    "launch",
    "start",
    "google",
    "look",
    "then",
    "and",
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
    "twenty",
    "thirty",
    "forty",
    "fifty",
    "sixty",
    "seventy",
    "eighty",
    "ninety",
];
const DEFAULT_SCROLL_LINES: i32 = 3;
const SENTENCE_END: [char; 3] = ['.', '!', '?'];

impl CommandResolver for Grammar {
    fn resolve(&self, command: &str, snapshot: &Snapshot) -> Resolution {
        resolve(command, snapshot, false)
    }
}

fn resolve(command: &str, snapshot: &Snapshot, fuzzy: bool) -> Resolution {
    if snapshot.quality == TreeQuality::Unavailable {
        return Resolution::Unmatched;
    }
    let targets = Targets { snapshot, fuzzy };
    let command = trim_command(command);
    let Some((verb, rest)) = split_verb(command) else {
        return Resolution::Unmatched;
    };
    let verb = verb.to_ascii_lowercase();
    let verb = verb.as_str();

    if let Some((operation, roles)) = named_action(verb) {
        return targets.pick(rest, roles, |_| operation);
    }
    if TYPE_VERBS.contains(&verb) {
        return resolve_type(targets, rest);
    }
    match verb {
        "set" => one_of(
            splits(rest, &[" to "])
                .into_iter()
                .map(|(field, text)| set_value(targets, field, text)),
        ),
        "clear" => set_value(targets, rest, ""),
        "scroll" => resolve_scroll(targets, rest),
        _ if rest.is_empty() && BARE_BUTTONS.contains(&verb) => {
            targets.pick(verb, &[Role::Button], |_| Operation::Invoke)
        }
        _ => Resolution::Unmatched,
    }
}

fn named_action(verb: &str) -> Option<(Operation, &'static [Role])> {
    match verb {
        _ if INVOKE_VERBS.contains(&verb) => {
            Some((Operation::Invoke, &[Role::Button, Role::Other]))
        }
        "toggle" => Some((Operation::Toggle, &[Role::Checkbox])),
        "select" => Some((Operation::Select, &[Role::Other, Role::Button])),
        _ => None,
    }
}

/// Every word a command for `snapshot` can use: the grammar's own words and the words
/// of each accessible name. Speech recognizers can be limited to these words.
pub fn vocabulary(snapshot: &Snapshot) -> Vec<String> {
    let names: Vec<String> = snapshot
        .elements
        .iter()
        .map(|element| normalize_name(&element.name))
        .collect();
    let mut words: Vec<String> = [INVOKE_VERBS, TYPE_VERBS, BARE_BUTTONS, GRAMMAR_WORDS]
        .concat()
        .into_iter()
        .map(str::to_owned)
        .chain(names.iter().flat_map(|name| {
            name.split(|c: char| !(c.is_alphanumeric() || "'".contains(c)))
                .filter(|word| !word.is_empty())
                .map(str::to_owned)
        }))
        .collect();
    words.sort();
    words.dedup();
    words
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

/// Initial impact hint for a grammar match. Dispatch independently assesses the
/// resolved action, including effects that cannot be inferred from its name.
pub fn impact_for(name: &str, operation: &Operation) -> Impact {
    if matches!(operation, Operation::SetValue(_) | Operation::Scroll { .. }) {
        return Impact::Routine;
    }
    named_impact(name)
}

pub(crate) fn named_impact(name: &str) -> Impact {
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
            &[
                "install",
                "uninstall",
                "setup",
                "set up",
                "update now",
                "restart now",
            ],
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
                "get rid of",
            ],
        ),
        (
            Impact::Send,
            &[
                "send",
                "post",
                "publish",
                "share",
                "submit",
                "reply",
                "forward",
                "upload",
                "shoot it over",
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
        } else if let Some(rest) =
            strip_prefix_ci(command, prefix.trim_end()).and_then(|rest| rest.strip_prefix(','))
        {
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

/// Every way to split `text` at one of `keywords` (case-insensitive, overlapping matches
/// included), except in fully quoted text or inside a `"..."` pair. When a split follows a leading quoted segment
/// directly, only that split counts. Callers keep only splits whose target exists, so
/// names and values may themselves contain a keyword.
fn splits<'a>(text: &'a str, keywords: &[&str]) -> Vec<(&'a str, &'a str)> {
    if unquote(text) != text {
        return Vec::new();
    }
    let lower = text.to_ascii_lowercase();
    let odd_quotes = |part: &str| !part.matches('"').count().is_multiple_of(2);
    let mut splits = Vec::new();
    for index in 0..lower.len() {
        for keyword in keywords {
            if !lower.as_bytes()[index..].starts_with(keyword.as_bytes()) {
                continue;
            }
            let (head, tail) = (text[..index].trim(), text[index + keyword.len()..].trim());
            if !(odd_quotes(head) && odd_quotes(tail)) {
                splits.push((head, tail));
            }
        }
    }
    let is_quoted = |head: &str| unquote(head) != head;
    if splits.iter().any(|(head, _)| is_quoted(head)) {
        splits.retain(|(head, _)| is_quoted(head));
    }
    splits
}

/// The single action among candidate readings; distinct actions are ambiguous.
fn one_of(candidates: impl IntoIterator<Item = Resolution>) -> Resolution {
    let mut found = Resolution::Unmatched;
    for candidate in candidates {
        found = match (found, candidate) {
            (found, Resolution::Unmatched) => found,
            (Resolution::Unmatched, candidate) => candidate,
            (found, candidate) if found == candidate => found,
            _ => return Resolution::Ambiguous,
        };
    }
    found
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
fn find<'s>(targets: Targets<'s>, target: &str, roles: &[Role]) -> Result<&'s Element, Resolution> {
    let target = target.trim().trim_end_matches(SENTENCE_END);
    let mut names = vec![normalize_name(unquote(target))];
    let stripped = normalize_name(strip_target(target));
    if !names.contains(&stripped) {
        names.push(stripped);
    }
    for target in names.iter().filter(|target| !target.is_empty()) {
        for role in roles {
            let mut matches = targets.snapshot.elements.iter().filter(|element| {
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
    if targets.fuzzy {
        return speech::fuzzy_target(targets.snapshot, &names, roles);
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

#[derive(Clone, Copy)]
struct Targets<'s> {
    snapshot: &'s Snapshot,
    fuzzy: bool,
}

impl Targets<'_> {
    fn pick(
        self,
        target: &str,
        roles: &[Role],
        operation: impl FnOnce(&Element) -> Operation,
    ) -> Resolution {
        match find(self, target, roles) {
            Ok(element) => propose(element, operation(element)),
            Err(resolution) => resolution,
        }
    }
}

fn set_value(targets: Targets<'_>, field: &str, text: &str) -> Resolution {
    targets.pick(field, &[Role::Edit], |_| {
        Operation::SetValue(unquote(text).to_string())
    })
}

fn resolve_type(targets: Targets<'_>, rest: &str) -> Resolution {
    let mut destinations = splits(rest, &[" into ", " in "]);
    if !destinations.is_empty() {
        if targets.fuzzy {
            for (_, field) in &mut destinations {
                *field = speech::trim_politeness(field);
            }
        }
        let resolve_destinations = |targets| {
            one_of(
                destinations
                    .iter()
                    .map(|(text, field)| set_value(targets, field, text)),
            )
        };
        if targets.fuzzy {
            let exact = resolve_destinations(Targets {
                fuzzy: false,
                ..targets
            });
            if exact != Resolution::Unmatched {
                return exact;
            }
        }
        return resolve_destinations(targets);
    }
    if rest.is_empty() {
        return Resolution::Unmatched;
    }
    let mut edits = targets
        .snapshot
        .elements
        .iter()
        .filter(|element| element.role == Role::Edit);
    match (edits.next(), edits.next()) {
        (Some(field), None) => propose(field, Operation::SetValue(unquote(rest).to_string())),
        (Some(_), Some(_)) => Resolution::Ambiguous,
        (None, _) => Resolution::Unmatched,
    }
}

fn resolve_scroll(targets: Targets<'_>, rest: &str) -> Resolution {
    one_of(
        splits(rest, &[" in ", " on "])
            .into_iter()
            .filter_map(|(motion, target)| Some((scroll_lines(motion, targets.fuzzy)?, target)))
            .map(|(lines, target)| {
                targets.pick(target, &[Role::Other, Role::Edit], |_| Operation::Scroll {
                    lines,
                })
            }),
    )
}

/// `down|up [<n> [line|lines]]` as signed lines.
fn scroll_lines(motion: &str, spoken: bool) -> Option<i32> {
    let motion = motion.to_ascii_lowercase();
    let mut words = motion.split_whitespace();
    let sign = match words.next() {
        Some("down") => 1,
        Some("up") => -1,
        _ => return None,
    };
    let mut count: Vec<_> = words.collect();
    if count.is_empty() {
        return Some(sign * DEFAULT_SCROLL_LINES);
    }
    if matches!(count.last(), Some(&("line" | "lines"))) {
        count.pop();
    }
    let lines = match count.as_slice() {
        [count] => count.parse::<i32>().ok(),
        _ => None,
    }
    .or_else(|| {
        spoken
            .then(|| speech::number_words(&count.join(" ")))
            .flatten()
    })
    .filter(|count| (1..=1000).contains(count))?;
    Some(sign * lines)
}
