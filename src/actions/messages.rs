//! Window messages that stand in for a UI Automation pattern a classic Win32 control
//! does not have. They carry no keys, so a shortcut with modifiers is never one of
//! them.

use super::contract::Operation;

/// A classic control a window message can stand in for, read from its native window
/// class and style.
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
    /// The notification a real click sends the parent, `WM_COMMAND` with
    /// `BN_CLICKED`, after a check box is set to its toggled state.
    Click,
    /// `WM_SETTEXT` with the text to show.
    SetText(String),
}

/// `BS_TYPEMASK`: the low nibble of a button's style is the kind of button it is.
const BS_TYPE_MASK: u32 = 0x0000_000f;
const BS_PUSHBUTTON: u32 = 0x0000_0000;
const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
const BS_CHECKBOX: u32 = 0x0000_0002;
const BS_AUTOCHECKBOX: u32 = 0x0000_0003;

/// The classic control a window of `class` and `style` is, when a window message can
/// stand in for its missing pattern. The native window class decides, never the UI
/// Automation control type: a provider may report any type for any window, and a
/// message reaches the window, not the accessible element.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn classic_control(class: &str, style: u32) -> Option<MessagedControl> {
    if class.eq_ignore_ascii_case("Edit") {
        return Some(MessagedControl::Edit);
    }
    if !class.eq_ignore_ascii_case("Button") {
        return None;
    }
    match style & BS_TYPE_MASK {
        BS_PUSHBUTTON | BS_DEFPUSHBUTTON => Some(MessagedControl::Button),
        BS_CHECKBOX | BS_AUTOCHECKBOX => Some(MessagedControl::CheckBox),
        _ => None,
    }
}

/// Whether a check box of `style` changes its own state when clicked (`BS_AUTO*`). A
/// manual box leaves the change to its app, which makes it when it handles the
/// notification.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn check_box_toggles_itself(style: u32) -> bool {
    style & BS_TYPE_MASK == BS_AUTOCHECKBOX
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
    fn classic_controls_come_from_the_window_class() {
        use MessagedControl::{Button, CheckBox, Edit};
        assert_eq!(classic_control("Button", BS_PUSHBUTTON), Some(Button));
        assert_eq!(classic_control("Button", BS_DEFPUSHBUTTON), Some(Button));
        assert_eq!(classic_control("Button", BS_CHECKBOX), Some(CheckBox));
        assert_eq!(classic_control("Button", BS_AUTOCHECKBOX), Some(CheckBox));
        assert_eq!(classic_control("button", BS_AUTOCHECKBOX), Some(CheckBox));
        assert_eq!(classic_control("Edit", 0), Some(Edit));
        assert_eq!(classic_control("edit", 0x0004), Some(Edit), "ES_MULTILINE");
        assert!(check_box_toggles_itself(BS_AUTOCHECKBOX));
        assert!(!check_box_toggles_itself(BS_CHECKBOX));
        for (class, style) in [
            ("Static", 0),
            ("RichEdit50W", 0),
            ("HowlProbeCustomControl", 0),
            ("Button", 0x0004),
            ("Button", 0x0007),
            ("Button", 0x000b),
        ] {
            assert_eq!(classic_control(class, style), None, "{class} {style:#x}");
        }
    }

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
