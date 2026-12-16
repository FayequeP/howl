use super::{
    BARE_BUTTONS, DetailedResolution, Grammar, INVOKE_VERBS, MatchMode, SENTENCE_END, TYPE_VERBS,
    Targets, contains_words,
    contract::{CommandResolver, Resolution},
    leading_quote, normalize_name, resolve_detailed_in_window, resolve_edit, split_verb,
    strip_target, target_words, unquote,
};
use crate::{
    actions::{
        contract::Operation,
        gesture::{Gesture, MenuSource},
    },
    uia::contract::{Element, Role, Snapshot, TreeQuality},
};

/// Optional local intent/target interpreter. No implementation ships; only tests supply one.
/// Return one exact grammar command, or abstain. The suggestion cannot dispatch
/// actions and is re-resolved against the current snapshot by trusted grammar.
pub trait LocalSpeechFallback {
    fn suggest_command(&self, clause: &str, snapshot: &Snapshot) -> Option<String>;
}

/// Resolve one spoken clause. No model or network access is used by default.
#[derive(Default)]
pub struct SpeechResolver<'a> {
    fallback: Option<&'a dyn LocalSpeechFallback>,
    window_title: Option<&'a str>,
}

impl<'a> SpeechResolver<'a> {
    pub fn with_fallback(fallback: &'a dyn LocalSpeechFallback) -> Self {
        Self {
            fallback: Some(fallback),
            window_title: None,
        }
    }

    /// Supply the active window title so spoken edits targeting the app name
    /// (for example `"type hello world inside the notepad"` on `"Untitled - Notepad"`)
    /// resolve when the window exposes a single edit control.
    pub fn with_window_title(mut self, title: &'a str) -> Self {
        let title = title.trim();
        self.window_title = (!title.is_empty()).then_some(title);
        self
    }
}

impl CommandResolver for SpeechResolver<'_> {
    fn resolve(&self, clause: &str, snapshot: &Snapshot) -> Resolution {
        let mut resolution = self.resolve_clause(clause, snapshot);
        let literal = spoken_verb(clean_start(clause))
            .is_some_and(|(verb, rest)| verb == "append" && leading_quote(rest).is_some());
        if !literal
            && let Resolution::Action(proposal) = &mut resolution
            && let Operation::Append(text) = &mut proposal.action.operation
        {
            proposal.action.operation = Operation::AppendSpoken(std::mem::take(text));
        }
        resolution
    }
}

impl SpeechResolver<'_> {
    fn resolve_clause(&self, clause: &str, snapshot: &Snapshot) -> Resolution {
        if snapshot.quality == TreeQuality::Unavailable {
            return Resolution::Unmatched;
        }
        let detailed = resolve_spoken_detailed_in_window(clause, snapshot, self.window_title);
        if !matches!(detailed, DetailedResolution::Unmatched) {
            return detailed.into_resolution();
        }
        let clause = clean_start(clause);
        self.fallback
            .and_then(|fallback| fallback.suggest_command(clause, snapshot))
            .map_or(Resolution::Unmatched, |suggestion| {
                Grammar.resolve(&suggestion, snapshot)
            })
    }
}

pub(super) fn resolve_spoken_detailed<'s>(
    clause: &str,
    snapshot: &'s Snapshot,
) -> DetailedResolution<'s> {
    resolve_spoken_detailed_in_window(clause, snapshot, None)
}

fn resolve_spoken_detailed_in_window<'s>(
    clause: &str,
    snapshot: &'s Snapshot,
    window_title: Option<&'s str>,
) -> DetailedResolution<'s> {
    if snapshot.quality == TreeQuality::Unavailable {
        return DetailedResolution::Unmatched;
    }
    let clause = clean_start(clause);
    let Some((verb, rest)) = spoken_verb(clause) else {
        return DetailedResolution::Unmatched;
    };
    if verb == "ty" {
        return resolve_edit(
            Targets {
                snapshot,
                mode: MatchMode::Exact,
                window_title,
            },
            rest,
            &[" inside ", " into ", " in "],
            Operation::SetValue,
            false,
        );
    }
    if verb == "append" {
        let operation = if leading_quote(rest).is_some() {
            Operation::Append
        } else {
            Operation::AppendSpoken
        };
        return resolve_edit(
            Targets {
                snapshot,
                mode: MatchMode::Fuzzy,
                window_title,
            },
            rest,
            &[" to ", " into ", " inside "],
            operation,
            true,
        );
    }
    let rest = if is_payload(&verb) {
        rest
    } else {
        let exact = resolve_detailed_in_window(
            &format!("{verb} {rest}"),
            snapshot,
            MatchMode::Partial,
            window_title,
        );
        if !matches!(exact, DetailedResolution::Unmatched) {
            return exact;
        }
        trim_politeness(rest)
    };
    let command = format!("{verb} {rest}");
    let matched = if verb == "search" && !rest.is_empty() {
        Targets {
            snapshot,
            mode: MatchMode::Partial,
            window_title,
        }
        .pick_detailed("Search", &[Role::Edit], |_| {
            Operation::SetValue(unquote(rest).into())
        })
    } else {
        resolve_detailed_in_window(&command, snapshot, MatchMode::Partial, window_title)
    };
    if !matches!(matched, DetailedResolution::Unmatched) {
        return matched;
    }
    if verb != "search" || rest.is_empty() {
        let fuzzy = resolve_detailed_in_window(&command, snapshot, MatchMode::Fuzzy, window_title);
        if !matches!(fuzzy, DetailedResolution::Unmatched) {
            return fuzzy;
        }
    }
    DetailedResolution::Unmatched
}

pub(super) fn clean_start(mut clause: &str) -> &str {
    loop {
        clause = clause.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        let Some((word, rest)) = split_verb(clause) else {
            return clause;
        };
        match word.trim_end_matches(',').to_ascii_lowercase().as_str() {
            "uh" | "um" | "erm" | "hey" | "okay" | "howl" | "please" => clause = rest,
            "can" | "could" | "would" | "will" => {
                let Some((you, tail)) = split_verb(rest) else {
                    return clause;
                };
                if !you.eq_ignore_ascii_case("you") {
                    return clause;
                }
                clause = tail;
            }
            _ => return clause,
        }
    }
}

pub(super) fn trim_politeness(rest: &str) -> &str {
    let body = rest.trim_end_matches(['.', '!', '?']).trim_end();
    for suffix in ["please", "for me", "thanks", "thank you"] {
        if let Some((head, tail)) = body.split_at_checked(body.len().saturating_sub(suffix.len()))
            && tail.eq_ignore_ascii_case(suffix)
            && (head.is_empty() || head.ends_with(char::is_whitespace))
        {
            return head.trim_end().trim_end_matches(',').trim_end();
        }
    }
    rest
}

fn spoken_verb(clause: &str) -> Option<(String, &str)> {
    let (verb, rest) = split_verb(clause.trim_end())?;
    let verb = verb.to_ascii_lowercase();
    if verb == "search" && trim_politeness(rest).is_empty() {
        return Some((verb, ""));
    }
    if verb == "look"
        && let Some((up, tail)) = split_verb(rest)
        && up.eq_ignore_ascii_case("up")
    {
        return Some(("search".into(), tail));
    }
    let verb = match verb.as_str() {
        "launch" | "start" => "open",
        "google" => "search",
        "press" | "tap" | "hit" => "click",
        _ => &verb,
    };
    Some((verb.to_owned(), rest))
}

/// Whether `transcript` dictates free text (typing, setting or searching for a value)
/// rather than naming something on screen.
pub fn is_dictation(transcript: &str) -> bool {
    spoken_verb(clean_start(transcript.trim())).is_some_and(|(verb, rest)| {
        is_payload(&verb) && !trim_politeness(before_then(rest)).is_empty()
    })
}

fn before_then(rest: &str) -> &str {
    let mut end = rest.len();
    let mut offset = 0;
    for word in rest.split_inclusive(char::is_whitespace) {
        if word.trim().trim_matches(',').eq_ignore_ascii_case("then") {
            end = offset;
            break;
        }
        offset += word.len();
    }
    let head = rest[..end].trim_end().trim_end_matches(',');
    match head.len().checked_sub(3) {
        Some(cut)
            if head.is_char_boundary(cut)
                && head[cut..].eq_ignore_ascii_case("and")
                && (cut == 0 || head[..cut].ends_with([' ', ','])) =>
        {
            head[..cut].trim_end().trim_end_matches(',')
        }
        _ => head,
    }
}

fn is_payload(verb: &str) -> bool {
    TYPE_VERBS.contains(&verb) || matches!(verb, "ty" | "append" | "set" | "search")
}

fn is_explorer_verb(verb: &str) -> bool {
    matches!(verb, "create" | "rename" | "move")
}

/// Select the next clause from the current snapshot, without splitting an
/// exact target name at a bare "and" or looking inside quotes.
/// A bare "and" in dictation or a search query remains literal; say "then"
/// or "and then" to follow those clauses with another command.
pub fn next_clause<'a>(transcript: &'a str, snapshot: &Snapshot) -> (&'a str, &'a str) {
    split_clause(transcript, snapshot, false)
}

pub(crate) fn next_desktop_clause<'a>(
    transcript: &'a str,
    snapshot: &Snapshot,
) -> (&'a str, &'a str) {
    split_clause(transcript, snapshot, true)
}

/// The first clause and the rest. "right-click X and choose Y" stays one clause: it is
/// one gesture, and split in two, "choose Y" would click a window control named Y.
fn split_clause<'a>(
    transcript: &'a str,
    snapshot: &Snapshot,
    explorer: bool,
) -> (&'a str, &'a str) {
    let transcript = transcript.trim();
    let (clause, tail) = split_words(transcript, snapshot, explorer);
    let opens_menu = starts_open(clause);
    if tail.is_empty() || !(starts_right_click(clause) || opens_menu) {
        return (clause, tail);
    }
    let (next, rest) = split_words(tail, snapshot, explorer);
    if !starts_choice(next) {
        return (clause, tail);
    }
    let end = transcript.len() - tail.len()
        + (next.as_ptr() as usize - tail.as_ptr() as usize)
        + next.len();
    let Some(whole) = transcript.get(..end) else {
        return (clause, tail);
    };
    match super::gestures::resolve_gesture(whole, snapshot) {
        super::gestures::GestureResolution::Gesture(proposal)
            if matches!(
                proposal.gesture,
                Gesture::Choose {
                    menu: MenuSource::ContextOf(_),
                    ..
                }
            ) || (opens_menu && matches!(proposal.gesture, Gesture::Choose { .. })) =>
        {
            (whole, rest)
        }
        // The gesture wording matched the whole instruction more than one way: it stops
        // there with the question rather than being split into a click on a control.
        super::gestures::GestureResolution::Ambiguous(_) => (whole, rest),
        _ => (clause, tail),
    }
}

fn starts_right_click(clause: &str) -> bool {
    let lower = super::trim_command(clause).to_ascii_lowercase();
    ["right-click ", "right click ", "rightclick "]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

fn starts_open(clause: &str) -> bool {
    super::trim_command(clause)
        .to_ascii_lowercase()
        .starts_with("open ")
}

fn starts_choice(clause: &str) -> bool {
    let lower = super::trim_command(clause).to_ascii_lowercase();
    ["choose ", "select ", "pick "]
        .iter()
        .any(|verb| lower.starts_with(verb))
}

fn split_words<'a>(transcript: &'a str, snapshot: &Snapshot, explorer: bool) -> (&'a str, &'a str) {
    let transcript = transcript.trim();
    let payload = spoken_verb(clean_start(transcript))
        .is_some_and(|(verb, _)| is_payload(&verb) || (explorer && is_explorer_verb(&verb)));
    let mut split = None;
    let mut quote = None;
    let mut start = true;
    for (index, ch) in transcript.char_indices() {
        let at_start = start;
        start = ch.is_whitespace();
        if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            }
            continue;
        }
        if !at_start || start {
            continue;
        }
        if matches!(ch, '"' | '\'') {
            quote = Some(ch);
            continue;
        }
        if index == 0 {
            continue;
        }
        let Some((word, tail)) = split_verb(&transcript[index..]) else {
            continue;
        };
        let Some((explicit, tail)) = conjunction(word, tail) else {
            continue;
        };
        if (!payload || explicit) && starts_command(tail, explorer) {
            let clause = transcript[..index].trim_end_matches([',', ' ']);
            if split.is_none() || exact_target(clause, snapshot) {
                split = Some((clause, tail));
            }
            if explicit {
                return split.unwrap_or((clause, tail));
            }
        }
    }
    if let Some(split) = split
        && !exact_target(transcript, snapshot)
    {
        return split;
    }
    (transcript, "")
}

fn exact_target(clause: &str, snapshot: &Snapshot) -> bool {
    spoken_verb(clean_start(clause)).is_some_and(|(verb, rest)| {
        !is_payload(&verb)
            && [rest, trim_politeness(rest)].iter().any(|rest| {
                super::resolve_exact(&format!("{verb} {rest}"), snapshot) != Resolution::Unmatched
            })
    })
}

fn conjunction<'a>(word: &str, tail: &'a str) -> Option<(bool, &'a str)> {
    let word = word.trim_end_matches(',');
    if word.eq_ignore_ascii_case("then") {
        Some((true, tail))
    } else if word.eq_ignore_ascii_case("and") {
        Some(match split_verb(tail) {
            Some((then, tail)) if then.trim_end_matches(',').eq_ignore_ascii_case("then") => {
                (true, tail)
            }
            _ => (false, tail),
        })
    } else {
        None
    }
}

/// Whether `clause` is worded as a grammar command: it starts with one of the
/// grammar's verbs or a bare button word. Says nothing about what is on screen.
pub fn is_command_wording(clause: &str) -> bool {
    starts_command(clause, false)
}

fn starts_command(mut tail: &str, explorer: bool) -> bool {
    while let Some((verb, rest)) = spoken_verb(clean_start(tail)) {
        if explorer && is_explorer_verb(&verb) {
            return true;
        }
        if !rest.is_empty()
            && (INVOKE_VERBS.contains(&verb.as_str())
                || is_payload(&verb)
                || matches!(verb.as_str(), "clear" | "scroll" | "toggle" | "select"))
        {
            return true;
        }
        if !BARE_BUTTONS.contains(&verb.as_str()) {
            return false;
        }
        if trim_politeness(rest).is_empty() {
            return true;
        }
        let Some((explicit, next)) = bare_continuation(rest) else {
            return false;
        };
        if explicit {
            return true;
        }
        tail = next;
    }
    false
}

fn bare_continuation(rest: &str) -> Option<(bool, &str)> {
    std::iter::once(0)
        .chain(
            rest.match_indices(char::is_whitespace)
                .map(|(index, _)| index),
        )
        .find_map(|index| {
            let (before, after) = rest.split_at(index);
            if !trim_politeness(before.trim_end()).is_empty() {
                return None;
            }
            let (word, tail) = split_verb(after.trim_start())?;
            conjunction(word, tail).filter(|(_, tail)| !tail.is_empty())
        })
}

pub(super) fn number_words(count: &str) -> Option<i32> {
    const SMALL: &[&str] = &[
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
    ];
    const TENS: &[&str] = &[
        "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    let position = |words: &[&str], word: &str| {
        words
            .iter()
            .position(|item| *item == word)
            .map(|i| i as i32)
    };
    let parts: Vec<_> = count
        .split(|c: char| c == '-' || c.is_whitespace())
        .collect();
    match parts.as_slice() {
        [first, second] => Some(position(TENS, first)? * 10 + position(&SMALL[1..10], second)? + 1),
        [first] if !first.is_empty() => {
            position(SMALL, first).or_else(|| position(TENS, first).map(|n| n * 10))
        }
        _ => None,
    }
}

pub(super) fn fuzzy_targets<'a>(
    snapshot: &'a Snapshot,
    targets: &[String],
    roles: &[Role],
) -> Result<&'a Element, Vec<&'a Element>> {
    let targets: Vec<_> = targets.iter().map(|target| target_words(target)).collect();
    let mut best_score = None;
    let mut best_elements = Vec::new();
    for element in snapshot.elements.iter().filter(|e| roles.contains(&e.role)) {
        let name = normalize_name(&element.name);
        let name = target_words(&name);
        let Some(score) = targets
            .iter()
            .filter_map(|target| distance(target, &name))
            .min()
        else {
            continue;
        };
        match best_score {
            Some(previous) if score > previous => {}
            Some(previous) if score == previous => best_elements.push(element),
            _ => {
                best_score = Some(score);
                best_elements.clear();
                best_elements.push(element);
            }
        }
    }
    match best_elements.as_slice() {
        [only] => Ok(only),
        [] => Err(Vec::new()),
        _ => Err(best_elements),
    }
}

fn distance(target: &[&str], name: &[&str]) -> Option<u8> {
    if target.is_empty() || name.is_empty() {
        return None;
    }
    if target.len() == name.len() {
        let mut differences = target.iter().zip(name).filter(|(a, b)| a != b);
        match (differences.next(), differences.next()) {
            (None, _) => return Some(0),
            (Some((a, b)), None) if close_word(a, b) => return Some(1),
            _ => {}
        }
    }
    close_spoken_phrase(target, name).then_some(2)
}

/// Match compound/split and voiced/unvoiced ASR confusions such as
/// `"not bad"` <-> `"notepad"` or `"text box"` <-> `"textbox"`.
fn close_spoken_phrase(spoken: &[&str], candidate: &[&str]) -> bool {
    if spoken.is_empty() || candidate.is_empty() {
        return false;
    }
    let Some(a) = phonetic_key(spoken) else {
        return false;
    };
    let Some(b) = phonetic_key(candidate) else {
        return false;
    };
    if a.len() < 5 || b.len() < 5 || a.as_bytes()[0] != b.as_bytes()[0] {
        return false;
    }
    a == b || within_one_edit(&a, &b)
}

fn phonetic_key(words: &[&str]) -> Option<String> {
    let mut out = String::new();
    for word in words {
        if word.is_empty() || !word.bytes().all(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        for byte in word.bytes() {
            let folded = match byte.to_ascii_lowercase() {
                b'b' => b'p',
                b'd' => b't',
                b'g' => b'k',
                b'v' => b'f',
                b'z' => b's',
                other => other,
            };
            if out.as_bytes().last() != Some(&folded) {
                out.push(folded as char);
            }
        }
    }
    Some(out)
}

fn within_one_edit(a: &str, b: &str) -> bool {
    let (a, b) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if b.len() - a.len() > 1 {
        return false;
    }
    let prefix = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a.as_bytes()[prefix..], &b.as_bytes()[prefix..]);
    if a.is_empty() {
        return b.len() <= 1;
    }
    if a.len() < b.len() {
        return a == &b[1..];
    }
    a[1..] == b[1..] || a.len() >= 2 && a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..]
}

pub(super) fn matches_window_title(field: &str, window_title: &str, mode: MatchMode) -> bool {
    let field = field.trim().trim_end_matches(SENTENCE_END);
    let field = if mode == MatchMode::Fuzzy {
        trim_politeness(field)
    } else {
        field
    };
    let mut candidates = vec![normalize_name(unquote(field))];
    let stripped = normalize_name(strip_target(field));
    if !candidates.contains(&stripped) {
        candidates.push(stripped);
    }
    let title = normalize_name(window_title);
    let title_words = target_words(&title);
    if title_words.is_empty() {
        return false;
    }
    for candidate in candidates.iter().filter(|c| !c.is_empty()) {
        if *candidate == title {
            return true;
        }
        let needle = target_words(candidate);
        if needle.is_empty() {
            continue;
        }
        if mode != MatchMode::Exact && contains_words(&title_words, &needle) {
            return true;
        }
        if mode == MatchMode::Fuzzy {
            for len in 1..=title_words.len().min(3) {
                if title_words
                    .windows(len)
                    .any(|window| distance(&needle, window).is_some())
                {
                    return true;
                }
            }
        }
    }
    false
}

fn close_word(a: &str, b: &str) -> bool {
    if !a.bytes().chain(b.bytes()).all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    let (a, b) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if a.len() < 5 || b.len() - a.len() > 1 {
        return false;
    }
    let prefix = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a.as_bytes()[prefix..], &b.as_bytes()[prefix..]);
    if a.len() < b.len() {
        return a == &b[1..];
    }
    a[1..] == b[1..] || a.len() >= 2 && a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..]
}

#[cfg(test)]
mod explorer_clause_tests {
    use super::*;

    fn desktop_clauses(mut transcript: &str) -> Vec<&str> {
        let snapshot = Snapshot {
            version: 1,
            quality: TreeQuality::Partial,
            elements: vec![],
        };
        let mut clauses = Vec::new();
        while !transcript.is_empty() {
            let (clause, tail) = next_desktop_clause(transcript, &snapshot);
            clauses.push(clause);
            transcript = tail;
        }
        clauses
    }

    #[test]
    fn explorer_chain_preserves_then_inside_a_source_name() {
        assert_eq!(
            desktop_clauses(
                "create folder Receipts then rename Notes then Draft to Final then move Final to Receipts"
            ),
            [
                "create folder Receipts",
                "rename Notes then Draft to Final",
                "move Final to Receipts"
            ]
        );
    }

    #[test]
    fn explorer_chain_keeps_an_incomplete_move_out_of_the_rename() {
        let clauses = desktop_clauses("rename Notes to Final then move Final");
        assert_eq!(clauses, ["rename Notes to Final", "move Final"]);
        assert!(super::super::explorer::parse_spoken(clauses[1]).is_none());
    }

    #[test]
    fn explorer_chain_recognizes_a_bare_command_before_an_explorer_command() {
        assert_eq!(
            desktop_clauses("click Save then back and create folder Receipts"),
            ["click Save", "back", "create folder Receipts"]
        );
    }
}
