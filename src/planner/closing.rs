//! Whether the user asked to close a window, read from their own words.
//!
//! Only words this knows make an order: any others may be a text to type, a condition or a
//! correction, so they leave the close to a question.

use super::repeat::{Clause, Said, clauses};
use crate::commands::same_name;

/// What the button or menu item that closes a window is called.
const CLOSERS: &[&str] = &["close", "close window", "exit", "quit"];
const VERBS: &[&str] = &["close", "exit", "quit", "shut"];
/// Other forms, which tell of a close and order none.
const TELLS: &[&str] = &["closes", "closed", "closing", "exiting", "quitting"];
/// Said before an order, and no part of it.
const LEADS: &[&str] = &[
    "please", "now", "also", "just", "ok", "okay", "yes", "no", "can", "could", "would", "will",
    "you", "finally", "and", "then", "go", "ahead", "don't", "dont", "do", "not",
];
/// Said before "you to", which makes an order of what follows.
const WISHES: &[&str] = &["i", "i'd", "want", "need", "would", "like"];
const WORKS: &[&str] = &["click", "press", "hit", "tap", "choose", "select", "use"];
/// Other verbs that order something, and leave a close asked for as it is.
const ORDERS: &[&str] = &[
    "save", "print", "open", "call", "name", "rename", "export", "check", "tick", "show",
];
/// Verbs whose words may go on as text to type, unless those stand in quotes.
const TEXTS: &[&str] = &["type", "write", "add", "enter", "insert", "append", "put"];
/// Words that make something else of an order: "show me how to", "save a note that we".
const TURNS: &[&str] = &[
    "how", "if", "saying", "says", "i", "we", "they", "he", "she",
];
/// All that may stand around an order without changing it: "that's all", "when you're done".
const ASIDES: &[&str] = &[
    "ok", "okay", "yes", "no", "please", "thanks", "thank", "you", "now", "then", "that's", "that",
    "is", "it's", "it", "this", "all", "i'm", "i", "am", "you're", "are", "done", "finished",
    "when", "after", "once", "saving", "saved",
];
/// Words that may take back what was said before them.
const TAKES_BACK: &[&str] = &[
    "no", "not", "never", "don't", "dont", "without", "only", "just", "instead", "later", "until",
    "yet", "first", "for", "again", "more",
];
const REFUSES: &[&str] = &["not", "never", "don't", "dont", "without"];
/// What the user may call the window, and the small words around it.
const WINDOW: &[&str] = &[
    "it",
    "this",
    "that",
    "the",
    "my",
    "window",
    "app",
    "application",
    "program",
    "editor",
    "browser",
    "file",
    "document",
    "note",
    "button",
    "please",
    "now",
    "too",
    "again",
    "without",
    "saving",
];

/// Whether a control called `name` closes the window it is in.
pub(super) fn closes_window(name: &str) -> bool {
    CLOSERS.iter().any(|closer| same_name(name, closer))
}

/// Whether `instructions` ask to close the window titled `window`. The latest words on it
/// decide; `None` when those, or any since, are ones this cannot follow, which only the
/// user can tell.
pub(super) fn asked(instructions: &[String], window: &str) -> Option<bool> {
    let mut stands = true;
    for line in instructions.iter().rev() {
        let line = clauses(line);
        let last = line
            .iter()
            .rposition(|clause| !clause.asks && mentions(clause));
        let since = &line[last.map_or(0, |at| at + 1)..];
        if since
            .iter()
            .any(|clause| says(clause, &["leave", "keep"]) && says(clause, &["open"]))
        {
            return Some(false);
        }
        // "Save it, that's all" said later may leave out the close.
        stands &= since.iter().all(goes_on)
            && (last.is_some() || !since.iter().any(|clause| says(clause, &["all"])));
        let Some(last) = last else { continue };
        let (before, close) = (&line[..last], &line[last]);
        if refuses(close) {
            return Some(false);
        }
        let clear = stands
            && !close.governed
            && !close.or
            && orders_close(close, window)
            && before.iter().all(leads_up)
            && !before
                .last()
                .is_some_and(|named| may_be_named(named, close));
        return clear.then_some(true);
    }
    Some(false)
}

fn says(clause: &Clause, list: &[&str]) -> bool {
    clause.said.iter().any(|part| part.is(list))
}

/// Whether `part` is a verb that closes, or in quotes the name of what does.
fn names_close(part: &Said) -> bool {
    match part {
        Said::Quoted(words) => closes_window(&words.join(" ")),
        part => part.is(VERBS),
    }
}

fn mentions(clause: &Clause) -> bool {
    says(clause, TELLS) || clause.said.iter().any(names_close)
}

/// Whether `clause` says not to close, as "don't forget to close it" does not.
fn refuses(clause: &Clause) -> bool {
    let close = |part: &Said| names_close(part) || part.is(TELLS);
    let mut before = clause.said.iter().take_while(|part| !close(part));
    before.any(|part| part.is(REFUSES)) && !says(clause, &["forget"])
}

/// The words of `clause` from its verb on.
fn order(clause: &Clause) -> &[Said] {
    let said = &clause.said[..];
    let wish = said.iter().take_while(|part| part.is(WISHES)).count();
    let said = match &said[wish..] {
        [you, to, rest @ ..] if wish > 0 && you.is(&["you"]) && to.is(&["to"]) => rest,
        _ => said,
    };
    let leads = said.iter().take_while(|part| part.is(LEADS)).count();
    &said[leads..]
}

/// Whether `clause` orders to close the window titled `window`, or to click what does, and
/// says nothing else.
fn orders_close(clause: &Clause, window: &str) -> bool {
    let mut order = order(clause);
    if let [works, rest @ ..] = order
        && works.is(WORKS)
    {
        let the = usize::from(rest.first().is_some_and(|part| part.is(&["the", "on"])));
        order = &rest[the..];
    } else if !order.first().is_some_and(|verb| verb.is(VERBS)) {
        return false;
    }
    let Some((close, rest)) = order.split_first() else {
        return false;
    };
    let window = window.to_lowercase();
    let title: Vec<&str> = window
        .split_whitespace()
        .map(|word| word.trim_matches('*'))
        .collect();
    // A word of the title names the window only where a name stands: "close Editor", but not
    // "close it tomorrow".
    let mut names = true;
    names_close(close)
        && rest.iter().all(|part| {
            let named = names && part.is(&title);
            names = named || part.is(&["the", "my", "this"]);
            named || part.is(WINDOW)
        })
}

/// Whether `clause`, said before an order to close, leaves it one.
fn leads_up(clause: &Clause) -> bool {
    if clause.asks || clause.said.iter().all(|part| part.is(ASIDES)) {
        return true;
    }
    match order(clause) {
        [verb, rest @ ..] if verb.is(TEXTS) => matches!(rest, [Said::Quoted(_), ..]),
        [verb, rest @ ..] => {
            [ORDERS, WORKS, VERBS].iter().any(|list| verb.is(list))
                && !rest.iter().any(|part| part.is(TURNS))
                && !rest.iter().skip(1).any(|part| part.is(&["that"]))
        }
        [] => false,
    }
}

/// Whether `clause`, said after an order to close, leaves it as it is.
fn goes_on(clause: &Clause) -> bool {
    if clause.asks {
        return !mentions(clause);
    }
    let ordered = [ORDERS, WORKS, TEXTS];
    !clause.or
        && !says(clause, TAKES_BACK)
        && (clause.said.iter().all(|part| part.is(ASIDES))
            || matches!(order(clause), [verb, ..] if ordered.iter().any(|list| verb.is(list))))
}

/// Whether `close` may be the end of a name that `before` gives, as in "save it as open and
/// close".
fn may_be_named(before: &Clause, close: &Clause) -> bool {
    let name = matches!(before.said.last(), Some(Said::Word(word)) if !word.contains('.'));
    let names = ["as", "to", "call", "name", "rename", "called", "named"];
    name && says(before, &names) && order(close).len() == 1
}
