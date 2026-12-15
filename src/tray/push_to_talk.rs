use zipline::{
    core::contract::StepOutcome,
    overlay::contract::{Hint, HintKind},
    verification::contract::Verification,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Hidden,
    Starting,
    Listening,
    /// The typed box is open and nothing is running.
    Typing,
    Working,
    Done,
    NeedsInput,
}

pub enum Event {
    Pressed,
    CaptureStarted,
    Released,
    /// The typed box opened, on its own or in place of listening.
    TypingOpened,
    /// A typed instruction was sent to run.
    Submitted,
    /// The user approved the action that was waiting for confirmation.
    Approved,
    Finished(Option<StepOutcome>),
    /// The user stopped a command that had not started to act.
    Stopped,
    Dismissed,
}

impl Status {
    pub fn update(&mut self, event: Event) -> bool {
        let next = match (*self, event) {
            (Self::Hidden | Self::Done | Self::NeedsInput | Self::Typing, Event::Pressed) => {
                Self::Starting
            }
            (Self::Starting, Event::CaptureStarted) => Self::Listening,
            (Self::Listening, Event::Released) => Self::Working,
            (
                Self::Hidden | Self::Done | Self::NeedsInput | Self::Starting | Self::Listening,
                Event::TypingOpened,
            ) => Self::Typing,
            (Self::Typing, Event::Submitted) | (Self::NeedsInput, Event::Approved) => Self::Working,
            (
                Self::Working,
                Event::Finished(Some(StepOutcome::Completed(Verification::Verified))),
            ) => Self::Done,
            (
                Self::Starting | Self::Listening | Self::Working,
                Event::Finished(_) | Event::Stopped,
            ) => Self::NeedsInput,
            (Self::Done | Self::NeedsInput | Self::Typing, Event::Dismissed) => Self::Hidden,
            _ => return false,
        };
        *self = next;
        true
    }

    /// A command is listening or running, so the stop key applies.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Starting | Self::Listening | Self::Working)
    }

    pub fn hint<'a>(self, detail: Option<&'a str>) -> Option<Hint<'a>> {
        let detail = detail.filter(|text| !text.is_empty());
        match self {
            Self::Hidden | Self::Starting | Self::Typing => None,
            Self::Listening => Some(Hint {
                kind: HintKind::Progress,
                text: "Listening",
            }),
            Self::Working => Some(Hint {
                kind: HintKind::Progress,
                text: detail.unwrap_or("Working"),
            }),
            Self::Done => Some(Hint {
                kind: HintKind::Result,
                text: detail.unwrap_or("Done"),
            }),
            Self::NeedsInput => Some(Hint {
                kind: HintKind::ConfirmationRequired,
                text: detail.unwrap_or("Needs your input"),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zipline::safety::contract::Impact;

    fn begin(status: &mut Status) {
        assert!(status.update(Event::Pressed));
        assert!(!status.update(Event::Pressed));
        assert!(status.update(Event::CaptureStarted));
        assert_eq!(status.hint(None).unwrap().text, "Listening");
        assert!(status.update(Event::Released));
        assert_eq!(status.hint(None).unwrap().text, "Working");
        assert!(!status.update(Event::Pressed));
    }

    #[test]
    fn a_verified_voice_command_is_done_and_can_be_dismissed() {
        let mut status = Status::default();
        begin(&mut status);
        assert!(status.update(Event::Finished(Some(StepOutcome::Completed(
            Verification::Verified
        )))));
        assert_eq!(status.hint(None).unwrap().text, "Done");
        assert!(status.update(Event::Dismissed));
        assert!(status.hint(None).is_none());
    }

    #[test]
    fn only_verified_commands_complete_without_input() {
        for outcome in [
            None,
            Some(StepOutcome::NeedsConfirmation(Impact::Delete)),
            Some(StepOutcome::Unmatched),
            Some(StepOutcome::Ambiguous),
            Some(StepOutcome::Completed(Verification::Unknown)),
        ] {
            let mut status = Status::default();
            begin(&mut status);
            assert!(status.update(Event::Finished(outcome)));
            assert_eq!(status.hint(None).unwrap().text, "Needs your input");
            assert_eq!(
                status
                    .hint(Some("Which one: \"A\" or \"B\"?"))
                    .unwrap()
                    .text,
                "Which one: \"A\" or \"B\"?"
            );
            assert!(status.update(Event::Pressed));
        }
    }

    #[test]
    fn a_typed_command_shows_what_it_is_doing_and_ends_done_only_when_verified() {
        let mut status = Status::default();
        assert!(status.update(Event::TypingOpened));
        assert!(status.hint(None).is_none());
        assert!(!status.is_active());
        assert!(status.update(Event::Submitted));
        assert!(status.is_active());
        assert_eq!(status.hint(None).unwrap().text, "Working");
        let preview = status.hint(Some("Clicking \"Save\"")).unwrap();
        assert_eq!(preview.kind, HintKind::Progress);
        assert_eq!(preview.text, "Clicking \"Save\"");
        assert!(status.update(Event::Finished(Some(StepOutcome::Completed(
            Verification::Verified
        )))));
        let done = status.hint(Some("Done: clicked \"Save\".")).unwrap();
        assert_eq!(done.kind, HintKind::Result);
        assert_eq!(done.text, "Done: clicked \"Save\".");

        let mut status = Status::Typing;
        assert!(status.update(Event::Submitted));
        assert!(status.update(Event::Finished(Some(StepOutcome::Completed(
            Verification::Unknown
        )))));
        let unconfirmed = status
            .hint(Some("Sent to \"Save\", but no change was confirmed."))
            .unwrap();
        assert_eq!(unconfirmed.kind, HintKind::ConfirmationRequired);
    }

    #[test]
    fn an_approved_action_goes_back_to_working_and_can_end_done() {
        let mut status = Status::default();
        begin(&mut status);
        assert!(
            status.update(Event::Finished(Some(StepOutcome::NeedsConfirmation(
                Impact::Delete
            ))))
        );
        assert!(status.update(Event::Approved));
        assert_eq!(status.hint(None).unwrap().text, "Working");
        assert!(status.update(Event::Finished(Some(StepOutcome::Completed(
            Verification::Verified
        )))));
        assert_eq!(status.hint(None).unwrap().text, "Done");
        assert!(!status.update(Event::Approved));
    }

    #[test]
    fn stop_ends_listening_or_working_and_does_nothing_at_rest() {
        for reach in [0, 1, 2] {
            let mut status = Status::default();
            assert!(status.update(Event::Pressed));
            if reach > 0 {
                assert!(status.update(Event::CaptureStarted));
            }
            if reach > 1 {
                assert!(status.update(Event::Released));
            }
            assert!(status.is_active());
            assert!(status.update(Event::Stopped));
            assert!(!status.is_active());
            assert_eq!(status.hint(Some("Stopped.")).unwrap().text, "Stopped.");
            assert!(status.update(Event::Dismissed));
        }
        for mut status in [Status::Hidden, Status::Typing, Status::Done] {
            assert!(!status.update(Event::Stopped));
        }
    }

    #[test]
    fn a_tap_or_missing_voice_opens_typing_but_a_running_command_does_not() {
        for reach in [0, 1] {
            let mut status = Status::default();
            assert!(status.update(Event::Pressed));
            if reach > 0 {
                assert!(status.update(Event::CaptureStarted));
            }
            assert!(status.update(Event::TypingOpened));
            assert_eq!(status, Status::Typing);
        }
        let mut status = Status::Working;
        assert!(!status.update(Event::TypingOpened));
        let mut status = Status::Typing;
        assert!(status.update(Event::Pressed));
        assert_eq!(status, Status::Starting);
        let mut status = Status::Typing;
        assert!(status.update(Event::Dismissed));
        assert_eq!(status, Status::Hidden);
    }

    #[test]
    fn unavailable_capture_offers_input_without_claiming_to_listen() {
        let mut status = Status::default();
        assert!(status.update(Event::Pressed));
        assert!(status.hint(None).is_none());
        assert!(status.update(Event::Finished(None)));
        assert_eq!(status.hint(None).unwrap().text, "Needs your input");
    }
}
