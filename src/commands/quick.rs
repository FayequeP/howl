//! Commands that run with no model and no window to read: "open X", "switch to X" and
//! "again". A caller runs them itself; [`crate::actions::open`] resolves the target.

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

/// The quick command `text` is, if it is one: a single clause, so "open Word and type
/// hi" is left to the planner.
pub fn parse(text: &str) -> Option<Quick<'_>> {
    let mut text = text.trim().trim_end_matches(['.', '!', '?']).trim();
    text = strip_prefix_ignoring_case(text, "please ")
        .unwrap_or(text)
        .trim();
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
    let named = |verbs: &[&str]| {
        verbs
            .iter()
            .find_map(|verb| strip_prefix_ignoring_case(text, verb))
            .map(|rest| {
                let rest = rest.trim();
                strip_prefix_ignoring_case(rest, "the ")
                    .unwrap_or(rest)
                    .trim()
            })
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
                Some(Quick::Open("Calculator")),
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
                "Go to the Budget.xlsx - Excel",
                Some(Quick::Switch("Budget.xlsx - Excel")),
            ),
            ("again", Some(Quick::Again)),
            ("Do that again!", Some(Quick::Again)),
            ("once more", Some(Quick::Again)),
        ] {
            assert_eq!(parse(text), quick, "{text}");
        }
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
