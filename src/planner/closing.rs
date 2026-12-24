//! Whether the user asked to close the window, read from their own words.
//!
//! Only an exact order closes one without a question: the user's latest message must be one
//! of a few fixed forms and nothing else. All other words lead to a question, so nothing
//! here tries to understand them.

use super::notes::one_app;
use crate::commands::{guide::without_shortcut, normalize_name};

/// What a control closes, by its name.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Closer {
    Window,
    /// Exit or Quit, which may close more of the program than this window.
    Program,
    /// Every window, which no order here covers.
    All,
}

/// What the user's words say about a close.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Asked {
    Ordered,
    /// They never spoke of closing, or refused it.
    No,
    /// Only the user can tell.
    Unclear,
}

const OPENERS: &[&str] = &["", "please ", "can you ", "could you ", "yes, "];
const TAILS: &[&str] = &["", " please", " now"];
/// Words that tell of closing, in an order or not.
const MENTIONS: &[&str] = &[
    "close", "closes", "closed", "closing", "exit", "exits", "exiting", "quit", "quits",
    "quitting", "shut", "shuts", "shutting",
];
const REFUSES: &[&str] = &["no", "not", "never", "don't", "dont", "without"];

/// What a control called `name`, with or without its shortcut, closes.
pub(super) fn closer(name: &str) -> Option<Closer> {
    match normalize_name(without_shortcut(name)).as_str() {
        "close" | "close window" => Some(Closer::Window),
        "exit" | "quit" => Some(Closer::Program),
        "close all" | "close all windows" => Some(Closer::All),
        _ => None,
    }
}

/// Whether the user's latest message orders what `closer` does to a window of `program`,
/// the program's own file name.
pub(super) fn ordered(latest: &str, closer: Closer, program: Option<&str>) -> bool {
    let text = latest.to_lowercase();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = text.strip_suffix('.').unwrap_or(&text);
    let program = program.and_then(one_app);
    // The verb of an order to close, and nothing else.
    let close = |order: &str, saved: bool| {
        let order = TAILS
            .iter()
            .rev()
            .find_map(|tail| order.strip_suffix(tail))?;
        let (verb, what) = order.split_once(' ').unwrap_or((order, ""));
        let known = matches!(what, "" | "it" | "the window")
            || !saved && matches!(what, "this" | "this window")
            || program.as_deref() == Some(what);
        let verb = ["close", "exit", "quit"]
            .into_iter()
            .find(|known| *known == verb);
        verb.filter(|_| known)
    };
    let verb = OPENERS.iter().find_map(|opener| {
        let order = text.strip_prefix(opener)?;
        close(order, false).or_else(|| {
            let (save, order) = order.strip_prefix("save")?.rsplit_once(" and ")?;
            saves(save).then(|| close(order.strip_prefix("then ").unwrap_or(order), true))?
        })
    });
    match closer {
        Closer::Window => verb.is_some(),
        Closer::Program => matches!(verb, Some("exit" | "quit")),
        Closer::All => false,
    }
}

/// Whether `rest`, the words after "save", say what to save, where to, and nothing else.
fn saves(rest: &str) -> bool {
    let (what, path) = match rest.split_once(" as ").or_else(|| rest.split_once(" to ")) {
        Some((what, path)) => (what, Some(path)),
        None => (rest, None),
    };
    let named = [" the ", " my ", " this "]
        .iter()
        .find_map(|the| what.strip_prefix(the))
        .is_some_and(|thing| matches!(thing, "note" | "document" | "file"));
    (named || matches!(what, "" | " it" | " this")) && path.is_none_or(is_file)
}

/// Whether `path` can only be a file: words in quotes, or one name or full path that ends
/// in the only extension it has. "Open", in "save it as open and close", may be the start
/// of a longer name.
fn is_file(path: &str) -> bool {
    let quoted = [('"', '"'), ('“', '”')]
        .iter()
        .find_map(|&(open, end)| path.strip_prefix(open)?.strip_suffix(end));
    if let Some(name) = quoted {
        return !name.trim().is_empty() && !name.contains(['"', '“', '”']);
    }
    let extension = |word: &str| {
        word.rsplit_once('.').is_some_and(|(name, kind)| {
            !name.is_empty()
                && kind.chars().all(char::is_alphanumeric)
                && kind.chars().any(char::is_alphabetic)
        })
    };
    let full = path.starts_with(r"\\") || path.get(1..3) == Some(r":\");
    let mut words = path.rsplit(' ');
    let last = words.next().is_some_and(extension);
    let inside = if full { &path[2..] } else { path };
    last && !inside.contains([',', ';', ':', '?', '"', '“', '”'])
        && if full {
            !words.any(extension)
        } else {
            words.next().is_none()
        }
}

/// What `instructions`, none of them an order to do it now, say about closing. An order the
/// user gave earlier no longer stands, so it asks.
pub(super) fn said(instructions: &[String]) -> Asked {
    for line in instructions.iter().rev() {
        let line = line.to_lowercase().replace('’', "'");
        let raw: Vec<&str> = line.split_whitespace().collect();
        let bare = |word: &&str| word.trim_matches(|c: char| !c.is_alphanumeric()).to_owned();
        let words: Vec<String> = raw.iter().map(bare).collect();
        let says = |list: &[&str]| words.iter().rposition(|word| list.contains(&word.as_str()));
        let mention = says(MENTIONS);
        let stays =
            says(&["leave", "keep"]) < says(&["open"]) && says(&["leave", "keep"]).is_some();
        let refused = mention.is_some_and(|at| at > 0 && REFUSES.contains(&raw[at - 1]));
        if refused || stays && mention.is_none() {
            return Asked::No;
        }
        if mention.is_some() {
            return Asked::Unclear;
        }
    }
    Asked::No
}
