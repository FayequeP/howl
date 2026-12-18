//! The hands-free microphone: the tray setting that offers it, whether it is open, and
//! what the tray shows for it.

/// "Hands-free mic" in the tray menu, and the microphone it opens on a tap of the
/// shortcut. Off by default; the setting is saved, the open microphone is not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenMic {
    enabled: bool,
    open: bool,
}

impl OpenMic {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            open: false,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The menu item: offer hands-free input or not. Turning it off closes the mic.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.open = false;
        }
    }

    /// A tap of the shortcut: open the microphone, or close it. Does nothing while the
    /// setting is off, so a tap still opens the typed box and push-to-talk is unchanged.
    pub fn toggle(&mut self) {
        if self.enabled {
            self.open = !self.open;
        }
    }

    /// Esc twice, the Stop bar or a spoken stop: the microphone closes and the setting
    /// stays on.
    pub fn stopped(&mut self) {
        self.open = false;
    }

    /// The tray icon's tooltip.
    pub fn tooltip(&self, hotkey: bool) -> &'static str {
        if self.open {
            "Howl is listening"
        } else if hotkey {
            "Howl · Ctrl+Alt+Space: tap to type, hold to talk"
        } else {
            "Howl"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    #[test]
    fn hands_free_mic_is_off_on_a_fresh_install() {
        let mic = OpenMic::new(Settings::default().hands_free);
        assert!(!mic.enabled());
        assert!(!mic.is_open());
        assert_eq!(
            mic.tooltip(true),
            "Howl · Ctrl+Alt+Space: tap to type, hold to talk"
        );
    }

    #[test]
    fn push_to_talk_is_unchanged_when_hands_free_is_off() {
        let mut mic = OpenMic::new(false);
        mic.toggle();
        assert!(!mic.is_open(), "a tap still opens the typed box instead");
    }

    #[test]
    fn a_tap_opens_and_closes_the_mic_when_hands_free_is_on() {
        let mut mic = OpenMic::new(true);
        mic.toggle();
        assert!(mic.is_open());
        mic.toggle();
        assert!(!mic.is_open());
        assert!(mic.enabled(), "closing the mic keeps the setting");
    }

    #[test]
    fn the_tray_says_howl_is_listening_while_the_mic_is_open() {
        let mut mic = OpenMic::new(true);
        mic.toggle();
        assert_eq!(mic.tooltip(true), "Howl is listening");
        mic.stopped();
        assert_eq!(
            mic.tooltip(true),
            "Howl · Ctrl+Alt+Space: tap to type, hold to talk"
        );
    }

    #[test]
    fn esc_twice_closes_the_open_mic() {
        let mut mic = OpenMic::new(true);
        mic.toggle();
        mic.stopped();
        assert!(!mic.is_open());
        assert!(mic.enabled());
    }
}
