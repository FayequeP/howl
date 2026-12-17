pub mod contract;
pub mod explorer;
pub mod gestures;
pub mod guide;
pub mod preview;
pub mod speech;

use crate::{
    actions::contract::{Action, Operation},
    safety::contract::{Impact, Proposal},
    uia::contract::{Element, Role, Snapshot, TreeQuality},
};
use contract::{CommandResolver, Resolution};

/// Deterministic command grammar: fixed verbs matched against accessible names, no model.
///
/// Supported forms (case-insensitive; target names match exactly first, then by
/// whole-word partial match when unambiguous):
/// - `click|press|invoke|tap|open|choose <name>`, or a bare common button word (`save`, `ok`, ...)
/// - `type|enter|write|input <text> in|into <field>`, `set <field> to <text>`,
///   `clear <field>`, and `type <text>` when exactly one edit field is present
///   (quote text that contains ` in `/` into `)
/// - `append <text> to <field>`, or `append <text>` with one edit field
/// - `toggle <checkbox>`
/// - `select <name>`
/// - `scroll up|down [<n> [lines]] [in <name>]` (unnamed scroll needs a document)
///
/// Guide phrasing ("where is X", "show me where X is") only points at a control and is
/// parsed by [`guide::parse`], never by this resolver.
/// Right and double click, drag and menu wording resolves through
/// [`gestures::resolve_gesture`] instead, since those are not element operations.
pub struct Grammar;

const INVOKE_VERBS: &[&str] = &["click", "press", "invoke", "tap", "open", "choose", "hit"];
const TYPE_VERBS: &[&str] = &["type", "enter", "write", "input"];
const BARE_BUTTONS: &[&str] = &[
    "ok", "cancel", "save", "close", "apply", "next", "back", "finish", "done", "yes", "no",
    "retry", "skip", "continue", "submit", "send", "print", "undo", "redo", "refresh", "search",
];
const GRAMMAR_WORDS: &[&str] = &[
    "append",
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
    "inside",
    "on",
    "line",
    "lines",
    "the",
    "please",
    "howl",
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
        resolve_detailed(command, snapshot, MatchMode::Partial).into_resolution()
    }
}

pub(super) fn resolve_exact(command: &str, snapshot: &Snapshot) -> Resolution {
    resolve_detailed(command, snapshot, MatchMode::Exact).into_resolution()
}

/// Names of the distinct elements that caused `command` to be ambiguous on `snapshot`.
pub fn ambiguous_targets(command: &str, snapshot: &Snapshot, spoken: bool) -> Vec<String> {
    let DetailedResolution::Ambiguous(candidates) =
        resolve_command_detailed(command, snapshot, spoken)
    else {
        return Vec::new();
    };
    distinct_names(&candidates)
}

/// Format a clarifying question naming the ambiguous targets, or `None` if `command`
/// is not ambiguous on `snapshot`.
pub fn clarifying_question(command: &str, snapshot: &Snapshot, spoken: bool) -> Option<String> {
    let DetailedResolution::Ambiguous(candidates) =
        resolve_command_detailed(command, snapshot, spoken)
    else {
        return None;
    };
    Some(format_clarifying_question(&distinct_names(&candidates)))
}

/// Resolve a short clarification reply (e.g. `"Search Wikipedia"` or `"Wikipedia"`)
/// against the ambiguous candidates of `original_command` on the current `snapshot`.
/// Returns `None` if `reply` does not match any candidate (so the caller can treat it
/// as a new command).
pub fn resolve_clarification(
    original_command: &str,
    reply: &str,
    snapshot: &Snapshot,
    spoken: bool,
) -> Option<Resolution> {
    let DetailedResolution::Ambiguous(candidates) =
        resolve_command_detailed(original_command, snapshot, spoken)
    else {
        return None;
    };
    let reply = if spoken {
        speech::trim_politeness(reply.trim())
    } else {
        reply.trim()
    };
    let reply = reply.trim().trim_end_matches(SENTENCE_END);
    let mut names = vec![normalize_name(unquote(reply))];
    let stripped = normalize_name(strip_target(reply));
    if !names.contains(&stripped) {
        names.push(stripped);
    }
    names.retain(|name| !name.is_empty());
    if names.is_empty() {
        return None;
    }

    for target in &names {
        let matched: Vec<_> = candidates
            .iter()
            .filter(|(element, _)| normalize_name(&element.name) == *target)
            .collect();
        if !matched.is_empty() {
            return Some(match matched.as_slice() {
                [(element, operation)] => propose(element, operation.clone()),
                _ => Resolution::Ambiguous,
            });
        }
    }

    for target in &names {
        let needle = target_words(target);
        let matched: Vec<_> = candidates
            .iter()
            .filter(|(element, _)| {
                let normalized = normalize_name(&element.name);
                contains_words(&target_words(&normalized), &needle)
            })
            .collect();
        if !matched.is_empty() {
            return Some(match matched.as_slice() {
                [(element, operation)] => propose(element, operation.clone()),
                _ => Resolution::Ambiguous,
            });
        }
    }

    None
}

fn distinct_names(candidates: &[(&Element, Operation)]) -> Vec<String> {
    let mut names = Vec::new();
    for (element, _) in candidates {
        let display = element.name.trim();
        if display.is_empty() {
            continue;
        }
        if !names
            .iter()
            .any(|existing: &String| same_name(existing, display))
        {
            names.push(display.to_string());
        }
    }
    names
}

pub(crate) fn format_clarifying_question(names: &[String]) -> String {
    match names {
        [] => "More than one target matched. Be more specific.".into(),
        [only] => format!("More than one \"{only}\" matched. Be more specific."),
        [a, b] => format!("Which one: \"{a}\" or \"{b}\"?"),
        [a, b, c] => format!("Which one: \"{a}\", \"{b}\", or \"{c}\"?"),
        [a, b, c, rest @ ..] => {
            format!(
                "Which one: \"{a}\", \"{b}\", \"{c}\", or {} more?",
                rest.len()
            )
        }
    }
}

fn resolve_command_detailed<'s>(
    command: &str,
    snapshot: &'s Snapshot,
    spoken: bool,
) -> DetailedResolution<'s> {
    if spoken {
        speech::resolve_spoken_detailed(command, snapshot)
    } else {
        resolve_detailed(command, snapshot, MatchMode::Partial)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MatchMode {
    Exact,
    Partial,
    Fuzzy,
}

pub(super) enum DetailedResolution<'s> {
    Action(&'s Element, Operation),
    Unmatched,
    Ambiguous(Vec<(&'s Element, Operation)>),
}

impl DetailedResolution<'_> {
    pub(super) fn into_resolution(self) -> Resolution {
        match self {
            Self::Action(element, operation) => propose(element, operation),
            Self::Unmatched => Resolution::Unmatched,
            Self::Ambiguous(_) => Resolution::Ambiguous,
        }
    }
}

pub(super) fn resolve_detailed<'s>(
    command: &str,
    snapshot: &'s Snapshot,
    mode: MatchMode,
) -> DetailedResolution<'s> {
    resolve_detailed_in_window(command, snapshot, mode, None)
}

pub(super) fn resolve_detailed_in_window<'s>(
    command: &str,
    snapshot: &'s Snapshot,
    mode: MatchMode,
    window_title: Option<&'s str>,
) -> DetailedResolution<'s> {
    if snapshot.quality == TreeQuality::Unavailable {
        return DetailedResolution::Unmatched;
    }
    let targets = Targets {
        snapshot,
        mode,
        window_title,
    };
    let command = trim_command(command);
    let Some((verb, rest)) = split_verb(command) else {
        return DetailedResolution::Unmatched;
    };
    let verb = verb.to_ascii_lowercase();
    let verb = verb.as_str();

    if let Some((operation, roles)) = named_action(verb) {
        return targets.pick_detailed(rest, roles, |_| operation.clone());
    }
    if TYPE_VERBS.contains(&verb) {
        return resolve_edit(
            targets,
            rest,
            &[" inside ", " into ", " in "],
            Operation::SetValue,
            true,
        );
    }
    match verb {
        "append" => resolve_edit(
            targets,
            rest,
            &[" to ", " into ", " inside "],
            Operation::Append,
            true,
        ),
        "set" => try_modes(targets, |t| {
            one_of_detailed(
                splits(rest, &[" to "])
                    .into_iter()
                    .map(|(field, text)| set_value(t, field, text)),
            )
        }),
        "clear" => set_value(targets, rest, ""),
        "scroll" => resolve_scroll(targets, rest),
        _ if rest.is_empty() && BARE_BUTTONS.contains(&verb) => {
            targets.pick_detailed(verb, &[Role::Button], |_| Operation::Invoke)
        }
        _ => DetailedResolution::Unmatched,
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
    let mut words: Vec<String> = [
        INVOKE_VERBS,
        TYPE_VERBS,
        BARE_BUTTONS,
        GRAMMAR_WORDS,
        guide::GUIDE_WORDS,
        gestures::GESTURE_WORDS,
        preview::PREVIEW_WORDS,
    ]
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

/// Whether the typed box or speech reads `text` as an instruction in some window: guide
/// phrasing, gesture or menu wording, or a grammar command, typed or spoken. The
/// resolvers are asked about a window with a control of every role named after every
/// run of words in `text`, so whatever control the instruction names is there.
pub fn reads_as_instruction(text: &str) -> bool {
    if guide::parse(text).is_some() {
        return true;
    }
    let window = every_control_named_in(text);
    gestures::resolve_gesture(text, &window) != gestures::GestureResolution::Unmatched
        || Grammar.resolve(text, &window) != Resolution::Unmatched
        || speech::SpeechResolver::default().resolve(text, &window) != Resolution::Unmatched
}

/// A window with one control of each role for every run of consecutive words in `text`,
/// as written, without the punctuation around it and as the resolver reads a target,
/// and for the search field that spoken searches type into. Symbol-only names such as
/// "+" are kept as written.
fn every_control_named_in(text: &str) -> Snapshot {
    const ROLES: [Role; 5] = [
        Role::Button,
        Role::Edit,
        Role::Checkbox,
        Role::Document,
        Role::Other,
    ];
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut names: Vec<String> = (0..words.len())
        .flat_map(|start| (start + 1..=words.len()).map(move |end| (start, end)))
        .flat_map(|(start, end)| {
            let run = words[start..end].join(" ");
            let bare = run.trim_matches(|c: char| !c.is_alphanumeric()).to_owned();
            // As the resolver reads a target: a quoted "+" names +, "the Save button" Save.
            let target = strip_target(&run).to_owned();
            [bare, target, run]
        })
        .filter(|name| !name.is_empty())
        .chain([speech::SEARCH_FIELD.to_owned()])
        .collect();
    names.sort();
    names.dedup();
    let elements = names
        .iter()
        .flat_map(|name| ROLES.map(|role| (role, name)))
        .zip(1..)
        .map(|((role, name), id)| Element {
            reference: crate::uia::contract::ElementRef { snapshot: 1, id },
            role,
            name: name.clone(),
        })
        .collect();
    Snapshot {
        version: 1,
        quality: TreeQuality::Usable,
        elements,
    }
}

fn try_modes<'s>(
    targets: Targets<'s>,
    mut f: impl FnMut(Targets<'s>) -> DetailedResolution<'s>,
) -> DetailedResolution<'s> {
    let modes: &[MatchMode] = match targets.mode {
        MatchMode::Exact => &[MatchMode::Exact],
        MatchMode::Partial => &[MatchMode::Exact, MatchMode::Partial],
        MatchMode::Fuzzy => &[MatchMode::Exact, MatchMode::Partial, MatchMode::Fuzzy],
    };
    for &mode in modes {
        let result = f(Targets { mode, ..targets });
        if !matches!(result, DetailedResolution::Unmatched) {
            return result;
        }
    }
    DetailedResolution::Unmatched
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
    if matches!(
        operation,
        Operation::SetValue(_)
            | Operation::Append(_)
            | Operation::AppendSpoken(_)
            | Operation::Scroll { .. }
    ) {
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
                "installer",
                "installers",
                "add extension",
                "add extensions",
                "add to chrome",
                "add to edge",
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
                "payment",
                "payments",
                "membership",
                "memberships",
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
                "wipe",
                "reset",
                "overwrite",
                "get rid of",
                "replace the file",
                "replace the files",
                "don t save",
                "dont save",
                "do not save",
                "without saving",
                "lose changes",
                "lose your changes",
                "lose all changes",
                "lose unsaved",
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
                "permissions",
                "authorize",
                "accept",
                "trust",
                "sign in",
                "account type",
                "account types",
                "camera access",
                "microphone access",
                "access your camera",
                "access your microphone",
                "access to your camera",
                "access to your microphone",
            ],
        ),
    ];
    const WHOLE_NAMES: &[(Impact, &[&str])] = &[(Impact::Install, &["get"])];
    // Modifier-letter apostrophes, as in "Donʼt", count as letters to Rust.
    const APOSTROPHES: &[char] = &['\u{2B9}', '\u{2BB}', '\u{2BC}', '\u{2BD}'];
    let shown = name;
    let name = normalize_name(name);
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric() || APOSTROPHES.contains(&c))
        .filter(|word| !word.is_empty())
        .collect();
    let joined = words.join(" ");
    if let Some(&(impact, _)) = WHOLE_NAMES
        .iter()
        .find(|(_, names)| names.contains(&joined.as_str()))
    {
        return impact;
    }
    let phrase = format!(" {joined} ").replace(" w o ", " without ");
    for (impact, keywords) in RULES {
        if keywords
            .iter()
            .any(|keyword| phrase.contains(&format!(" {keyword} ")))
            || (*impact == Impact::Delete && formats_storage(shown, &words))
        {
            return *impact;
        }
    }
    Impact::Routine
}

/// What dropping something onto a control named `name` does beyond clicking it: a drop
/// onto a recycle bin, trash or deleted-items folder deletes what was dropped.
pub fn drop_impact(name: &str) -> Impact {
    const BINS: &[&str] = &[
        "recycle bin",
        "recycling bin",
        "rubbish bin",
        "trash",
        "trash can",
        "wastebasket",
        "deleted items",
    ];
    let words: Vec<String> = normalize_name(name)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    let phrase = format!(" {} ", words.join(" "));
    if BINS.iter().any(|bin| phrase.contains(&format!(" {bin} "))) {
        Impact::Delete
    } else {
        Impact::Routine
    }
}

/// A button named just "Format" is the action that formats a disk, as in the last step
/// of Windows 11's Disks & volumes; only the Format menu runs without asking.
pub(crate) fn names_only_format(name: &str) -> bool {
    normalize_name(name)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .eq(["format"])
}

/// What a window's title or message names. A dialog that says just "Format" or
/// "Format?" is about formatting a disk, not the Format menu.
pub(crate) fn text_impact(text: &str) -> Impact {
    if names_only_format(text) {
        Impact::Delete
    } else {
        named_impact(text)
    }
}

/// A button named just "No". In a save prompt it closes without saving.
pub(crate) fn names_only_no(name: &str) -> bool {
    normalize_name(name)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .eq(["no"])
}

/// Text that asks whether to save changes, as a save prompt does: "Do you want to save
/// changes to Untitled?", "Want to save your changes to 'Book1.xlsx'?", "You have
/// unsaved changes. Save them before closing?" or Notepad++'s "Save file \"new 1\" ?".
/// The prompt's No button leaves the unsaved work behind, so it asks like a Delete.
pub(crate) fn asks_to_save(text: &str) -> bool {
    const ASKING: &[&[&str]] = &[
        &["save", "changes"],
        &["save", "the", "changes"],
        &["save", "your", "changes"],
        &["save", "all", "changes"],
        &["want", "to", "save"],
        &["unsaved", "changes"],
        &["not", "been", "saved"],
    ];
    // "Save ... before closing?" may name the document in between, as in "Save the
    // document before closing?" or "Save Untitled before closing?".
    const BEFORE_WITHIN: usize = 6;
    let asks = save_question(&text.to_lowercase());
    let text = normalize_name(text);
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let near_before = words.iter().enumerate().any(|(at, word)| {
        *word == "save"
            && words[at + 1..]
                .iter()
                .take(BEFORE_WITHIN)
                .any(|word| *word == "before")
    });
    asks || near_before
        || ASKING
            .iter()
            .any(|phrase| words.windows(phrase.len()).any(|window| window == *phrase))
}

/// A sentence with "save" that ends in a question mark, or "save ... before" in one
/// sentence, however long the name in between, as in "Save \"Q3 budget review final
/// v2.xlsx\" before closing?" or "Would you like to save Untitled?". Only a question mark
/// ends a sentence: a full stop or "!" may belong to a name, as in "Dr. Smith.docx" or
/// "Wow! notes.docx", and Windows file names cannot hold a question mark. Text that mentions
/// saving and asks something else, as in "Save failed. Try again?", asks too, since an
/// extra question is the safe side.
fn save_question(text: &str) -> bool {
    let mut saving = false;
    for token in text.split_whitespace() {
        for word in token
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
        {
            if saving && word == "before" {
                return true;
            }
            saving |= word == "save";
        }
        if token.ends_with('?') {
            if saving {
                return true;
            }
            saving = false;
        }
    }
    false
}

/// Formatting a disk, drive, partition, volume or card erases it, and so does a name
/// with a drive letter such as "E:". "Format" on its own opens the Format menu and
/// formats text with a text word, as in "Format Painter" or "Format Cells...".
/// Explorer's drive command is "Format..." on its own, and any other "Format ..." name
/// still asks.
fn formats_storage(name: &str, words: &[&str]) -> bool {
    const STORAGE: &[&str] = &[
        "disk",
        "disks",
        "drive",
        "drives",
        "partition",
        "partitions",
        "volume",
        "volumes",
        "usb",
        "sd",
        "card",
        "cards",
    ];
    const TEXT: &[&str] = &[
        "painter",
        "cell",
        "cells",
        "text",
        "font",
        "paragraph",
        "selection",
        "document",
        "code",
        "shape",
        "picture",
        "table",
        "chart",
        "number",
        "numbers",
        "page",
    ];
    if !words.contains(&"format") {
        return false;
    }
    let chars: Vec<char> = name.chars().collect();
    let drive_letter = chars.windows(2).enumerate().any(|(at, pair)| {
        pair[0].is_ascii_alphabetic()
            && pair[1] == ':'
            && at
                .checked_sub(1)
                .is_none_or(|before| !chars[before].is_alphanumeric())
    });
    if drive_letter || words.iter().any(|word| STORAGE.contains(word)) {
        return true;
    }
    match words {
        ["format"] => name.trim_end().ends_with(['.', '\u{2026}']),
        _ => !words.iter().any(|word| TEXT.contains(word)),
    }
}

fn trim_command(command: &str) -> &str {
    let mut command = command.trim();
    for prefix in ["please ", "howl "] {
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
fn one_of_detailed<'s>(
    candidates: impl IntoIterator<Item = DetailedResolution<'s>>,
) -> DetailedResolution<'s> {
    let mut found = DetailedResolution::Unmatched;
    for candidate in candidates {
        found = match (found, candidate) {
            (found, DetailedResolution::Unmatched) => found,
            (DetailedResolution::Unmatched, candidate) => candidate,
            (
                DetailedResolution::Action(a_elem, a_op),
                DetailedResolution::Action(b_elem, b_op),
            ) if a_elem.reference == b_elem.reference && a_op == b_op => {
                DetailedResolution::Action(a_elem, a_op)
            }
            (
                DetailedResolution::Action(a_elem, a_op),
                DetailedResolution::Action(b_elem, b_op),
            ) => DetailedResolution::Ambiguous(vec![(a_elem, a_op), (b_elem, b_op)]),
            (DetailedResolution::Ambiguous(mut items), DetailedResolution::Action(elem, op)) => {
                if !items
                    .iter()
                    .any(|(e, o)| e.reference == elem.reference && *o == op)
                {
                    items.push((elem, op));
                }
                DetailedResolution::Ambiguous(items)
            }
            (DetailedResolution::Action(elem, op), DetailedResolution::Ambiguous(mut items)) => {
                if !items
                    .iter()
                    .any(|(e, o)| e.reference == elem.reference && *o == op)
                {
                    items.insert(0, (elem, op));
                }
                DetailedResolution::Ambiguous(items)
            }
            (DetailedResolution::Ambiguous(mut left), DetailedResolution::Ambiguous(right)) => {
                for (elem, op) in right {
                    if !left
                        .iter()
                        .any(|(e, o)| e.reference == elem.reference && *o == op)
                    {
                        left.push((elem, op));
                    }
                }
                DetailedResolution::Ambiguous(left)
            }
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

pub(super) fn target_words(name: &str) -> Vec<&str> {
    name.split(|c: char| !c.is_alphanumeric() && !matches!(c, '\'' | '’'))
        .filter(|word| !word.is_empty())
        .collect()
}

fn contains_words(haystack: &[&str], needle: &[&str]) -> bool {
    !needle.is_empty()
        && needle.len() < haystack.len()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn exact_matches<'s>(
    snapshot: &'s Snapshot,
    name: &str,
    roles: &[Role],
) -> Result<&'s Element, Vec<&'s Element>> {
    if name.is_empty() {
        return Err(Vec::new());
    }
    for role in roles {
        let matches: Vec<_> = snapshot
            .elements
            .iter()
            .filter(|element| element.role == *role && normalize_name(&element.name) == name)
            .collect();
        if !matches.is_empty() {
            return match matches.as_slice() {
                [element] => Ok(element),
                _ => Err(matches),
            };
        }
    }
    Err(Vec::new())
}

/// Find the single element named `target`, trying roles in order of preference.
/// A tier with several matches is ambiguous; never fall through past it.
fn find_matches<'s>(
    targets: Targets<'s>,
    target: &str,
    roles: &[Role],
) -> Result<&'s Element, Vec<&'s Element>> {
    let target = target.trim().trim_end_matches(SENTENCE_END);
    let mut names = vec![normalize_name(unquote(target))];
    let stripped = normalize_name(strip_target(target));
    if !names.contains(&stripped) {
        names.push(stripped);
    }
    for target in &names {
        match exact_matches(targets.snapshot, target, roles) {
            Err(matches) if matches.is_empty() => {}
            matched => return matched,
        }
    }
    if targets.mode != MatchMode::Exact {
        for target in names.iter().filter(|target| !target.is_empty()) {
            let needle = target_words(target);
            if needle.is_empty() {
                continue;
            }
            let matches: Vec<_> = targets
                .snapshot
                .elements
                .iter()
                .filter(|element| {
                    if !roles.contains(&element.role) {
                        return false;
                    }
                    let normalized = normalize_name(&element.name);
                    contains_words(&target_words(&normalized), &needle)
                })
                .collect();
            if let Some(&element) = matches.first() {
                return if matches.len() == 1 {
                    Ok(element)
                } else {
                    Err(matches)
                };
            }
        }
    }
    if targets.mode == MatchMode::Fuzzy {
        return speech::fuzzy_targets(targets.snapshot, &names, roles);
    }
    Err(Vec::new())
}

/// The one element of `snapshot` named `name`, trying `roles` in order, matched exactly as
/// a command names its target. `Err` holds every match of an ambiguous name, or none.
pub fn find_named<'s>(
    snapshot: &'s Snapshot,
    name: &str,
    roles: &[Role],
) -> Result<&'s Element, Vec<&'s Element>> {
    find_matches(
        Targets {
            snapshot,
            mode: MatchMode::Exact,
            window_title: None,
        },
        name,
        roles,
    )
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
pub(super) struct Targets<'s> {
    pub(super) snapshot: &'s Snapshot,
    pub(super) mode: MatchMode,
    pub(super) window_title: Option<&'s str>,
}

impl<'s> Targets<'s> {
    pub(super) fn pick_detailed(
        self,
        target: &str,
        roles: &[Role],
        operation: impl Fn(&Element) -> Operation,
    ) -> DetailedResolution<'s> {
        with_operation(find_matches(self, target, roles), operation)
    }
}

fn with_operation<'s>(
    matched: Result<&'s Element, Vec<&'s Element>>,
    operation: impl Fn(&Element) -> Operation,
) -> DetailedResolution<'s> {
    match matched {
        Ok(element) => DetailedResolution::Action(element, operation(element)),
        Err(matches) if matches.is_empty() => DetailedResolution::Unmatched,
        Err(matches) => DetailedResolution::Ambiguous(
            matches
                .into_iter()
                .map(|element| (element, operation(element)))
                .collect(),
        ),
    }
}

fn set_value<'s>(targets: Targets<'s>, field: &str, text: &str) -> DetailedResolution<'s> {
    targets.pick_detailed(field, &[Role::Edit], |_| {
        Operation::SetValue(unquote(text).to_string())
    })
}

fn resolve_edit<'s>(
    targets: Targets<'s>,
    rest: &str,
    separators: &[&str],
    operation: fn(String) -> Operation,
    allow_implicit: bool,
) -> DetailedResolution<'s> {
    let mut destinations = splits(rest, separators);
    let edit = |text: &str| operation(unquote(text).to_string());
    if !destinations.is_empty() {
        let literal = |destinations: &[(&str, &str)]| {
            one_of_detailed(destinations.iter().rev().map(|(text, field)| {
                let name = normalize_name(unquote(field.trim_end_matches(SENTENCE_END)));
                with_operation(
                    exact_matches(targets.snapshot, &name, &[Role::Edit]),
                    |_| edit(text),
                )
            }))
        };
        let exact = literal(&destinations);
        if !matches!(exact, DetailedResolution::Unmatched) {
            return exact;
        }
        if targets.mode == MatchMode::Fuzzy {
            for (_, field) in &mut destinations {
                *field = speech::trim_politeness(field);
            }
            let exact = literal(&destinations);
            if !matches!(exact, DetailedResolution::Unmatched) {
                return exact;
            }
        }
        let matched = try_modes(targets, |t| {
            one_of_detailed(
                destinations
                    .iter()
                    .map(|(text, field)| t.pick_detailed(field, &[Role::Edit], |_| edit(text))),
            )
        });
        if !matches!(matched, DetailedResolution::Unmatched) {
            return matched;
        }
        if let Some(window_title) = targets.window_title {
            let edits: Vec<_> = targets
                .snapshot
                .elements
                .iter()
                .filter(|element| element.role == Role::Edit)
                .collect();
            if let [only_edit] = edits.as_slice() {
                let by_window = try_modes(targets, |t| {
                    one_of_detailed(
                        destinations
                            .iter()
                            .filter(|(_, field)| {
                                speech::matches_window_title(field, window_title, t.mode)
                            })
                            .map(|(text, _)| DetailedResolution::Action(only_edit, edit(text))),
                    )
                });
                if !matches!(by_window, DetailedResolution::Unmatched) {
                    return by_window;
                }
            }
        }
        return DetailedResolution::Unmatched;
    }
    if !allow_implicit || rest.is_empty() {
        return DetailedResolution::Unmatched;
    }
    let edits: Vec<_> = targets
        .snapshot
        .elements
        .iter()
        .filter(|element| element.role == Role::Edit)
        .collect();
    let operation = edit(rest);
    match edits.as_slice() {
        [field] => DetailedResolution::Action(field, operation),
        [] => DetailedResolution::Unmatched,
        many => DetailedResolution::Ambiguous(
            many.iter()
                .map(|&element| (element, operation.clone()))
                .collect(),
        ),
    }
}

fn resolve_scroll<'s>(targets: Targets<'s>, rest: &str) -> DetailedResolution<'s> {
    let spoken = targets.mode == MatchMode::Fuzzy;
    if let Some(lines) = scroll_lines(rest, spoken) {
        return targets
            .snapshot
            .elements
            .iter()
            .find(|element| element.role == Role::Document)
            .map_or(DetailedResolution::Unmatched, |root| {
                DetailedResolution::Action(root, Operation::Scroll { lines })
            });
    }
    let parsed: Vec<_> = splits(rest, &[" in ", " on "])
        .into_iter()
        .filter_map(|(motion, target)| Some((scroll_lines(motion, spoken)?, target)))
        .collect();
    try_modes(targets, |t| {
        one_of_detailed(parsed.iter().map(|&(lines, target)| {
            t.pick_detailed(target, &[Role::Other, Role::Edit, Role::Document], |_| {
                Operation::Scroll { lines }
            })
        }))
    })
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

#[cfg(test)]
mod tests {
    use super::speech::SpeechResolver;
    use super::*;
    use crate::uia::contract::ElementRef;

    #[test]
    fn spoken_append_preserves_payload_before_the_next_clause() {
        let body = Element {
            reference: ElementRef { snapshot: 1, id: 0 },
            role: Role::Edit,
            name: "Body".into(),
        };
        let mail = Snapshot {
            version: 1,
            quality: TreeQuality::Usable,
            elements: vec![body.clone()],
        };
        let (clause, tail) = speech::next_clause(
            "append agenda and type notes to Body then click Save",
            &mail,
        );
        assert_eq!(tail, "click Save");
        assert_eq!(
            SpeechResolver::default().resolve(clause, &mail),
            propose(
                &body,
                Operation::AppendSpoken("agenda and type notes".into())
            )
        );
    }

    #[test]
    fn spoken_append_clarification_preserves_spacing_and_literal_quotes() {
        let drafts = Snapshot {
            version: 1,
            quality: TreeQuality::Usable,
            elements: ["Work notes", "Personal notes"]
                .into_iter()
                .enumerate()
                .map(|(id, name)| Element {
                    reference: ElementRef {
                        snapshot: 1,
                        id: id as u64,
                    },
                    role: Role::Edit,
                    name: name.into(),
                })
                .collect(),
        };
        for (command, operation) in [
            (
                "append follow-up to notes",
                Operation::AppendSpoken("follow-up".into()),
            ),
            (
                "append \"follow-up\" to notes",
                Operation::Append("follow-up".into()),
            ),
        ] {
            assert_eq!(
                SpeechResolver::default().resolve(command, &drafts),
                Resolution::Ambiguous
            );
            assert_eq!(
                resolve_clarification(command, "Personal notes", &drafts, true),
                Some(propose(&drafts.elements[1], operation))
            );
        }
    }

    #[test]
    fn spoken_ty_requires_an_explicit_unambiguous_edit_target() {
        let subject = Element {
            reference: ElementRef { snapshot: 1, id: 0 },
            role: Role::Edit,
            name: "Subject".into(),
        };
        let mut mail = Snapshot {
            version: 1,
            quality: TreeQuality::Usable,
            elements: vec![subject.clone()],
        };
        let transcript = "ty project recap into subject";
        let voice = SpeechResolver::default();
        assert_eq!(
            voice.resolve(transcript, &mail),
            propose(&subject, Operation::SetValue("project recap".into()))
        );
        assert_eq!(
            voice.resolve("ty please review into subject", &mail),
            propose(&subject, Operation::SetValue("please review".into()))
        );
        assert_eq!(Grammar.resolve(transcript, &mail), Resolution::Unmatched);
        for unmatched in ["ty project recap", "ty project recap into send"] {
            assert_eq!(voice.resolve(unmatched, &mail), Resolution::Unmatched);
        }
        mail.elements.push(Element {
            reference: ElementRef { snapshot: 1, id: 1 },
            ..subject
        });
        assert_eq!(voice.resolve(transcript, &mail), Resolution::Ambiguous);
    }
}
