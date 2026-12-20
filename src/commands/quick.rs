//! Commands that run with no model and no window to read: "open X", "switch to X" and
//! "again". A caller runs them itself; [`crate::actions::open`] resolves the target.

use super::speech;
use crate::uia::contract::{Snapshot, TreeQuality};

/// A command the fast path runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Quick<'a> {
    /// Open an app, folder, path, link or mail draft.
    Open(&'a str),
    /// Bring an open window forward.
    Switch(&'a str),
    /// Run the last command again.
    Again,
}

const OPEN: &[&str] = &["open ", "launch ", "start "];
const SWITCH: &[&str] = &["switch to ", "go to "];
const AGAIN: &[&str] = &[
    "again",
    "do that again",
    "do it again",
    "repeat that",
    "once more",
];

fn strip_prefix_ignoring_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|start| start.eq_ignore_ascii_case(prefix))
        .map(|_| &text[prefix.len()..])
}

/// A link, mail draft, drive path or quoted name, kept byte for byte: a link may be
/// followed only by "please", and a path or quoted name is taken whole.
fn literal(rest: &str) -> Option<&str> {
    let lower = rest.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("mailto:") {
        return match rest.split_once(char::is_whitespace) {
            None => Some(rest),
            Some((link, after)) if after.trim().eq_ignore_ascii_case("please") => Some(link),
            Some(_) => None,
        };
    }
    let bytes = rest.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let quoted = rest.len() >= 2 && rest.starts_with('"') && rest.ends_with('"');
    (drive || quoted).then_some(rest)
}

/// The quick command `text` is, if it is one: a single clause, so "open Word and type
/// hi" is left to the planner. A link, mail draft, path or quoted name after "open" is
/// one target however many commas or "and"s it holds, and is kept exactly as written.
pub fn parse(text: &str) -> Option<Quick<'_>> {
    parse_with(text, &|_| false)
}

/// [`parse`], where `names_window` tells whether a whole name is an open window's title:
/// "switch to" such a title, or to a quoted one, is one target however many commas or
/// "and"s it holds.
pub fn parse_with<'a>(text: &'a str, names_window: &dyn Fn(&str) -> bool) -> Option<Quick<'a>> {
    let raw = text.trim();
    let raw = strip_prefix_ignoring_case(raw, "please ").map_or(raw, str::trim_start);
    if let Some(literal) = OPEN
        .iter()
        .find_map(|verb| strip_prefix_ignoring_case(raw, verb))
        .and_then(|rest| literal(rest.trim()))
    {
        return Some(Quick::Open(literal));
    }
    // A whole open window's title, punctuation and all, before anything is stripped.
    if let Some(rest) = SWITCH
        .iter()
        .find_map(|verb| strip_prefix_ignoring_case(raw, verb))
        .map(str::trim)
        .filter(|rest| !rest.is_empty() && names_window(rest))
    {
        return Some(Quick::Switch(rest));
    }
    let mut text = raw.trim_end_matches(['.', '!', '?']).trim();
    if let Some(start) = text.len().checked_sub(" please".len())
        && text
            .get(start..)
            .is_some_and(|end| end.eq_ignore_ascii_case(" please"))
    {
        text = text[..start].trim_end_matches(',').trim();
    }
    if AGAIN.iter().any(|again| text.eq_ignore_ascii_case(again)) {
        return Some(Quick::Again);
    }
    if let Some(rest) = SWITCH
        .iter()
        .find_map(|verb| strip_prefix_ignoring_case(text, verb))
        .map(str::trim)
    {
        let quoted = rest.len() >= 2 && rest.starts_with('"') && rest.ends_with('"');
        if quoted && !rest[1..rest.len() - 1].trim().is_empty() {
            return Some(Quick::Switch(rest[1..rest.len() - 1].trim()));
        }
        if !rest.is_empty() && names_window(rest) {
            return Some(Quick::Switch(rest));
        }
    }
    let named = |verbs: &[&str]| {
        verbs
            .iter()
            .find_map(|verb| strip_prefix_ignoring_case(text, verb))
            .map(str::trim)
            .filter(|rest| {
                let lower = rest.to_lowercase();
                !rest.is_empty()
                    && !rest.contains([',', ';'])
                    && ![" and ", " then "]
                        .iter()
                        .any(|joint| lower.contains(joint))
            })
    };
    named(SWITCH)
        .map(Quick::Switch)
        .or_else(|| named(OPEN).map(Quick::Open))
}

/// The quick command `text` starts with, and the rest of the command after it, for a
/// chain such as "open Word and type hi": [`parse_with`] reads the first clause, and
/// the rest can run in the window the open or switch ends in. None for one clause, or
/// when no quick command starts it.
pub fn parse_chain<'a>(
    text: &'a str,
    names_window: &dyn Fn(&str) -> bool,
) -> Option<(Quick<'a>, &'a str)> {
    // The instruction loop's own splitter, so a quoted name holding "and" and a menu
    // gesture stay whole. No window is read here: a name is checked when the open
    // resolves, and a name nothing opens falls back to the grammar as before.
    let unread = Snapshot {
        version: 0,
        quality: TreeQuality::Usable,
        elements: Vec::new(),
    };
    let (head, rest) = speech::next_clause(text, &unread);
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    Some((parse_with(head, names_window)?, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_switch_and_again_are_read_as_people_say_them() {
        for (text, quick) in [
            ("open Spotify", Some(Quick::Open("Spotify"))),
            ("Open Word.", Some(Quick::Open("Word"))),
            (
                "please launch the Calculator",
                Some(Quick::Open("the Calculator")),
            ),
            ("start Excel please", Some(Quick::Open("Excel"))),
            (
                "open my Downloads folder",
                Some(Quick::Open("my Downloads folder")),
            ),
            (
                r"open C:\Users\me\report.docx",
                Some(Quick::Open(r"C:\Users\me\report.docx")),
            ),
            (
                "open https://example.com",
                Some(Quick::Open("https://example.com")),
            ),
            ("switch to Excel", Some(Quick::Switch("Excel"))),
            (
                "switch to The Budget - Excel",
                Some(Quick::Switch("The Budget - Excel")),
            ),
            ("again", Some(Quick::Again)),
            ("Do that again!", Some(Quick::Again)),
            ("once more", Some(Quick::Again)),
        ] {
            assert_eq!(parse(text), quick, "{text}");
        }
    }

    #[test]
    fn a_link_draft_or_path_is_one_target_kept_exactly_as_written() {
        for (text, target) in [
            (
                "open mailto:ana@example.com?subject=Hi&body=Thanks!",
                "mailto:ana@example.com?subject=Hi&body=Thanks!",
            ),
            (
                "open https://example.com/search?",
                "https://example.com/search?",
            ),
            ("open https://example.org/a,b", "https://example.org/a,b"),
            (
                "open mailto:a@example.com,b@example.com",
                "mailto:a@example.com,b@example.com",
            ),
            (
                r"please open C:\Users\me\Tom and Jerry.mp4",
                r"C:\Users\me\Tom and Jerry.mp4",
            ),
            (
                r"open D:/Notes, drafts and ideas",
                r"D:/Notes, drafts and ideas",
            ),
            (r#"open "Salt, Pepper and Co""#, r#""Salt, Pepper and Co""#),
            ("open https://example.com please", "https://example.com"),
        ] {
            assert_eq!(parse(text), Some(Quick::Open(target)), "{text}");
        }
        assert_eq!(parse("open https://example.com and type hi"), None);
    }

    #[test]
    fn a_window_title_with_and_or_a_comma_is_one_switch_target() {
        let titles = ["Research and Development - Excel", "Salt, Pepper - Word"];
        let open = |name: &str| titles.contains(&name);
        for (text, title) in [
            (
                "switch to Research and Development - Excel",
                "Research and Development - Excel",
            ),
            ("go to Salt, Pepper - Word.", "Salt, Pepper - Word"),
            (
                r#"switch to "Tom and Jerry - Notepad""#,
                "Tom and Jerry - Notepad",
            ),
        ] {
            assert_eq!(
                parse_with(text, &open),
                Some(Quick::Switch(title)),
                "{text}"
            );
        }
        assert_eq!(parse_with("switch to Excel and type hi", &open), None);
        assert_eq!(parse("switch to Research and Development - Excel"), None);
    }

    #[test]
    fn a_window_title_is_checked_whole_with_its_punctuation_first() {
        let titles = ["Review!", "Review", "Done."];
        let open = |name: &str| titles.contains(&name);
        assert_eq!(
            parse_with("switch to Review!", &open),
            Some(Quick::Switch("Review!"))
        );
        assert_eq!(
            parse_with("switch to Review", &open),
            Some(Quick::Switch("Review"))
        );
        assert_eq!(
            parse_with("go to Done.", &open),
            Some(Quick::Switch("Done."))
        );
        assert_eq!(
            parse_with("go to Review.", &open),
            Some(Quick::Switch("Review"))
        );
    }

    #[test]
    fn open_word_and_type_hello_splits_into_the_open_and_the_rest() {
        for (text, head, rest) in [
            (
                "open Word and type hello",
                Quick::Open("Word"),
                "type hello",
            ),
            (
                "Open Word, then type hello",
                Quick::Open("Word"),
                "type hello",
            ),
            (
                r#"open "Salt and Pepper" and type hi"#,
                Quick::Open(r#""Salt and Pepper""#),
                "type hi",
            ),
            (
                "launch Calculator and press 5",
                Quick::Open("Calculator"),
                "press 5",
            ),
        ] {
            assert_eq!(parse_chain(text, &|_| false), Some((head, rest)), "{text}");
        }
        // A title holding "and" is one switch target, so the chain starts after it.
        let titles = ["Research and Development - Excel"];
        assert_eq!(
            parse_chain(
                "switch to Research and Development - Excel and type hi",
                &|name| titles.contains(&name)
            ),
            Some((Quick::Switch("Research and Development - Excel"), "type hi"))
        );
        // One clause is parse's, and no quick command starts a chain.
        assert_eq!(parse_chain("open Word", &|_| false), None);
        assert_eq!(parse_chain("type hello and open Word", &|_| false), None);
    }

    #[test]
    fn a_chain_or_a_bare_verb_is_not_a_quick_command() {
        for text in [
            "open Word and type hello",
            "open Notepad then write milk",
            "open Word, then save",
            "open",
            "go to",
            "click Save",
            "type again",
            "opening hours",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }
}
