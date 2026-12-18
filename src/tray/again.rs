//! "Again": run the last command once more, whatever ran it: a typed or spoken
//! instruction, a saved task named by voice or text, or one replayed from the menu.

use howlpc::commands::quick::{self, Quick};

/// Shown for "again" before any command ran.
pub const NOTHING_AGAIN: &str = "There is nothing to do again yet.";

/// A command the tray ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Last {
    /// An instruction, typed or spoken.
    Said { text: String, spoken: bool },
    /// A saved task replayed from the menu.
    Replay(String),
}

/// The last command the tray ran, for "again".
#[derive(Debug, Default)]
pub struct Again(Option<Last>);

impl Again {
    /// What to run for the new instruction `text`: for "again", the last command, or
    /// [`NOTHING_AGAIN`] before any; for anything else, `text` itself, remembered.
    pub fn take(&mut self, text: &str, spoken: bool) -> Result<Last, &'static str> {
        if quick::parse(text) == Some(Quick::Again) {
            return self.0.clone().ok_or(NOTHING_AGAIN);
        }
        let last = Last::Said {
            text: text.to_owned(),
            spoken,
        };
        self.0 = Some(last.clone());
        Ok(last)
    }

    /// A saved task was replayed from the menu.
    pub fn replayed(&mut self, name: &str) {
        self.0 = Some(Last::Replay(name.to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str, spoken: bool) -> Last {
        Last::Said {
            text: text.into(),
            spoken,
        }
    }

    #[test]
    fn again_repeats_the_last_command_whatever_ran_it() {
        let mut again = Again::default();
        assert_eq!(again.take("again", false), Err(NOTHING_AGAIN));
        assert_eq!(
            again.take("type milk into Name", false),
            Ok(said("type milk into Name", false))
        );
        assert_eq!(
            again.take("weekly note", true),
            Ok(said("weekly note", true))
        );
        assert_eq!(
            again.take("do that again", false),
            Ok(said("weekly note", true))
        );
        again.replayed("weekly note");
        assert_eq!(
            again.take("again", true),
            Ok(Last::Replay("weekly note".into()))
        );
        assert_eq!(
            again.take("Again.", false),
            Ok(Last::Replay("weekly note".into()))
        );
    }
}
