//! The one-line preference Howl can suggest after a user corrects a click and the
//! button they named goes on to save a file. Its words are only the two button names
//! from the app's screen and a fixed phrase: never the request, a correction, a path,
//! a file name, a note or typed text.

use super::{
    action::{ActId, Op},
    closing::Order,
    notes::PREFERENCE_CHARS,
    queue::StepQueue,
};
use crate::commands::same_name;

/// The most characters one button name may have in a suggested preference.
pub const NAME_CHARS: usize = 60;

/// Lowercase words of `text`, punctuation and spacing taken as separators.
fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `said` after `first`, or `said` as it is.
fn after<'a>(said: &'a [String], first: &[&str]) -> &'a [String] {
    match said.split_first() {
        Some((word, rest)) if first.contains(&word.as_str()) => rest,
        _ => said,
    }
}

/// Whether `correction` says nothing but to use `prefer` instead of `instead`, as in
/// "no, use Save As..." and "Save As instead of Save". A correction that adds anything
/// else, such as a file name, "this time", "keep the original too" or a second button,
/// does not count.
pub fn names_prefer(correction: &str, prefer: &str, instead: &str) -> bool {
    let (said, prefer, instead) = (words(correction), words(prefer), words(instead));
    let said = after(&said, &["no"]);
    let said = after(said, &["use", "click", "press", "choose", "pick"]);
    let said = after(said, &["the"]);
    if prefer.is_empty() || !said.starts_with(&prefer) {
        return false;
    }
    let rest = after(&said[prefer.len()..], &["button"]);
    match rest {
        [] => true,
        [word] if word == "instead" || word == "please" => true,
        [word, rest @ ..] if word == "not" => after(rest, &["the"]) == instead,
        [first, second, rest @ ..]
            if (first == "instead" && second == "of")
                || (first == "rather" && second == "than") =>
        {
            after(rest, &["the"]) == instead
        }
        _ => false,
    }
}

/// The short preference naming only `prefer` and `instead`, when both are clean short
/// names of different buttons.
pub fn sentence(prefer: &str, instead: &str) -> Option<String> {
    let clean = |name: &str| {
        let name = name.trim();
        !name.is_empty()
            && name.chars().count() <= NAME_CHARS
            && !name.chars().any(char::is_control)
    };
    if !clean(prefer) || !clean(instead) || same_name(prefer, instead) {
        return None;
    }
    let text = format!(
        "Use {} rather than {} when saving to a new file.",
        prefer.trim(),
        instead.trim()
    );
    (text.chars().count() <= PREFERENCE_CHARS).then_some(text)
}

/// The file `request` asks to save to, when it asks for that and nothing else.
pub fn requested_file(request: &str, program: Option<&str>) -> Option<String> {
    Order::exact(request, program)?.save.flatten()
}

/// Whether the saved file at `path`, named `named` in the box, is `wanted` and Howl
/// typed that name into the box and nothing else.
pub fn saved_file(act: ActId, path: &str, named: &str, wanted: &str, queue: &StepQueue) -> bool {
    let path = path.to_lowercase();
    let mut typed = queue
        .sent()
        .filter_map(|sent| match &sent.action.op {
            Op::Type { text, .. } if sent.led_to == Some(act) => Some(text),
            _ => None,
        })
        .peekable();
    named.to_lowercase() == wanted
        && (path == wanted || path.rsplit(['\\', '/']).next() == Some(wanted))
        && typed.peek().is_some()
        && typed.all(|text| text.to_lowercase() == wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "Use Save As... rather than Save when saving to a new file.";

    #[test]
    fn a_sentence_names_only_the_two_buttons_and_a_fixed_phrase() {
        assert_eq!(sentence("Save As...", "Save").as_deref(), Some(TEXT));
        assert_eq!(sentence("Save", "Save").as_deref(), None);
        assert_eq!(sentence(" SAVE ", "save").as_deref(), None);
        assert_eq!(sentence("", "Save").as_deref(), None);
        assert_eq!(sentence("Save\nAs", "Save").as_deref(), None);
        let long = "x".repeat(NAME_CHARS + 1);
        assert_eq!(sentence(&long, "Save").as_deref(), None);
    }

    #[test]
    fn a_correction_must_name_only_the_button_to_use() {
        for said in [
            "no, use Save As",
            "no, use Save As...",
            "Save As instead of Save",
            "Save As rather than Save",
            "No. Click the Save As button, not Save!",
            "Save As please",
        ] {
            assert!(names_prefer(said, "Save As...", "Save"), "{said}");
        }
        for said in [
            r"no, save it as C:\plans\recipe.txt instead",
            "no, use Save As this time",
            "no, use Save As, keep the original too",
            "no, not Save As",
            "don't use Save As",
            "use Save",
            "Save As instead of Print",
            "yes, use Save As",
        ] {
            assert!(!names_prefer(said, "Save As...", "Save"), "{said}");
        }
    }
}
