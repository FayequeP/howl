//! Whether the user asked to close the window, or for a save or a close and nothing more,
//! read from their own words.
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
/// What an order may begin with when it takes the place of the one before.
const CORRECTS: &[&str] = &["no, ", "actually, ", "sorry, ", "wait, "];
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
    let verb = close_order(&plain(latest), program).map(|(_, verb)| verb);
    match closer {
        Closer::Window => verb.is_some(),
        Closer::Program => matches!(verb, Some("exit" | "quit")),
        Closer::All => false,
    }
}

/// A message that orders a save, a close or both, and nothing else.
pub(super) struct Order {
    /// The file to save to, in lower case, or `None` within for a save that names none.
    pub(super) save: Option<Option<String>>,
    pub(super) close: bool,
    /// Whether it says that it takes the place of the order before.
    pub(super) corrects: bool,
}

impl Order {
    /// What `line` orders, when it is one of the forms known here with only single spaces
    /// and no other whitespace. `program` is as in [`ordered`].
    pub(super) fn exact(line: &str, program: Option<&str>) -> Option<Self> {
        // Folding the spaces of a path would name another file.
        if line.contains("  ") || line.contains(|c: char| c.is_whitespace() && c != ' ') {
            return None;
        }
        Self::read(&plain(line), program)
    }

    /// What `line` orders, when it is one of the forms known here after folding its spaces.
    /// `program` is as in [`ordered`].
    pub(super) fn folded(line: &str, program: Option<&str>) -> Option<Self> {
        Self::read(&plain(line), program)
    }

    /// What `line`, as [`plain`] writes it, orders.
    fn read(line: &str, program: Option<&str>) -> Option<Self> {
        let corrected = CORRECTS.iter().find_map(|word| line.strip_prefix(word));
        let (text, corrects) = corrected.map_or((line, false), |text| (text, true));
        let (text, corrects) = text
            .strip_suffix(" instead")
            .map_or((text, corrects), |text| (text, true));
        let save_only = || {
            let forms = OPENERS
                .iter()
                .flat_map(|opener| TAILS.iter().map(move |tail| (opener, tail)));
            forms.into_iter().find_map(|(opener, tail)| {
                let order = text.strip_prefix(opener)?.strip_suffix(tail)?;
                saves(order.strip_prefix("save")?)
            })
        };
        let (save, close) = match close_order(text, program) {
            Some((save, _)) => (save, true),
            None => (Some(save_only()?), false),
        };
        Some(Self {
            save: save.map(|path| path.map(|path| path.trim_matches(QUOTES).to_owned())),
            close,
            corrects,
        })
    }
}

const QUOTES: [char; 3] = ['"', '“', '”'];

/// `line` as the forms here are written.
fn plain(line: &str) -> String {
    let text = line.to_lowercase();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.strip_suffix('.').unwrap_or(&text).to_owned()
}

/// The verb of `text`, an order to close, and what [`saves`] says of the save before it.
fn close_order<'a>(
    text: &'a str,
    program: Option<&str>,
) -> Option<(Option<Option<&'a str>>, &'static str)> {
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
    OPENERS.iter().find_map(|opener| {
        let order = text.strip_prefix(opener)?;
        let alone = close(order, false).map(|verb| (None, verb));
        alone.or_else(|| {
            let (save, order) = order.strip_prefix("save")?.rsplit_once(" and ")?;
            let save = saves(save)?;
            let verb = close(order.strip_prefix("then ").unwrap_or(order), true)?;
            Some((Some(save), verb))
        })
    })
}

/// The file `rest`, the words after "save", names, if any, when they say what to save, where
/// to, and nothing else.
fn saves(rest: &str) -> Option<Option<&str>> {
    let (what, path) = match rest.split_once(" as ").or_else(|| rest.split_once(" to ")) {
        Some((what, path)) => (what, Some(path)),
        None => (rest, None),
    };
    let named = [" the ", " my ", " this "]
        .iter()
        .find_map(|the| what.strip_prefix(the))
        .is_some_and(|thing| matches!(thing, "note" | "document" | "file"));
    ((named || matches!(what, "" | " it" | " this")) && path.is_none_or(is_file)).then_some(path)
}

/// Whether `path` can only be a file: words in quotes, or one name or full path that ends
/// in the only extension it has. "Open", in "save it as open and close", may be the start
/// of a longer name.
fn is_file(path: &str) -> bool {
    let quoted = [('"', '"'), ('“', '”')]
        .iter()
        .find_map(|&(open, end)| path.strip_prefix(open)?.strip_suffix(end));
    if let Some(name) = quoted {
        return !name.trim().is_empty() && !name.contains(QUOTES);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exact_order_has_only_single_spaces() {
        for gap in ["  ", "\t", "\n", "\r\n", "\u{a0}"] {
            for line in [
                format!("save{gap}this to C:\\plans\\budget.txt"),
                format!("save this{gap}to C:\\plans\\budget.txt"),
                format!("save this to C:\\plans\\a{gap}b.txt"),
                format!("save this to \"C:\\plans\\a{gap}b.txt\""),
                format!("close{gap}it"),
                format!("{gap}close it"),
                format!("close it{gap}"),
            ] {
                assert!(Order::exact(&line, None).is_none(), "{line:?}");
            }
        }
        for line in [
            "save this to C:\\plans\\budget.txt",
            "save this to \"C:\\plans\\a b.txt\"",
            "close it",
            " close it ",
        ] {
            assert!(Order::exact(line, None).is_some(), "{line:?}");
        }
    }

    const MAIN_OPENERS: &[&str] = &["", "please ", "can you ", "could you ", "yes, "];
    const MAIN_TAILS: &[&str] = &["", " please", " now"];

    fn main_ordered(latest: &str, closer: Closer, program: Option<&str>) -> bool {
        let text = latest.to_lowercase();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = text.strip_suffix('.').unwrap_or(&text);
        let program = program.and_then(one_app);
        let close = |order: &str, saved: bool| {
            let order = MAIN_TAILS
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
        let verb = MAIN_OPENERS.iter().find_map(|opener| {
            let order = text.strip_prefix(opener)?;
            close(order, false).or_else(|| {
                let (save, order) = order.strip_prefix("save")?.rsplit_once(" and ")?;
                main_saves(save)
                    .then(|| close(order.strip_prefix("then ").unwrap_or(order), true))?
            })
        });
        match closer {
            Closer::Window => verb.is_some(),
            Closer::Program => matches!(verb, Some("exit" | "quit")),
            Closer::All => false,
        }
    }

    fn main_saves(rest: &str) -> bool {
        let (what, path) = match rest.split_once(" as ").or_else(|| rest.split_once(" to ")) {
            Some((what, path)) => (what, Some(path)),
            None => (rest, None),
        };
        let named = [" the ", " my ", " this "]
            .iter()
            .find_map(|the| what.strip_prefix(the))
            .is_some_and(|thing| matches!(thing, "note" | "document" | "file"));
        (named || matches!(what, "" | " it" | " this")) && path.is_none_or(main_is_file)
    }

    fn main_is_file(path: &str) -> bool {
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

    #[test]
    fn close_permission_matches_main_for_generated_orders() {
        let mut cases = Vec::new();
        for opener in MAIN_OPENERS {
            for close in [
                "close",
                "close it",
                "close the window",
                "close this",
                "close this window",
                "exit",
                "exit it",
                "exit Editor.exe",
                "exit Notepad.exe",
                "quit",
                "quit Editor.exe",
                "close Editor.exe",
                "close it now",
                "close it please",
            ] {
                for tail in MAIN_TAILS {
                    cases.push(format!("{opener}{close}{tail}"));
                }
            }
        }
        for opener in MAIN_OPENERS {
            for object in [
                "",
                " it",
                " this",
                " the note",
                " my document",
                " this file",
                " the file",
                " budget.txt",
                " the document",
            ] {
                for target in [
                    "",
                    " as budget.txt",
                    " to budget.txt",
                    " to C:\\plans\\budget.txt",
                    " as \"C:\\plans\\a b.txt\"",
                    " to \"C:\\plans\\a  b.txt\"",
                    " as \"C:\\plans\\a as b.txt\"",
                    " to \"C:\\plans\\a as b.txt\"",
                    " as \"C:\\plans\\a\tas\tb.txt\"",
                    " to \"C:\\plans\\a\tas\tb.txt\"",
                    " as \"C:\\plans\\a\u{a0}as\u{a0}b.txt\"",
                    " to \"C:\\plans\\a\u{a0}as\u{a0}b.txt\"",
                    " to \"C:\\plans\\a  b.txt\"",
                    " as \"C:\\plans\\a\nas\nb.txt\"",
                ] {
                    for close in [
                        "close",
                        "close it",
                        "close the window",
                        "close this",
                        "close Editor.exe",
                        "exit",
                        "exit Editor.exe",
                        "quit Notepad.exe",
                        "then close",
                        "then close it",
                        "then exit",
                        "then quit Editor.exe",
                        "close now",
                        "exit Notepad.exe please",
                    ] {
                        for tail in MAIN_TAILS {
                            cases.push(format!("{opener}save{object}{target} and {close}{tail}"));
                        }
                    }
                }
            }
        }
        for text in [
            "close\tit",
            "close  it",
            " close it",
            "close it ",
            "close\u{a0}it",
            "please\tclose it",
            "save\tthis to C:\\plans\\budget.txt and close",
            "save this to C:\\plans\\budget.txt\tand\tclose",
            "save this to C:\\plans\\budget.txt and\tclose",
            "save this to C:\\plans\\budget.txt and close  ",
        ] {
            cases.push(text.into());
        }
        let mut checked = 0;
        let mut mismatches = Vec::new();
        for (closer, closer_name) in [
            (Closer::Window, "window"),
            (Closer::Program, "program"),
            (Closer::All, "all"),
        ] {
            for program in [
                None,
                Some("Editor.exe"),
                Some("notepad.exe"),
                Some("other.exe"),
            ] {
                for latest in &cases {
                    checked += 1;
                    if ordered(latest, closer, program) != main_ordered(latest, closer, program)
                        && mismatches.len() < 5
                    {
                        mismatches.push((latest.clone(), closer_name, program));
                    }
                }
            }
        }
        assert_eq!(checked, cases.len() * 12);
        assert!(checked > 300_000, "{checked}");
        assert!(
            mismatches.is_empty(),
            "{mismatches:?} of {checked} decisions differ from main"
        );
        eprintln!("compared {checked} closing decisions with main");
    }
}
