//! The approval question's parts and its answer rules: what it says, which two
//! buttons it offers, and how a key, a click or the countdown answers it. Kept apart
//! from the window that draws it so the rules run and are tested on every platform.

use howlpc::{planner::Impact, safety::contract::Impact as ProductImpact};
use std::time::{Duration, Instant};

/// The kind of approval, which names the dialog's title and its two buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Send,
    Delete,
    Pay,
    Install,
    Permissions,
    Move,
    Unknown,
    Unrequested,
    Routine,
    Clear,
}

impl Kind {
    #[cfg(test)]
    pub const ALL: [Kind; 10] = [
        Kind::Send,
        Kind::Delete,
        Kind::Pay,
        Kind::Install,
        Kind::Permissions,
        Kind::Move,
        Kind::Unknown,
        Kind::Unrequested,
        Kind::Routine,
        Kind::Clear,
    ];

    /// The kind for a planner impact.
    pub fn of(impact: Impact) -> Self {
        match impact {
            Impact::Send => Kind::Send,
            Impact::Delete => Kind::Delete,
            Impact::Pay => Kind::Pay,
            Impact::Install => Kind::Install,
            Impact::Permissions => Kind::Permissions,
            Impact::Move => Kind::Move,
            Impact::Unknown => Kind::Unknown,
            Impact::Unrequested => Kind::Unrequested,
            Impact::Routine => Kind::Routine,
        }
    }

    /// The kind for a product impact. An administrator action never asks, so its kind
    /// is never shown.
    pub fn of_product(impact: ProductImpact) -> Self {
        match impact {
            ProductImpact::Routine => Kind::Routine,
            ProductImpact::Send => Kind::Send,
            ProductImpact::Delete => Kind::Delete,
            ProductImpact::Pay => Kind::Pay,
            ProductImpact::Permissions => Kind::Permissions,
            ProductImpact::Install => Kind::Install,
            ProductImpact::Move => Kind::Move,
            ProductImpact::Unknown | ProductImpact::AdminOrUac => Kind::Unknown,
        }
    }

    /// The dialog's headline: the effect in a few words.
    pub fn title(self) -> &'static str {
        match self {
            Kind::Send => "Send this message?",
            Kind::Delete => "Delete this?",
            Kind::Pay => "Spend money?",
            Kind::Install => "Install software?",
            Kind::Permissions => "Change a setting?",
            Kind::Move => "Move something?",
            Kind::Unknown => "Allow this unknown action?",
            Kind::Unrequested => "Type this text?",
            Kind::Routine => "Do this?",
            Kind::Clear => "Clear the activity log?",
        }
    }

    /// The risk, in the planner's own words for an impact.
    pub fn reason(self) -> &'static str {
        match self {
            Kind::Send => Impact::Send.reason(),
            Kind::Delete => Impact::Delete.reason(),
            Kind::Pay => Impact::Pay.reason(),
            Kind::Install => Impact::Install.reason(),
            Kind::Permissions => Impact::Permissions.reason(),
            Kind::Move => Impact::Move.reason(),
            Kind::Unknown => Impact::Unknown.reason(),
            Kind::Unrequested => Impact::Unrequested.reason(),
            Kind::Routine => Impact::Routine.reason(),
            Kind::Clear => "Every entry is removed from this PC and cannot be brought back.",
        }
    }

    /// The label of the button that approves.
    pub fn yes(self) -> &'static str {
        match self {
            Kind::Send => "Send",
            Kind::Delete => "Delete",
            Kind::Pay => "Pay",
            Kind::Install => "Install",
            Kind::Permissions => "Allow",
            Kind::Move => "Move",
            Kind::Unknown | Kind::Routine => "Do it",
            Kind::Unrequested => "Type it",
            Kind::Clear => "Clear log",
        }
    }

    /// The label of the button that declines, which is the default.
    pub fn no(self) -> &'static str {
        match self {
            Kind::Send => "Don't send",
            Kind::Delete => "Don't delete",
            Kind::Pay => "Don't pay",
            Kind::Install => "Don't install",
            Kind::Permissions => "Don't allow",
            Kind::Move => "Don't move",
            Kind::Unknown | Kind::Routine => "Don't do it",
            Kind::Unrequested => "Don't type it",
            Kind::Clear => "Keep log",
        }
    }
}

/// What a question says, in the parts the dialog lays out: a title, the exact action,
/// the risk, and one note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub kind: Kind,
    pub title: String,
    pub action: Option<String>,
    pub reason: Option<String>,
    pub note: Option<String>,
    /// What Live says the user may do instead, such as answer on screen.
    pub hint: Option<String>,
}

impl Question {
    /// A question for `kind`, titled and reasoned by it.
    pub fn of(kind: Kind) -> Self {
        Self {
            kind,
            title: kind.title().to_owned(),
            action: None,
            reason: Some(kind.reason().to_owned()),
            note: None,
            hint: None,
        }
    }

    /// [`Question::of`] with another title, such as one naming the saved task.
    pub fn titled(kind: Kind, title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Self::of(kind)
        }
    }

    pub fn action(mut self, action: impl Into<String>) -> Self {
        self.action = Some(action.into());
        self
    }

    pub fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// Adds Live's line to the help text.
    pub fn add_hint(&mut self, hint: &str) {
        if !hint.is_empty() {
            self.hint = Some(hint.to_owned());
        }
    }
}

/// The two buttons, the No one first so it is the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Button {
    #[default]
    No,
    Yes,
}

/// A key the dialog answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    Escape,
    Tab,
    ShiftTab,
    Space,
}

/// The dialog's answer state. No is focused at the start; Enter and Esc always mean
/// No, even when Yes has the focus; Space presses the focused button; the countdown
/// running out or a Stop cancels it as No. The first answer stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dialog {
    focused: Button,
    answer: Option<bool>,
    /// Whether the action can be shown in full before it is approved.
    reviewable: bool,
}

impl Default for Dialog {
    fn default() -> Self {
        Self {
            focused: Button::No,
            answer: None,
            reviewable: true,
        }
    }
}

impl Dialog {
    pub fn focused(&self) -> Button {
        self.focused
    }

    /// The answer so far: `Some(true)` for Yes, `Some(false)` for No.
    pub fn answer(&self) -> Option<bool> {
        self.answer
    }

    /// A key press; returns the answer once one is decided.
    pub fn key(&mut self, key: Key) -> Option<bool> {
        match key {
            Key::Enter | Key::Escape => self.decide(false),
            Key::Tab | Key::ShiftTab => {
                self.focused = match self.focused {
                    Button::No => Button::Yes,
                    Button::Yes => Button::No,
                };
                None
            }
            Key::Space => self.decide(self.focused == Button::Yes),
        }
    }

    /// A click on one of the buttons.
    pub fn click(&mut self, button: Button) -> Option<bool> {
        self.focused = button;
        self.decide(button == Button::Yes)
    }

    /// The countdown ran out, or the request was stopped: No.
    pub fn cancel(&mut self) -> Option<bool> {
        self.decide(false)
    }

    /// A dialog whose action cannot be shown in full: no key, click or other input
    /// approves it, so it fails closed instead of asking for blind consent.
    pub fn unreviewable() -> Self {
        Self {
            reviewable: false,
            ..Self::default()
        }
    }

    /// Whether the action can be shown in full before it is approved.
    pub fn reviewable(&self) -> bool {
        self.reviewable
    }

    /// Moves the focus to one button: the window keeps it on the button that really
    /// has the OS focus, so the painted ring and the answer agree.
    pub fn focus(&mut self, button: Button) {
        self.focused = button;
    }

    fn decide(&mut self, yes: bool) -> Option<bool> {
        if self.answer.is_none() {
            self.answer = Some(yes && self.reviewable);
        }
        self.answer
    }
}

/// The action hard-wrapped to `width` pixels, using `measure` for the real width of
/// the text in the font that will draw it. Every character is kept - runs of spaces
/// and wide glyphs included - so the lines read back as the exact action, and each
/// line is measured to fit rather than counted.
pub fn wrap_action(action: &str, measure: &dyn Fn(&str) -> i32, width: i32) -> Vec<String> {
    let width = width.max(1);
    let chars: Vec<char> = action.chars().collect();
    let mut lines = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        if chars[start] == '\n' {
            lines.push(String::new());
            start += 1;
            continue;
        }
        let paragraph = chars[start..]
            .iter()
            .position(|&ch| ch == '\n')
            .map_or(chars.len(), |end| start + end);
        // The longest run of the paragraph that measures inside the width, at least
        // one character so a glyph wider than the box still advances.
        let (mut low, mut high, mut best) = (start + 1, paragraph, start + 1);
        while low <= high {
            let middle = (low + high) / 2;
            let candidate: String = chars[start..middle].iter().collect();
            if measure(&candidate) <= width {
                best = middle;
                low = middle + 1;
            } else {
                high = middle - 1;
            }
        }
        // A run of spaces at the end of the line paints nothing, so two actions
        // that differ only by that separator would look the same. Leave the run
        // for the next line, where it indents the glyph it separates; a run that
        // is the whole line stays, so every line still advances.
        let mut run = best;
        while run > start && chars[run - 1] == ' ' {
            run -= 1;
        }
        if run > start && run < best && best < paragraph {
            best = run;
        }
        lines.push(chars[start..best].iter().collect());
        start = best;
    }
    lines
}

/// Whether a question that started at `started` with `limit` to answer is out of
/// time: an answer after that is no answer, and keeps the first No.
pub fn expired(started: Instant, limit: Option<Duration>, now: Instant) -> bool {
    limit.is_some_and(|limit| now.saturating_duration_since(started) >= limit)
}

/// The dialog's sizes at 96 DPI, scaled to the system DPI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrics {
    pub width: i32,
    pub caption: i32,
    pub pad: i32,
    pub gap: i32,
    pub warn: i32,
    pub action_pad: i32,
    pub title_line: i32,
    pub body_line: i32,
    pub small_line: i32,
    pub mono_line: i32,
    pub button: i32,
    pub close: i32,
    pub button_gap: i32,
    pub buttons_pad: i32,
    pub title_font: i32,
    pub body_font: i32,
    pub small_font: i32,
    pub caption_font: i32,
    pub mono_font: i32,
}

impl Metrics {
    pub fn at_dpi(dpi: u32) -> Self {
        let dpi = i32::try_from(dpi.clamp(48, 960)).unwrap_or(96);
        let px = |logical: i32| (logical * dpi + 48) / 96;
        Self {
            width: px(480),
            caption: px(32),
            pad: px(24),
            gap: px(12),
            warn: px(24),
            action_pad: px(12),
            title_line: px(28),
            body_line: px(20),
            small_line: px(18),
            mono_line: px(18),
            button: px(36),
            close: px(22),
            button_gap: px(8),
            buttons_pad: px(16),
            title_font: px(20),
            body_font: px(14),
            small_font: px(13),
            caption_font: px(12),
            mono_font: px(13),
        }
    }

    /// The width the title's text may use, beside the warning mark.
    pub fn title_width(&self) -> i32 {
        self.text_width() - self.warn - self.gap
    }

    /// The width of the text outside the action box.
    pub fn text_width(&self) -> i32 {
        self.width - 2 * self.pad
    }

    /// The width inside the action box.
    pub fn action_width(&self) -> i32 {
        self.text_width() - 2 * self.action_pad
    }

    /// One button's width: two share the row.
    pub fn button_width(&self) -> i32 {
        (self.text_width() - self.button_gap) / 2
    }

    /// The height of the button row, with its padding above and below.
    pub fn buttons_height(&self) -> i32 {
        2 * self.buttons_pad + self.button
    }

    /// The Close control of a background question, in its caption.
    pub fn close_width(&self) -> i32 {
        56 * self.width / 480
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_defaults_to_no_and_enter_means_no() {
        let mut dialog = Dialog::default();
        assert_eq!(dialog.focused(), Button::No, "the No button starts focused");
        assert_eq!(dialog.key(Key::Enter), Some(false), "Enter answers No");

        let mut dialog = Dialog::default();
        assert_eq!(dialog.key(Key::Tab), None);
        assert_eq!(dialog.focused(), Button::Yes, "Tab reaches the Yes button");
        assert_eq!(
            dialog.key(Key::Enter),
            Some(false),
            "Enter answers No even with Yes focused"
        );

        let mut dialog = Dialog::default();
        assert_eq!(dialog.key(Key::Tab), None);
        assert_eq!(
            dialog.key(Key::Space),
            Some(true),
            "Space presses the focused Yes button"
        );

        let mut dialog = Dialog::default();
        assert_eq!(
            dialog.key(Key::Space),
            Some(false),
            "Space on the focused No button answers No"
        );

        let mut dialog = Dialog::default();
        assert_eq!(dialog.click(Button::Yes), Some(true), "a click can approve");
        assert_eq!(
            dialog.key(Key::Escape),
            Some(true),
            "the first answer stands"
        );
    }

    #[test]
    fn esc_and_timeout_mean_no() {
        assert_eq!(Dialog::default().key(Key::Escape), Some(false));
        // The countdown running out, or a Stop, cancels the question as No.
        assert_eq!(Dialog::default().cancel(), Some(false));
        // Nothing is decided before one of those.
        assert_eq!(Dialog::default().answer(), None);
    }

    #[test]
    fn each_kind_names_its_buttons() {
        for (kind, yes, no) in [
            (Kind::Send, "Send", "Don't send"),
            (Kind::Delete, "Delete", "Don't delete"),
            (Kind::Pay, "Pay", "Don't pay"),
            (Kind::Install, "Install", "Don't install"),
        ] {
            assert_eq!((kind.yes(), kind.no()), (yes, no), "{kind:?}");
            assert!(!kind.title().is_empty(), "{kind:?}");
        }
        for kind in Kind::ALL {
            assert!(!kind.yes().is_empty(), "{kind:?}");
            assert!(!kind.no().is_empty(), "{kind:?}");
            assert_ne!(kind.yes(), kind.no(), "{kind:?}");
            assert!(!kind.title().is_empty(), "{kind:?}");
            assert!(!kind.reason().is_empty(), "{kind:?}");
        }
        assert_eq!(Kind::of(Impact::Pay), Kind::Pay);
        assert_eq!(Kind::of(Impact::Unrequested), Kind::Unrequested);
        assert_eq!(Kind::of_product(ProductImpact::Install), Kind::Install);
        assert_eq!(Kind::of_product(ProductImpact::Move), Kind::Move);
    }

    #[test]
    fn routine_and_unknown_have_distinct_titles() {
        assert_eq!(Kind::Routine.title(), "Do this?");
        assert_eq!(Kind::Unknown.title(), "Allow this unknown action?");
        let mut titles = Kind::ALL.map(Kind::title).to_vec();
        let count = titles.len();
        titles.sort_unstable();
        titles.dedup();
        assert_eq!(titles.len(), count, "every kind has its own headline");
    }

    #[test]
    fn a_question_takes_its_title_and_risk_from_its_kind() {
        let question = Question::of(Kind::Pay);
        assert_eq!(question.title, "Spend money?");
        assert_eq!(question.reason.as_deref(), Some(Impact::Pay.reason()));
        assert_eq!(question.action, None);
        assert_eq!(question.note, None);

        let mut question = Question::titled(Kind::Delete, "Delete the saved task?")
            .action("Delete \"notes\"")
            .note("This cannot be undone.");
        question.add_hint("Answer on screen, or say stop");
        assert_eq!(question.title, "Delete the saved task?");
        assert_eq!(question.action.as_deref(), Some("Delete \"notes\""));
        assert_eq!(question.note.as_deref(), Some("This cannot be undone."));
        assert_eq!(
            question.hint.as_deref(),
            Some("Answer on screen, or say stop")
        );
    }

    /// A stand-in for the real font: narrow ASCII, wide everything else.
    fn fake_measure(text: &str) -> i32 {
        text.chars()
            .map(|ch| if ch.is_ascii() { 7 } else { 15 })
            .sum()
    }

    #[test]
    fn distinct_spaces_in_delete_targets_do_not_collapse() {
        let long = "annual report ".repeat(48);
        let one = wrap_action(&format!("Delete {long}a b"), &fake_measure, 140);
        let two = wrap_action(&format!("Delete {long}a  b"), &fake_measure, 140);
        assert_ne!(one, two, "one space and two are different actions");
        assert_eq!(two.join(""), format!("Delete {long}a  b"));
        assert_eq!(one.join(""), format!("Delete {long}a b"));
    }

    /// Every character is ten pixels, so six fit in sixty exactly.
    fn ten_each(text: &str) -> i32 {
        text.chars().count() as i32 * 10
    }

    #[test]
    fn a_space_at_the_wrap_boundary_starts_the_next_line() {
        // "abcde " fits exactly; the space moves down so it still paints.
        assert_eq!(wrap_action("abcde f", &ten_each, 60), ["abcde", " f"]);
        // A run moves together.
        assert_eq!(wrap_action("abcde  f", &ten_each, 60), ["abcde", "  f"]);
        // Nothing to move when no space ends the line.
        assert_eq!(wrap_action("abcdef", &ten_each, 60), ["abcdef"]);
        // A run that fills the line stays, so every line advances, and every
        // character survives even when almost nothing fits.
        for input in ["         f", "abcdef", "a", "  ", "a b"] {
            for width in [1, 10, 60] {
                let lines = wrap_action(input, &ten_each, width);
                assert_eq!(lines.join(""), input, "{input:?} at {width}");
                assert!(
                    lines.iter().all(|line| !line.is_empty()),
                    "{input:?} at {width}: {lines:?}"
                );
            }
        }
    }

    #[test]
    fn every_wrapped_line_measures_inside_the_width() {
        let action = format!("Delete {} Draft.pdf", "annual report ".repeat(48));
        let lines = wrap_action(&action, &fake_measure, 400);
        assert_eq!(lines.join(""), action, "nothing is dropped");
        for line in &lines {
            assert!(fake_measure(line) <= 400, "{line:?}");
        }
        // Wide glyphs are measured, not counted: a scalar count would fit twice as
        // many and overflow.
        let wide = "営業本部東京支店月次売上報告書".repeat(4);
        let lines = wrap_action(&wide, &fake_measure, 100);
        assert_eq!(lines.join(""), wide);
        for line in &lines {
            assert!(fake_measure(line) <= 100, "{line:?}");
        }
        let unbroken = "x".repeat(500);
        let lines = wrap_action(&unbroken, &fake_measure, 70);
        assert_eq!(lines.join(""), unbroken);
        assert!(lines.iter().all(|line| fake_measure(line) <= 70));
    }

    #[test]
    fn a_late_answer_is_not_an_answer() {
        let started = Instant::now();
        let limit = Some(Duration::from_secs(30));
        assert!(!expired(started, limit, started));
        assert!(!expired(started, limit, started + Duration::from_secs(29)));
        assert!(expired(started, limit, started + Duration::from_secs(30)));
        assert!(expired(started, limit, started + Duration::from_secs(31)));
        assert!(
            !expired(started, None, started + Duration::from_secs(300)),
            "a question with no countdown never expires"
        );
    }

    #[test]
    fn metrics_scale_with_the_dpi() {
        let normal = Metrics::at_dpi(96);
        assert_eq!(
            (normal.width, normal.caption, normal.pad, normal.button),
            (480, 32, 24, 36)
        );
        assert_eq!(
            normal.text_width(),
            normal.action_width() + 2 * normal.action_pad
        );
        assert_eq!(
            normal.button_width() * 2 + normal.button_gap,
            normal.text_width()
        );
        let large = Metrics::at_dpi(144);
        assert_eq!(
            (
                large.width,
                large.caption,
                large.pad,
                large.button,
                large.title_font
            ),
            (720, 48, 36, 54, 30)
        );
        let tiny = Metrics::at_dpi(0);
        assert_eq!(tiny, Metrics::at_dpi(48), "a DPI below the range clamps");
    }
}
