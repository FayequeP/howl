//! Refusals that keep Howl from typing into a password field or reading what one
//! holds. [`PasswordGuard`] wraps an element executor and refuses setting or appending
//! a value. [`check_keys_into_focus`] judges a key press or paste aimed at the focused
//! control; it protects the field only once the key-press executor calls it.

use crate::{
    actions::{
        contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
        desktop::{Chord, Key},
    },
    commands::normalize_name,
    uia::contract::ElementRef,
};
use std::{error::Error, fmt};

/// What the user is told when an action would type into a password field.
pub const PASSWORD_REFUSAL: &str =
    "I don't type into password fields or read them. Please type your password yourself.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PasswordRefused;

impl fmt::Display for PasswordRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(PASSWORD_REFUSAL)
    }
}

impl Error for PasswordRefused {}

/// Tells whether a control is a password field (UI Automation `IsPassword`): `Some(true)`
/// for one, `Some(false)` for a control that is not, `None` when that cannot be read.
pub trait SecretFieldProbe {
    fn is_password(&mut self, target: ElementRef) -> Option<bool>;
}

impl<F: FnMut(ElementRef) -> Option<bool>> SecretFieldProbe for F {
    fn is_password(&mut self, target: ElementRef) -> Option<bool> {
        self(target)
    }
}

/// Typing replaces or extends the field's value, and appending reads it first.
pub fn touches_value(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::SetValue(_) | Operation::Append(_) | Operation::AppendSpoken(_)
    )
}

/// Refuses typing into a password field, and into a field that cannot be shown not to
/// be one. Clicking, toggling, selecting and scrolling never touch the value.
pub fn check_secret_field(
    is_password: Option<bool>,
    operation: &Operation,
) -> Result<(), PasswordRefused> {
    if touches_value(operation) && is_password != Some(false) {
        return Err(PasswordRefused);
    }
    Ok(())
}

/// A chord that puts text into the focused field: a character key on its own or with
/// Shift, the same with Ctrl+Alt (AltGr on many layouts), or a paste (Ctrl+V,
/// Ctrl+Shift+V, Shift+Insert).
pub fn types_or_pastes(chord: &Chord) -> bool {
    let character = matches!(
        chord.key,
        Key::Letter(_)
            | Key::Digit(_)
            | Key::Plus
            | Key::Minus
            | Key::Comma
            | Key::Period
            | Key::Space
    );
    let modifiers = chord.modifiers;
    let typed = character && modifiers.ctrl == modifiers.alt;
    let pasted = (chord.key == Key::Letter('V') && modifiers.ctrl && !modifiers.alt)
        || (chord.key == Key::Insert && modifiers.shift && !modifiers.ctrl && !modifiers.alt);
    typed || pasted
}

/// For the key-press path: refuses a chord that types or pastes into the focused
/// control when that control is a password field or cannot be shown not to be one.
/// `focused_is_password` is UI Automation's `IsPassword` for the focused element.
/// Keys that cannot be parsed are refused too.
pub fn check_keys_into_focus(
    keys: &str,
    focused_is_password: Option<bool>,
) -> Result<(), PasswordRefused> {
    let Ok(chord) = keys.parse::<Chord>() else {
        return Err(PasswordRefused);
    };
    check_chord_into_focus(&chord, focused_is_password)
}

/// [`check_keys_into_focus`] for an already parsed chord.
pub fn check_chord_into_focus(
    chord: &Chord,
    focused_is_password: Option<bool>,
) -> Result<(), PasswordRefused> {
    if types_or_pastes(chord) && focused_is_password != Some(false) {
        return Err(PasswordRefused);
    }
    Ok(())
}

/// A control or menu item that puts text into the focused control: any paste, and
/// inserting, typing or filling in.
pub fn puts_text(name: &str) -> bool {
    let name = normalize_name(name);
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    words.iter().any(|word| word.starts_with("paste"))
        || words.first().is_some_and(|first| {
            ["insert", "type", "autotype", "autofill", "fill", "emoji"].contains(first)
        })
}

/// For a click, toggle or select on a control named `name`: refuses one that puts
/// text into the focused control, such as a Paste button or an open menu's Paste item,
/// when the focused control is a password field or cannot be shown not to be one.
/// `focused_is_password` is read only when the control puts text.
pub fn check_click_into_focus(
    name: &str,
    operation: &Operation,
    focused_is_password: impl FnOnce() -> Option<bool>,
) -> Result<(), PasswordRefused> {
    let clicks = matches!(
        operation,
        Operation::Invoke | Operation::DoubleClick | Operation::Toggle | Operation::Select
    );
    if clicks && puts_text(name) && focused_is_password() != Some(false) {
        return Err(PasswordRefused);
    }
    Ok(())
}

/// An executor that refuses to type into password fields before the inner executor
/// sees the action.
pub struct PasswordGuard<E, P> {
    inner: E,
    probe: P,
    refused: Option<PasswordRefused>,
}

impl<E: ActionExecutor, P: SecretFieldProbe> PasswordGuard<E, P> {
    pub fn new(inner: E, probe: P) -> Self {
        Self {
            inner,
            probe,
            refused: None,
        }
    }

    /// The refusal behind the last failed action, so the caller can say why.
    pub fn take_refusal(&mut self) -> Option<PasswordRefused> {
        self.refused.take()
    }

    pub fn inner(&self) -> &E {
        &self.inner
    }
}

impl<E: ActionExecutor, P: SecretFieldProbe> ActionExecutor for PasswordGuard<E, P> {
    fn is_simulated(&self) -> bool {
        self.inner.is_simulated()
    }

    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.refused = None;
        if touches_value(&action.operation) {
            let is_password = self.probe.is_password(action.target);
            if let Err(refused) = check_secret_field(is_password, &action.operation) {
                self.refused = Some(refused);
                return Err(ActionError::Unavailable);
            }
        }
        self.inner.execute(action, route)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uia::contract::{ChangeKind, UiEvent};

    #[derive(Default)]
    struct Recorder {
        executed: Vec<Action>,
    }

    impl ActionExecutor for Recorder {
        fn execute(&mut self, action: &Action, _route: Route) -> Result<Receipt, ActionError> {
            self.executed.push(action.clone());
            Ok(Receipt {
                expected: UiEvent {
                    source: action.target,
                    kind: ChangeKind::ValueChanged,
                },
            })
        }
    }

    const PASSWORD: ElementRef = ElementRef { snapshot: 1, id: 1 };
    const USER_NAME: ElementRef = ElementRef { snapshot: 1, id: 2 };
    const UNREADABLE: ElementRef = ElementRef { snapshot: 1, id: 3 };

    fn guard() -> PasswordGuard<Recorder, impl FnMut(ElementRef) -> Option<bool>> {
        PasswordGuard::new(Recorder::default(), |target: ElementRef| match target {
            PASSWORD => Some(true),
            USER_NAME => Some(false),
            _ => None,
        })
    }

    fn typing() -> [Operation; 3] {
        [
            Operation::SetValue("hunter2".into()),
            Operation::Append("hunter2".into()),
            Operation::AppendSpoken("hunter two".into()),
        ]
    }

    #[test]
    fn typing_into_a_password_field_is_refused_before_the_executor_runs() {
        let mut guard = guard();
        for operation in typing() {
            let action = Action {
                target: PASSWORD,
                operation: operation.clone(),
            };
            assert_eq!(
                guard.execute(&action, Route::ForegroundAllowed),
                Err(ActionError::Unavailable),
                "{operation:?}"
            );
            assert_eq!(guard.take_refusal(), Some(PasswordRefused));
        }
        assert!(guard.inner().executed.is_empty());
        assert_eq!(PasswordRefused.to_string(), PASSWORD_REFUSAL);
    }

    #[test]
    fn a_field_that_cannot_be_shown_not_to_be_a_password_is_refused() {
        let mut guard = guard();
        for operation in typing() {
            let action = Action {
                target: UNREADABLE,
                operation,
            };
            assert!(guard.execute(&action, Route::BackgroundOnly).is_err());
            assert_eq!(guard.take_refusal(), Some(PasswordRefused));
        }
        assert!(guard.inner().executed.is_empty());
    }

    #[test]
    fn ordinary_fields_and_non_typing_actions_pass_through() {
        let mut guard = guard();
        for operation in typing() {
            let action = Action {
                target: USER_NAME,
                operation,
            };
            assert!(guard.execute(&action, Route::BackgroundOnly).is_ok());
            assert_eq!(guard.take_refusal(), None);
        }
        for operation in [
            Operation::Invoke,
            Operation::Toggle,
            Operation::Select,
            Operation::Scroll { lines: 1 },
        ] {
            for target in [PASSWORD, UNREADABLE] {
                let action = Action {
                    target,
                    operation: operation.clone(),
                };
                assert!(guard.execute(&action, Route::BackgroundOnly).is_ok());
                assert_eq!(guard.take_refusal(), None);
            }
        }
        assert_eq!(guard.inner().executed.len(), 3 + 4 * 2);
    }

    #[test]
    fn typing_or_pasting_keys_into_a_password_field_is_refused() {
        for keys in [
            "h",
            "shift+h",
            "2",
            "shift+2",
            "space",
            "period",
            "minus",
            "ctrl+alt+q",
            "ctrl+v",
            "ctrl+shift+v",
            "shift+insert",
        ] {
            for focused in [Some(true), None] {
                assert_eq!(
                    check_keys_into_focus(keys, focused),
                    Err(PasswordRefused),
                    "{keys} {focused:?}"
                );
            }
            assert_eq!(check_keys_into_focus(keys, Some(false)), Ok(()), "{keys}");
        }
        assert_eq!(
            check_keys_into_focus("not a key", Some(false)),
            Err(PasswordRefused)
        );
    }

    #[test]
    fn keys_that_do_not_type_or_paste_pass_a_password_field() {
        for keys in [
            "enter",
            "tab",
            "shift+tab",
            "escape",
            "backspace",
            "delete",
            "left",
            "home",
            "ctrl+a",
            "ctrl+c",
            "ctrl+z",
            "alt+f4",
            "alt+v",
            "f5",
            "insert",
            "ctrl+insert",
        ] {
            for focused in [Some(true), None, Some(false)] {
                assert_eq!(check_keys_into_focus(keys, focused), Ok(()), "{keys}");
            }
        }
    }

    #[test]
    fn the_probe_is_not_consulted_for_actions_that_do_not_touch_the_value() {
        let mut asked = 0;
        let mut guard = PasswordGuard::new(Recorder::default(), |_: ElementRef| {
            asked += 1;
            Some(true)
        });
        let action = Action {
            target: PASSWORD,
            operation: Operation::Invoke,
        };
        assert!(guard.execute(&action, Route::BackgroundOnly).is_ok());
        drop(guard);
        assert_eq!(asked, 0);
    }

    #[test]
    fn a_click_that_puts_text_is_refused_unless_the_focus_is_known_not_to_be_a_password() {
        for operation in [Operation::Invoke, Operation::Toggle, Operation::Select] {
            for name in ["Paste", "Paste as plain text", "Insert emoji", "Autofill"] {
                for focus in [Some(true), None] {
                    assert_eq!(
                        check_click_into_focus(name, &operation, || focus),
                        Err(PasswordRefused),
                        "{name} {operation:?} {focus:?}"
                    );
                }
                assert_eq!(
                    check_click_into_focus(name, &operation, || Some(false)),
                    Ok(())
                );
            }
        }
        let never_read = || -> Option<bool> { panic!("the focus is read only for a paste") };
        assert_eq!(
            check_click_into_focus("Save", &Operation::Invoke, never_read),
            Ok(())
        );
        assert_eq!(
            check_click_into_focus("Paste", &Operation::SetValue("x".into()), || None),
            Ok(()),
            "typing into a field is the typing guard's job"
        );
    }
}
