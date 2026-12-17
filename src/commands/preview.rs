//! "Show me what you'd do": asking for an instruction in preview, where each step is
//! shown and nothing acts until the user picks Go.

/// Words preview phrasing adds to the speech vocabulary. Speech words hold no apostrophe,
/// so "you'd" is spoken as "you would".
pub(super) const PREVIEW_WORDS: &[&str] = &[
    "show", "me", "what", "you", "would", "will", "do", "first", "preview", "then",
];

const PREFIXES: &[&str] = &[
    "show me what you'd do",
    "show me what you would do",
    "show me what you'll do",
    "show me what you will do",
    "show me first",
    "preview first",
];

/// Words that may join the phrasing to the instruction, as in "show me what you'd do to
/// save this".
const JOINERS: &[&str] = &["then ", "to "];

/// The instruction `text` asks to run in preview, without its preview phrasing, when it
/// starts with phrasing such as "show me what you'd do". `None` for any other text, and
/// when no instruction follows the phrasing.
pub fn requested(text: &str) -> Option<&str> {
    let text = text.trim_start();
    let rest = PREFIXES.iter().find_map(|prefix| {
        let curly = prefix.replace('\'', "\u{2019}");
        [*prefix, curly.as_str()].into_iter().find_map(|prefix| {
            let head = text.get(..prefix.len())?;
            let rest = &text[prefix.len()..];
            (head.eq_ignore_ascii_case(prefix)
                && !rest.starts_with(|c: char| c.is_alphanumeric() || c == '\''))
            .then_some(rest)
        })
    })?;
    let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || ":,;-\u{2013}.".contains(c));
    let rest = JOINERS
        .iter()
        .find_map(|joiner| {
            rest.get(..joiner.len())
                .filter(|head| head.eq_ignore_ascii_case(joiner))
                .map(|_| rest[joiner.len()..].trim_start())
        })
        .unwrap_or(rest);
    let rest = rest.trim_end();
    (!rest.is_empty()).then_some(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_phrasing_leaves_the_instruction_to_run() {
        for (said, instruction) in [
            ("show me what you'd do click Save", "click Save"),
            (
                "Show me what you would do: type hello into Body",
                "type hello into Body",
            ),
            (
                "show me what you\u{2019}d do, click save and click send",
                "click save and click send",
            ),
            ("show me first then click Save", "click Save"),
            ("show me what you'll do to fill the form", "fill the form"),
            ("preview first weekly note", "weekly note"),
        ] {
            assert_eq!(requested(said), Some(instruction), "{said}");
        }
    }

    #[test]
    fn other_text_and_phrasing_alone_ask_for_no_preview() {
        for said in [
            "click Save",
            "show me where Save is",
            "show me what you'd do",
            "show me what you'd done",
            "preview",
            "click show me what you'd do",
        ] {
            assert_eq!(requested(said), None, "{said}");
        }
    }

    #[test]
    fn speech_can_say_preview_phrasing() {
        let words = crate::commands::vocabulary(&crate::uia::contract::Snapshot {
            version: 0,
            quality: crate::uia::contract::TreeQuality::Usable,
            elements: Vec::new(),
        });
        for prefix in PREFIXES.iter().filter(|prefix| !prefix.contains('\'')) {
            for word in prefix.split(' ') {
                assert!(words.iter().any(|known| known == word), "{word}");
            }
        }
    }
}
