//! Instant key commands: fixed phrases that press one standard shortcut with no model
//! call, such as "next tab" or "zoom in". Like the rest of the grammar the wording is
//! exact; a caller decides whether an app window is there to press in.

use crate::safety::contract::Impact;

/// A standard shortcut a fixed phrase presses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instant {
    NextTab,
    PreviousTab,
    NewTab,
    CloseTab,
    ZoomIn,
    ZoomOut,
}

impl Instant {
    /// The shortcut, as the action layer spells it.
    pub fn chord(self) -> &'static str {
        match self {
            Instant::NextTab => "ctrl+tab",
            Instant::PreviousTab => "ctrl+shift+tab",
            Instant::NewTab => "ctrl+t",
            Instant::CloseTab => "ctrl+w",
            Instant::ZoomIn => "ctrl+=",
            Instant::ZoomOut => "ctrl+-",
        }
    }

    /// The class trusted code gives it before any window is read. Closing a tab may
    /// close a window or lose unsaved work, so it asks like a delete; a caller that
    /// reads the window can only make the class stricter.
    pub fn impact(self) -> Impact {
        match self {
            Instant::CloseTab => Impact::Delete,
            _ => Impact::Routine,
        }
    }

    /// The words these commands use, for speech vocabularies.
    pub const WORDS: &'static [&'static str] = &[
        "next", "previous", "prev", "tab", "new", "close", "zoom", "in", "out",
    ];
}

/// Whether instant tab and zoom commands run in the app whose program is `process`:
/// only a browser, where those chords mean what the phrases say. In any other app the
/// request takes the ordinary path.
pub fn runs_in(process: &str) -> bool {
    const BROWSERS: &[&str] = &[
        "msedge.exe",
        "chrome.exe",
        "firefox.exe",
        "brave.exe",
        "opera.exe",
        "vivaldi.exe",
    ];
    let name = process
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    BROWSERS.contains(&name.as_str())
}

/// The instant command `text` is, if it is one: one whole phrase, so "next tab and
/// close tab" is left to the planner. Politeness and filler around it are ignored, as
/// the spoken grammar ignores them.
pub fn parse(text: &str) -> Option<Instant> {
    let text = super::speech::clean_start(text.trim());
    let text = text.trim_end_matches(['.', '!', '?']).trim();
    let text = super::speech::trim_politeness(text);
    let lower = text.to_ascii_lowercase();
    let mut words: Vec<&str> = lower.split_whitespace().collect();
    for prefix in [&["go", "to"][..], &["switch", "to"], &["open"]] {
        if words.len() > prefix.len() && words[..prefix.len()] == *prefix {
            words.drain(..prefix.len());
        }
    }
    if matches!(words.first(), Some(&"the" | &"a")) {
        words.remove(0);
    }
    Some(match words.as_slice() {
        ["next", "tab"] => Instant::NextTab,
        ["previous", "tab"] | ["prev", "tab"] => Instant::PreviousTab,
        ["new", "tab"] => Instant::NewTab,
        ["close", "tab"] | ["close", "this", "tab"] | ["close", "the", "tab"] => Instant::CloseTab,
        ["zoom", "in"] => Instant::ZoomIn,
        ["zoom", "out"] => Instant::ZoomOut,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::desktop::Chord;

    #[test]
    fn tab_and_zoom_phrases_are_read_as_people_say_them() {
        for (text, instant) in [
            ("next tab", Instant::NextTab),
            ("Next Tab.", Instant::NextTab),
            ("please go to the next tab", Instant::NextTab),
            ("switch to next tab", Instant::NextTab),
            ("previous tab", Instant::PreviousTab),
            ("prev tab please", Instant::PreviousTab),
            ("go to previous tab", Instant::PreviousTab),
            ("new tab", Instant::NewTab),
            ("open a new tab", Instant::NewTab),
            ("close tab", Instant::CloseTab),
            ("close this tab", Instant::CloseTab),
            ("close the tab", Instant::CloseTab),
            ("zoom in", Instant::ZoomIn),
            ("zoom out please", Instant::ZoomOut),
        ] {
            assert_eq!(parse(text), Some(instant), "{text}");
        }
    }

    #[test]
    fn a_chain_a_click_or_a_bare_word_is_not_an_instant_command() {
        for text in [
            "next tab and close tab",
            "click next tab",
            "next",
            "tab",
            "zoom",
            "close",
            "type next tab",
            "open the tab",
            "zoom into the picture",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn every_chord_is_one_the_action_layer_accepts() {
        for instant in [
            Instant::NextTab,
            Instant::PreviousTab,
            Instant::NewTab,
            Instant::CloseTab,
            Instant::ZoomIn,
            Instant::ZoomOut,
        ] {
            assert!(
                instant.chord().parse::<Chord>().is_ok(),
                "{}",
                instant.chord()
            );
        }
    }

    #[test]
    fn only_closing_tab_asks_by_itself() {
        for instant in [
            Instant::NextTab,
            Instant::PreviousTab,
            Instant::NewTab,
            Instant::ZoomIn,
            Instant::ZoomOut,
        ] {
            assert_eq!(instant.impact(), Impact::Routine);
        }
        assert_eq!(Instant::CloseTab.impact(), Impact::Delete);
    }

    #[test]
    fn the_speech_vocabulary_knows_the_instant_words() {
        let words = crate::commands::vocabulary(&crate::uia::contract::Snapshot {
            version: 0,
            quality: crate::uia::contract::TreeQuality::Usable,
            elements: Vec::new(),
        });
        for word in Instant::WORDS {
            assert!(words.iter().any(|known| known == word), "{word}");
        }
    }

    #[test]
    fn instant_phrases_read_as_instructions_so_no_saved_task_takes_their_name() {
        for text in ["next tab", "zoom in", "close tab"] {
            assert!(crate::commands::reads_as_instruction(text), "{text}");
        }
    }

    #[test]
    fn only_browsers_get_the_instant_tab_and_zoom_commands() {
        for browser in [
            "msedge.exe",
            "chrome.exe",
            "firefox.exe",
            "brave.exe",
            "opera.exe",
            "vivaldi.exe",
            "MSEDGE.EXE",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        ] {
            assert!(runs_in(browser), "{browser}");
        }
        for other in [
            "EXCEL.EXE",
            "WINWORD.EXE",
            "notepad.exe",
            "explorer.exe",
            "",
        ] {
            assert!(!runs_in(other), "{other}");
        }
    }
}
