//! Window messages that stand in for a UI Automation pattern a classic Win32 control
//! does not have. They carry no keys, so a shortcut with modifiers is never one of
//! them.

use super::contract::Operation;

/// A classic control a window message can stand in for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum MessagedControl {
    Button,
    CheckBox,
    Edit,
}

/// What a window message asks a control to do.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum WindowMessage {
    /// `BM_CLICK`: the control clicks itself and notifies its parent, as a pointer
    /// click would.
    Click,
    /// `WM_SETTEXT` with the text to show.
    SetText(String),
}

/// The window message for `control` when UI Automation has no pattern for `operation`,
/// or `None` when a message cannot carry it. Only button-like controls and text boxes
/// are covered, and no message carries a key.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn window_message(
    control: MessagedControl,
    operation: &Operation,
) -> Option<WindowMessage> {
    match (control, operation) {
        (
            MessagedControl::Button | MessagedControl::CheckBox,
            Operation::Invoke | Operation::Toggle,
        ) => Some(WindowMessage::Click),
        (MessagedControl::Edit, Operation::SetValue(text)) => {
            Some(WindowMessage::SetText(text.clone()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::contract::ExplorerCommand;

    #[test]
    fn buttons_and_check_boxes_click_and_edits_get_text() {
        for control in [MessagedControl::Button, MessagedControl::CheckBox] {
            assert_eq!(
                window_message(control, &Operation::Invoke),
                Some(WindowMessage::Click)
            );
            assert_eq!(
                window_message(control, &Operation::Toggle),
                Some(WindowMessage::Click)
            );
        }
        assert_eq!(
            window_message(MessagedControl::Edit, &Operation::SetValue("hello".into())),
            Some(WindowMessage::SetText("hello".into()))
        );
    }

    #[test]
    fn window_messages_never_carry_keys() {
        // Keys and chords are `DesktopAction::Press`, played by the desktop executor
        // under its foreground lease and chord rules; this layer carries only a
        // control click or a text set, so no modifier shortcut can be posted.
        let operations = [
            Operation::Invoke,
            Operation::SetValue("x".into()),
            Operation::Append("x".into()),
            Operation::AppendSpoken("x".into()),
            Operation::Toggle,
            Operation::Select,
            Operation::Scroll { lines: 1 },
            Operation::Explorer(ExplorerCommand::CreateFolder("x".into())),
        ];
        for control in [
            MessagedControl::Button,
            MessagedControl::CheckBox,
            MessagedControl::Edit,
        ] {
            let carried: Vec<_> = operations
                .iter()
                .filter_map(|operation| {
                    window_message(control, operation).map(|message| (operation, message))
                })
                .collect();
            assert!(!carried.is_empty(), "{control:?} carries something");
            for (operation, message) in carried {
                assert!(
                    matches!(
                        operation,
                        Operation::Invoke | Operation::Toggle | Operation::SetValue(_)
                    ),
                    "{operation:?} became {message:?}"
                );
            }
        }
    }

    #[test]
    fn other_operations_are_left_to_the_foreground_path() {
        for control in [
            MessagedControl::Button,
            MessagedControl::CheckBox,
            MessagedControl::Edit,
        ] {
            for operation in [
                Operation::Select,
                Operation::Scroll { lines: 3 },
                Operation::Append("more".into()),
                Operation::AppendSpoken("more".into()),
            ] {
                assert_eq!(window_message(control, &operation), None, "{operation:?}");
            }
        }
        assert_eq!(
            window_message(MessagedControl::Button, &Operation::SetValue("x".into())),
            None
        );
        assert_eq!(
            window_message(MessagedControl::Edit, &Operation::Invoke),
            None
        );
        assert_eq!(
            window_message(MessagedControl::Edit, &Operation::Toggle),
            None
        );
    }
}
