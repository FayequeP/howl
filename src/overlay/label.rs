use super::contract::{HintKind, WolfState};

/// The pill never shows more lines than this; longer text ends with an ellipsis.
pub(super) const MAX_LINES: usize = 2;
const ELLIPSIS: char = '\u{2026}';

/// Ink, the label's text colour, as 0xRRGGBB.
pub(super) const INK: u32 = 0x1f1e22;
/// The pill's light surface.
pub(super) const SURFACE: u32 = 0xfcfbf9;
pub(super) const SIGNAL_ORANGE: u32 = 0xcc5120;

/// A link's accent in the pill, such as Details: the preview's --acc, quieter
/// than the signal orange beside it.
pub(super) const LINK_ACCENT: u32 = 0xb4461b;
pub(super) const SLATE: u32 = 0x77737f;
const AMBER: u32 = 0xf2b33d;
const GREEN: u32 = 0x2f8a57;
const RED: u32 = 0xc8374a;

/// Overlay sizes in physical pixels for one monitor's DPI. Every value is a
/// size at 100% scaling (96 DPI) multiplied by the monitor's scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Metrics {
    /// Space between the companion and the target.
    pub gap: i32,
    /// Width of the coloured target outline, drawn just outside the target.
    pub border: i32,
    /// Width of the light halo outside the outline, so it shows on dark controls.
    pub halo: i32,
    /// Corner radius of the target outline, about that of a Windows 11 control.
    pub outline_radius: i32,
    /// Side of the target cursor.
    pub cursor: i32,
    /// Side of the square wolf head.
    pub wolf: i32,
    /// Space between the wolf head and the pill.
    pub wolf_gap: i32,
    /// Room around the pill for its shadow.
    pub shadow: i32,
    /// Vertical offset of the shadow below the pill.
    pub shadow_offset: i32,
    pub padding: i32,
    pub dot: i32,
    pub dot_gap: i32,
    /// Font height (em size) of the label text.
    pub font: i32,
    pub line_height: i32,
    /// Space above the first line and below the last.
    pub vertical_padding: i32,
    pub max_pill_width: i32,
    pub max_corner_radius: i32,
    /// Diameter of a guide step's number badge.
    pub badge: i32,
    /// Width of the highlight ring around a guide's current step.
    pub ring: i32,
    /// Width of the arrow from the label to a guide's current step, and of its head.
    pub arrow: i32,
    pub arrow_head: i32,
    /// The widest a line of a guide step's note can be.
    pub note_text_width: i32,
    /// Space between a note's edge and its text.
    pub note_padding: i32,
    /// Space between the pill's text and the Details link's separator.
    pub details_gap: i32,
    /// Space between the Details separator and the word.
    pub details_padding: i32,
    /// Width of the hairline before the Details word.
    pub details_separator: i32,
    /// The widest the pill grows while the Details link shows.
    pub ending_pill_width: i32,
}

impl Metrics {
    pub fn at_dpi(dpi: u32) -> Self {
        let dpi = i32::try_from(dpi.clamp(48, 960)).unwrap_or(96);
        let px = |logical: i32| (logical * dpi + 48) / 96;
        Self {
            gap: px(8),
            border: px(2),
            halo: px(1),
            outline_radius: px(4),
            cursor: px(32),
            wolf: px(48),
            wolf_gap: px(2),
            shadow: px(8),
            shadow_offset: px(2),
            padding: px(12),
            dot: px(8),
            dot_gap: px(6),
            font: px(13),
            line_height: px(18),
            vertical_padding: px(5),
            max_pill_width: px(340),
            max_corner_radius: px(14),
            badge: px(22),
            ring: px(4),
            arrow: px(3),
            arrow_head: px(12),
            note_text_width: px(200),
            note_padding: px(8),
            details_gap: px(4),
            details_padding: px(8),
            details_separator: px(1).max(1),
            ending_pill_width: px(420),
        }
    }

    /// How far the outline and its halo reach outside the target.
    pub fn outline_reach(&self) -> i32 {
        self.border + self.halo
    }

    /// The widest a line of text can be inside the widest pill.
    pub fn max_text_width(&self) -> i32 {
        self.max_pill_width - self.text_inset() - self.padding
    }

    /// Space the Details link takes at the end of the pill, its word `text_width`.
    pub fn details_room(&self, text_width: i32) -> i32 {
        self.details_gap + self.details_separator + self.details_padding + text_width.max(0)
    }

    /// The widest a line of text can be while the Details link shows, in the pill
    /// that grows for it.
    pub fn max_text_width_with_details(&self, text_width: i32) -> i32 {
        self.ending_pill_width - self.text_inset() - self.padding - self.details_room(text_width)
    }

    /// Distance from the pill's left edge to its text.
    pub fn text_inset(&self) -> i32 {
        self.padding + self.dot + self.dot_gap
    }

    /// How far a guide's highlight ring and its halo reach outside the control.
    pub fn ring_reach(&self) -> i32 {
        self.border + self.ring + self.halo
    }

    /// Size of a guide step's note for `lines` lines of text, the widest `text_width`
    /// pixels wide.
    pub fn note_size(&self, text_width: i32, lines: usize) -> (i32, i32) {
        let lines = lines.clamp(1, MAX_LINES) as i32;
        (
            text_width.clamp(0, self.note_text_width) + 2 * self.note_padding,
            lines * self.line_height + 2 * self.vertical_padding,
        )
    }

    /// Pill size for `lines` lines of text, the widest `text_width` pixels wide.
    pub fn pill_size(&self, text_width: i32, lines: usize) -> (i32, i32) {
        self.pill_size_within(text_width, lines, self.max_pill_width)
    }

    /// Pill size for `lines` lines of text with the Details link, which may grow
    /// the pill past its usual widest.
    pub fn ending_pill_size(&self, text_width: i32, lines: usize) -> (i32, i32) {
        self.pill_size_within(text_width, lines, self.ending_pill_width)
    }

    fn pill_size_within(&self, text_width: i32, lines: usize, max_width: i32) -> (i32, i32) {
        let lines = lines.clamp(1, MAX_LINES) as i32;
        let height = lines * self.line_height + 2 * self.vertical_padding;
        let width = (self.text_inset() + text_width.max(0) + self.padding).clamp(height, max_width);
        (width, height)
    }
}

/// The status dot's colour as 0xRRGGBB: orange while active, amber while it
/// needs the user, green only for a confirmed success, red for an error and
/// slate or ink once it ended without a confirmed change. The text says the
/// same thing, so the colour is never the only signal.
pub(super) fn dot_color(kind: HintKind, wolf: WolfState) -> u32 {
    match wolf {
        WolfState::Error => RED,
        WolfState::Stopped => INK,
        WolfState::NotConfirmed => SLATE,
        WolfState::Done => GREEN,
        WolfState::Asking => AMBER,
        WolfState::Listening | WolfState::Working | WolfState::Targeting => SIGNAL_ORANGE,
        WolfState::Idle if kind == HintKind::Progress => SIGNAL_ORANGE,
        WolfState::Idle => SLATE,
    }
}

/// Whether a hint reports how a request ended rather than what is happening or
/// what the user must answer. The tray shows every finish except a verified one
/// as a confirmation hint with the wolf it ended with, so among confirmation
/// hints only the asking wolf is still waiting on the user.
pub(super) fn ended(kind: HintKind, wolf: WolfState) -> bool {
    match kind {
        HintKind::Result => true,
        HintKind::ConfirmationRequired => wolf != WolfState::Asking,
        HintKind::Progress => false,
    }
}

/// Breaks `text` into at most [`MAX_LINES`] lines no wider than `max_width`
/// as `measure`d, breaking between words. Text that does not fit is cut at a
/// word and ends with an ellipsis, so the first words always show; a single
/// word wider than a line is broken between characters.
pub(super) fn fit_lines(text: &str, max_width: i32, measure: impl Fn(&str) -> i32) -> Vec<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut rest: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    let mut lines = Vec::new();
    while !rest.is_empty() {
        let last = lines.len() + 1 == MAX_LINES;
        let mut line = String::new();
        let mut taken = 0;
        for word in &rest {
            let candidate = if line.is_empty() {
                word.clone()
            } else {
                format!("{line} {word}")
            };
            if measure(&candidate) > max_width {
                break;
            }
            line = candidate;
            taken += 1;
        }
        if taken == rest.len() {
            lines.push(line);
            break;
        }
        if last {
            lines.push(ellipsize(&rest, max_width, &measure));
            break;
        }
        if taken == 0 {
            let (head, tail) = split_word(&rest[0], max_width, &measure);
            lines.push(head);
            rest[0] = tail;
            continue;
        }
        lines.push(line);
        rest.drain(..taken);
    }
    lines
}

/// The most leading words of `words` that fit with an ellipsis after them.
fn ellipsize(words: &[String], max_width: i32, measure: &impl Fn(&str) -> i32) -> String {
    let mut best = None;
    let mut joined = String::new();
    for word in words {
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(word);
        let candidate = with_ellipsis(&joined);
        if measure(&candidate) > max_width {
            break;
        }
        best = Some(candidate);
    }
    best.unwrap_or_else(|| {
        let first = &words[0];
        let mut cut = first.len();
        for (index, _) in first.char_indices().rev() {
            cut = index;
            if index > 0 && measure(&with_ellipsis(&first[..index])) <= max_width {
                break;
            }
        }
        with_ellipsis(&first[..cut])
    })
}

fn with_ellipsis(text: &str) -> String {
    let trimmed = text.trim_end_matches([',', ';', ':', '.', '-', ' ']);
    format!("{trimmed}{ELLIPSIS}")
}

/// Splits a word too wide for a line after its longest leading part that fits,
/// keeping at least one character on the line.
fn split_word(word: &str, max_width: i32, measure: &impl Fn(&str) -> i32) -> (String, String) {
    let mut cut = word.chars().next().map_or(0, char::len_utf8);
    for (index, _) in word.char_indices().skip(2) {
        if measure(&word[..index]) > max_width {
            break;
        }
        cut = index;
    }
    (word[..cut].to_owned(), word[cut..].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every character is 7 pixels wide.
    fn measure(text: &str) -> i32 {
        7 * text.chars().count() as i32
    }

    fn fit(text: &str, columns: i32) -> Vec<String> {
        let lines = fit_lines(text, columns * 7, measure);
        assert!(lines.len() <= MAX_LINES, "{lines:?}");
        for line in &lines {
            assert!(measure(line) <= columns * 7, "{line:?} is too wide");
        }
        lines
    }

    #[test]
    fn short_text_stays_on_one_line() {
        assert_eq!(fit("Listening", 40), ["Listening"]);
        assert_eq!(
            fit("  Step 2/5:\n Click   'Save' ", 40),
            ["Step 2/5: Click 'Save'"]
        );
        assert!(fit("   ", 40).is_empty());
    }

    #[test]
    fn longer_text_wraps_between_words_onto_a_second_line() {
        assert_eq!(
            fit("Sent to \"OK\", but no change was confirmed.", 30),
            ["Sent to \"OK\", but no change", "was confirmed."]
        );
    }

    #[test]
    fn text_past_two_lines_ends_with_an_ellipsis_after_a_whole_word() {
        let lines = fit(
            "Could not find 'Save' in Notepad because the dialog closed before the click",
            30,
        );
        assert_eq!(
            lines,
            [
                "Could not find 'Save' in",
                "Notepad because the dialog\u{2026}"
            ]
        );
    }

    #[test]
    fn the_ellipsis_replaces_trailing_punctuation() {
        assert_eq!(
            fit("Paused. Continue, or Stop the run now please", 10),
            ["Paused.", "Continue\u{2026}"]
        );
    }

    #[test]
    fn a_word_wider_than_a_line_breaks_between_characters() {
        assert_eq!(
            fit("C:\\Users\\me\\Documents\\report.txt saved", 12),
            ["C:\\Users\\me\\", "Documents\\r\u{2026}"]
        );
        assert_eq!(fit("abcdefghij", 4), ["abcd", "efg\u{2026}"]);
    }

    #[test]
    fn an_ending_line_wraps_to_two_lines_and_never_spills() {
        fn measure(text: &str) -> i32 {
            7 * text.chars().count() as i32
        }
        let long: String = "Saved the note as notes-december.txt in Documents. "
            .repeat(8)
            .chars()
            .take(300)
            .collect();
        let endings = [
            "Done: Saved the note as notes-december.txt in Documents.".to_owned(),
            format!("Done: {long}"),
            "Stopped. 2 steps done.".to_owned(),
            "Should I use Save a copy and pick PDF instead? Type your answer to continue."
                .to_owned(),
            "Not confirmed: Howl saw no change after the click in step 1. The model says: Saved it."
                .to_owned(),
            "Failed: \"Save\" was not found in Notepad because the window closed before the click, so nothing was changed"
                .to_owned(),
            "word ".repeat(80),
        ];
        for dpi in [96, 120, 144] {
            let metrics = Metrics::at_dpi(dpi);
            let details = metrics.details_room(50);
            let width = metrics.max_text_width_with_details(50);
            assert_eq!(
                metrics.text_inset() + width + details + metrics.padding,
                metrics.ending_pill_width,
                "{dpi} DPI: the text and the Details link fill the ending pill"
            );
            for ending in &endings {
                let lines = fit_lines(ending, width, measure);
                assert!(!lines.is_empty(), "{dpi} DPI: {ending:?}");
                assert!(lines.len() <= MAX_LINES, "{dpi} DPI: {lines:?}");
                for line in &lines {
                    assert!(measure(line) <= width, "{dpi} DPI: {line:?} spills");
                }
                let (shown_width, shown_height) = metrics.ending_pill_size(
                    lines.iter().map(|line| measure(line)).max().unwrap_or(0),
                    lines.len(),
                );
                assert!(
                    shown_width <= metrics.ending_pill_width,
                    "{dpi} DPI: the pill is {shown_width} wide"
                );
                assert_eq!(
                    shown_height,
                    lines.len() as i32 * metrics.line_height + 2 * metrics.vertical_padding,
                    "{dpi} DPI"
                );
                let normalized = ending.split_whitespace().collect::<Vec<_>>().join(" ");
                let shown = lines.join(" ");
                match shown.strip_suffix(ELLIPSIS) {
                    Some(kept) => assert!(
                        normalized.starts_with(kept),
                        "{dpi} DPI: only the end is cut: {shown:?} of {normalized:?}"
                    ),
                    None => assert_eq!(shown, normalized, "{dpi} DPI"),
                }
            }
        }
    }

    #[test]
    fn pill_grows_with_its_text_up_to_the_max_width() {
        let metrics = Metrics::at_dpi(96);
        assert_eq!(metrics.pill_size(0, 0), (38, 28));
        assert_eq!(metrics.pill_size(60, 1), (98, 28));
        assert_eq!(metrics.pill_size(10_000, 2), (340, 46));
        assert_eq!(
            metrics.text_inset() + metrics.max_text_width() + metrics.padding,
            metrics.max_pill_width
        );
    }

    #[test]
    fn metrics_scale_with_dpi() {
        let normal = Metrics::at_dpi(96);
        let large = Metrics::at_dpi(144);
        assert_eq!(
            (normal.wolf, normal.font, normal.max_pill_width),
            (48, 13, 340)
        );
        assert_eq!(
            (large.wolf, large.font, large.max_pill_width),
            (72, 20, 510)
        );
        assert_eq!(large.pill_size(0, 1).1, 43);
        assert_eq!(large.pill_size(0, 2).1, 70);
    }

    #[test]
    fn only_a_confirmed_success_gets_a_green_dot() {
        let green = dot_color(HintKind::Result, WolfState::Done);
        for kind in [
            HintKind::Progress,
            HintKind::ConfirmationRequired,
            HintKind::Result,
        ] {
            for wolf in WolfState::ALL {
                let color = dot_color(kind, wolf);
                assert_eq!(color == green, wolf == WolfState::Done, "{kind:?} {wolf:?}");
            }
        }
        let ended = [
            WolfState::Error,
            WolfState::Stopped,
            WolfState::NotConfirmed,
        ]
        .map(|wolf| dot_color(HintKind::Result, wolf));
        assert!(ended[0] != ended[1] && ended[1] != ended[2] && ended[0] != ended[2]);
        assert_eq!(
            dot_color(HintKind::ConfirmationRequired, WolfState::Asking),
            AMBER
        );
        assert_eq!(
            dot_color(HintKind::ConfirmationRequired, WolfState::Idle),
            SLATE
        );
        assert_eq!(dot_color(HintKind::Result, WolfState::Idle), SLATE);
    }

    #[test]
    fn the_trays_unverified_failed_and_stopped_finishes_count_as_ended() {
        for wolf in [WolfState::Idle, WolfState::Error, WolfState::Stopped] {
            assert!(ended(HintKind::ConfirmationRequired, wolf), "{wolf:?}");
            assert!(ended(HintKind::Result, wolf), "{wolf:?}");
        }
        assert!(ended(HintKind::Result, WolfState::Done));
        assert!(!ended(HintKind::ConfirmationRequired, WolfState::Asking));
        for wolf in WolfState::ALL {
            assert!(!ended(HintKind::Progress, wolf), "{wolf:?}");
        }
    }
}
