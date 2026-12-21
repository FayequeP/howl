#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintKind {
    Progress,
    ConfirmationRequired,
    Result,
}

pub struct Hint<'a> {
    pub kind: HintKind,
    pub text: &'a str,
}

/// Target bounds in physical virtual-desktop pixels. Right and bottom are exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// What the wolf companion next to the hint label is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WolfState {
    /// Ready for an instruction.
    Idle,
    Listening,
    /// Thinking or working without a target on screen.
    Working,
    /// Outlining the control it is about to use.
    Targeting,
    /// Waiting for the user to answer a confirmation in trusted UI. Only a hint.
    Asking,
    Done,
    /// The user did not confirm, so nothing was done.
    NotConfirmed,
    /// The user or a check stopped the run.
    Stopped,
    Error,
}

impl WolfState {
    pub const ALL: [Self; 9] = [
        Self::Idle,
        Self::Listening,
        Self::Working,
        Self::Targeting,
        Self::Asking,
        Self::Done,
        Self::NotConfirmed,
        Self::Stopped,
        Self::Error,
    ];

    /// The wolf shown when a caller passes only a hint. A result hint can report
    /// success or failure, so it gets the neutral wolf rather than a guess.
    pub fn for_hint(kind: HintKind, has_target: bool) -> Self {
        match kind {
            HintKind::Progress if has_target => Self::Targeting,
            HintKind::Progress => Self::Working,
            HintKind::ConfirmationRequired => Self::Asking,
            HintKind::Result => Self::Idle,
        }
    }
}

/// One step of a guide the overlay annotates. Each step whose control is on screen
/// gets its number on a badge, earlier steps dimmed; the current step also gets a
/// highlight ring, an arrow from the label and its note beside the control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuideStep<'a> {
    /// Where the step's control is, or `None` while it is not on screen yet, such as
    /// an item in a menu that is still closed.
    pub target: Option<TargetRect>,
    /// A few words shown beside the control, such as "Open File".
    pub note: &'a str,
}

/// What the pill's Details link opens: the run it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Details {
    pub run: u64,
}

pub trait Overlay {
    fn show(&mut self, hint: Hint<'_>);

    fn show_target(&mut self, hint: Hint<'_>, _target: TargetRect) {
        self.show(hint);
    }

    /// Shows the hint with the wolf in `wolf`, outlining `target` when given.
    fn show_wolf(&mut self, _wolf: WolfState, hint: Hint<'_>, target: Option<TargetRect>) {
        match target {
            Some(target) => self.show_target(hint, target),
            None => self.show(hint),
        }
    }

    /// Shows an ending's hint with a Details link for `details`, which opens that
    /// run when the user clicks it. Only an ending shows one.
    fn show_ending(
        &mut self,
        wolf: WolfState,
        hint: Hint<'_>,
        target: Option<TargetRect>,
        _details: Option<Details>,
    ) {
        self.show_wolf(wolf, hint, target);
    }

    /// Shows the hint with a guide's annotated `steps`, the user on step `current`.
    /// An overlay without annotations outlines the current step's control.
    fn show_guide(
        &mut self,
        wolf: WolfState,
        hint: Hint<'_>,
        steps: &[GuideStep<'_>],
        current: usize,
    ) {
        let target = steps.get(current).and_then(|step| step.target);
        self.show_wolf(wolf, hint, target);
    }

    fn hide(&mut self);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_without_a_wolf_state_get_a_matching_wolf() {
        assert_eq!(
            WolfState::for_hint(HintKind::Progress, true),
            WolfState::Targeting
        );
        assert_eq!(
            WolfState::for_hint(HintKind::Progress, false),
            WolfState::Working
        );
        for has_target in [true, false] {
            assert_eq!(
                WolfState::for_hint(HintKind::ConfirmationRequired, has_target),
                WolfState::Asking
            );
            assert_eq!(
                WolfState::for_hint(HintKind::Result, has_target),
                WolfState::Idle
            );
        }
    }

    #[test]
    fn show_wolf_falls_back_to_the_plain_hint_methods() {
        #[derive(Default)]
        struct Recorder(Vec<(HintKind, String, Option<TargetRect>)>);
        impl Overlay for Recorder {
            fn show(&mut self, hint: Hint<'_>) {
                self.0.push((hint.kind, hint.text.into(), None));
            }
            fn show_target(&mut self, hint: Hint<'_>, target: TargetRect) {
                self.0.push((hint.kind, hint.text.into(), Some(target)));
            }
            fn hide(&mut self) {}
        }
        let target = TargetRect {
            left: 1,
            top: 2,
            right: 3,
            bottom: 4,
        };
        let mut overlay = Recorder::default();
        let hint = |text| Hint {
            kind: HintKind::Result,
            text,
        };
        overlay.show_wolf(WolfState::Done, hint("Done"), None);
        overlay.show_wolf(WolfState::Error, hint("Failed"), Some(target));
        assert_eq!(
            overlay.0,
            [
                (HintKind::Result, "Done".into(), None),
                (HintKind::Result, "Failed".into(), Some(target)),
            ]
        );
    }

    #[test]
    fn an_overlay_without_endings_falls_back_to_the_wolf_hint() {
        #[derive(Default)]
        struct Recorder(Vec<(WolfState, String)>);
        impl Overlay for Recorder {
            fn show(&mut self, _hint: Hint<'_>) {}
            fn show_wolf(&mut self, wolf: WolfState, hint: Hint<'_>, _target: Option<TargetRect>) {
                self.0.push((wolf, hint.text.into()));
            }
            fn hide(&mut self) {}
        }
        let mut overlay = Recorder::default();
        let hint = Hint {
            kind: HintKind::Result,
            text: "Done",
        };
        overlay.show_ending(WolfState::Done, hint, None, Some(Details { run: 3 }));
        assert_eq!(overlay.0, [(WolfState::Done, "Done".into())]);
    }

    #[test]
    fn an_overlay_without_annotations_outlines_the_current_guide_step() {
        #[derive(Default)]
        struct Recorder(Vec<(WolfState, String, Option<TargetRect>)>);
        impl Overlay for Recorder {
            fn show(&mut self, _hint: Hint<'_>) {}
            fn show_wolf(&mut self, wolf: WolfState, hint: Hint<'_>, target: Option<TargetRect>) {
                self.0.push((wolf, hint.text.into(), target));
            }
            fn hide(&mut self) {}
        }
        let file = TargetRect {
            left: 0,
            top: 0,
            right: 40,
            bottom: 20,
        };
        let steps = [
            GuideStep {
                target: Some(file),
                note: "Open File",
            },
            GuideStep {
                target: None,
                note: "Choose \"Save as\"",
            },
        ];
        let hint = Hint {
            kind: HintKind::ConfirmationRequired,
            text: "In the File menu",
        };
        let mut overlay = Recorder::default();
        overlay.show_guide(WolfState::Targeting, hint, &steps, 0);
        let hint = Hint {
            kind: HintKind::ConfirmationRequired,
            text: "In the File menu",
        };
        overlay.show_guide(WolfState::Targeting, hint, &steps, 1);
        assert_eq!(
            overlay.0,
            [
                (WolfState::Targeting, "In the File menu".into(), Some(file)),
                (WolfState::Targeting, "In the File menu".into(), None),
            ]
        );
    }
}
