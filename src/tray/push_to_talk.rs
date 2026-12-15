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
    Working,
    Done,
    NeedsInput,
}

pub enum Event {
    Pressed,
    CaptureStarted,
    Released,
    Finished(Option<StepOutcome>),
    Dismissed,
}

impl Status {
    pub fn update(&mut self, event: Event) -> bool {
        let next = match (*self, event) {
            (Self::Hidden | Self::Done | Self::NeedsInput, Event::Pressed) => Self::Starting,
            (Self::Starting, Event::CaptureStarted) => Self::Listening,
            (Self::Listening, Event::Released) => Self::Working,
            (
                Self::Working,
                Event::Finished(Some(StepOutcome::Completed(Verification::Verified))),
            ) => Self::Done,
            (Self::Starting | Self::Listening | Self::Working, Event::Finished(_)) => {
                Self::NeedsInput
            }
            (Self::Done | Self::NeedsInput, Event::Dismissed) => Self::Hidden,
            _ => return false,
        };
        *self = next;
        true
    }

    pub fn hint<'a>(self, detail: Option<&'a str>) -> Option<Hint<'a>> {
        match self {
            Self::Hidden | Self::Starting => None,
            Self::Listening => Some(Hint {
                kind: HintKind::Progress,
                text: "Listening",
            }),
            Self::Working => Some(Hint {
                kind: HintKind::Progress,
                text: "Working",
            }),
            Self::Done => Some(Hint {
                kind: HintKind::Result,
                text: "Done",
            }),
            Self::NeedsInput => Some(Hint {
                kind: HintKind::ConfirmationRequired,
                text: detail
                    .filter(|text| !text.is_empty())
                    .unwrap_or("Needs your input"),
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
    fn unavailable_capture_offers_input_without_claiming_to_listen() {
        let mut status = Status::default();
        assert!(status.update(Event::Pressed));
        assert!(status.hint(None).is_none());
        assert!(status.update(Event::Finished(None)));
        assert_eq!(status.hint(None).unwrap().text, "Needs your input");
    }
}
