//! Guide mode in the tray: "where is X" outlines the control and says where it is.
//! It reads the window and never acts on it; only "open it" after a menu answer opens
//! that menu, through the normal instruction loop.

use crate::shell::{PendingClarification, StepResult};
use zipline::{
    commands::guide::{self, Located},
    core::contract::{Scope, StepOutcome},
    verification::contract::Verification,
};

pub(crate) enum Guided {
    /// The answer to show, with the control to outline. Nothing was acted on.
    Shown(Box<StepResult>),
    /// The user asked to open the menu `menu` that holds `item`.
    OpenMenu { menu: String, item: String },
}

/// Answer a guide-mode instruction, or an "open it" reply to a guide answer that named a
/// menu. Returns `None` for anything else, so the instruction runs as usual.
pub(crate) fn intercept(
    scope: &mut dyn Scope,
    command: &str,
    spoken: bool,
    pending: Option<&PendingClarification>,
) -> Option<Guided> {
    let (request, original) = match guide::parse(command) {
        Some(request) => (request, command),
        None => {
            let pending = pending.filter(|_| guide::is_open_reply(command))?;
            let request = guide::parse(&pending.original_command)?;
            (
                guide::GuideRequest {
                    open_menu: true,
                    ..request
                },
                pending.original_command.as_str(),
            )
        }
    };
    let snapshot = scope.snapshot();
    let located = guide::locate(&request.target, &snapshot);
    if let Located::InMenu { menu } = &located
        && request.open_menu
    {
        return Some(Guided::OpenMenu {
            menu: menu.name.trim().to_string(),
            item: request.target,
        });
    }
    let shown = StepOutcome::Completed(Verification::Verified);
    let (outcome, outlined, clarification) = match &located {
        Located::Here(element) => (shown, Some(element.reference), None),
        Located::InMenu { menu } => (
            shown,
            Some(menu.reference),
            Some(PendingClarification {
                original_command: original.to_string(),
                spoken,
                remaining: String::new(),
            }),
        ),
        Located::Several(_) => (StepOutcome::Ambiguous, None, None),
        Located::Missing(_) | Located::Unreadable => (StepOutcome::Unmatched, None, None),
    };
    let message = guide::message(&request.target, &located);
    let bounds = outlined.and_then(|element| scope.bounds(element));
    Some(Guided::Shown(Box::new(StepResult {
        outcome,
        message,
        clarification,
        confirmation: None,
        executed_any: false,
        bounds,
        dialog: None,
    })))
}

#[cfg(test)]
mod tests {
    use crate::shell::{Presenter, Preview, StepResult, execute_command_in_window};
    use std::time::Duration;
    use zipline::{
        actions::contract::{Action, ActionError, Operation, Receipt, Route},
        core::contract::{Scope, StepOutcome},
        uia::contract::{
            Bounds, ChangeKind, Element, ElementRef, Role, Snapshot, TreeQuality, UiEvent,
            UiEvents, UiReader,
        },
        verification::contract::Verification,
    };

    const FILE: u64 = 1;
    const SETTINGS: u64 = 5;

    fn place(id: u64) -> Bounds {
        let left = id as i32 * 100;
        Bounds {
            left,
            top: 10,
            right: left + 60,
            bottom: 40,
        }
    }

    /// A Notepad-like window that records everything done to it.
    #[derive(Default)]
    struct Window {
        executed: Vec<Action>,
        event: Option<UiEvent>,
    }

    impl UiReader for Window {
        fn snapshot(&mut self) -> Snapshot {
            let item = |id, role, name: &str| Element {
                reference: ElementRef { snapshot: 1, id },
                role,
                name: name.into(),
            };
            Snapshot {
                version: 1,
                quality: TreeQuality::Usable,
                elements: vec![
                    item(FILE, Role::Other, "File"),
                    item(2, Role::Other, "Edit"),
                    item(3, Role::Other, "View"),
                    item(4, Role::Edit, "Text editor"),
                    item(SETTINGS, Role::Button, "Settings"),
                    item(6, Role::Button, "Delete draft"),
                ],
            }
        }

        fn bounds(&mut self, element: ElementRef) -> Option<Bounds> {
            Some(place(element.id))
        }
    }

    impl UiEvents for Window {
        fn discard_pending(&mut self) {}

        fn next_event(&mut self, _timeout: Duration) -> Option<UiEvent> {
            self.event.take()
        }
    }

    impl Scope for Window {
        fn execute(&mut self, action: &Action, _route: Route) -> Result<Receipt, ActionError> {
            self.executed.push(action.clone());
            let expected = UiEvent {
                source: action.target,
                kind: ChangeKind::Invoked,
            };
            self.event = Some(expected);
            Ok(Receipt { expected })
        }
    }

    #[derive(Default)]
    struct Shown(Vec<Preview>);

    impl Presenter for Shown {
        fn about_to_act(&mut self, preview: &Preview) -> bool {
            self.0.push(preview.clone());
            true
        }
    }

    fn run(
        window: &mut Window,
        shown: &mut Shown,
        command: &str,
        pending: Option<&crate::shell::PendingClarification>,
    ) -> StepResult {
        execute_command_in_window(
            window,
            shown,
            command,
            false,
            pending,
            None,
            None,
            Duration::from_millis(50),
        )
    }

    #[test]
    fn where_is_outlines_the_control_and_acts_on_nothing() {
        let (mut window, mut shown) = (Window::default(), Shown::default());
        let result = run(
            &mut window,
            &mut shown,
            "where is the Settings button?",
            None,
        );
        assert_eq!(result.message, "Here is \"Settings\".");
        assert_eq!(result.bounds, Some(place(SETTINGS)));
        assert_eq!(
            result.outcome,
            StepOutcome::Completed(Verification::Verified)
        );
        assert!(!result.executed_any);
        assert!(result.confirmation.is_none());
        assert!(window.executed.is_empty(), "guide mode must never execute");
        assert!(
            shown.0.is_empty(),
            "no action preview: nothing is about to run"
        );
    }

    #[test]
    fn pointing_at_a_risky_control_neither_asks_nor_acts() {
        let (mut window, mut shown) = (Window::default(), Shown::default());
        let result = run(
            &mut window,
            &mut shown,
            "show me where Delete draft is",
            None,
        );
        assert_eq!(result.message, "Here is \"Delete draft\".");
        assert_eq!(result.bounds, Some(place(6)));
        assert!(result.confirmation.is_none());
        assert!(window.executed.is_empty());
    }

    #[test]
    fn a_closed_menu_item_names_its_menu_and_opens_it_only_when_asked() {
        let (mut window, mut shown) = (Window::default(), Shown::default());
        let result = run(&mut window, &mut shown, "show me where Save as is", None);
        assert_eq!(
            result.message,
            "\"Save as\" is in the File menu. Say \"open it\" to open File."
        );
        assert_eq!(result.bounds, Some(place(FILE)));
        assert!(window.executed.is_empty());
        let pending = result
            .clarification
            .expect("an open-it follow-up is remembered");

        let opened = run(&mut window, &mut shown, "open it", Some(&pending));
        assert_eq!(opened.message, "Opened File. \"Save as\" is in this menu.");
        assert_eq!(
            window.executed,
            [Action {
                target: ElementRef {
                    snapshot: 1,
                    id: FILE
                },
                operation: Operation::Invoke,
            }],
            "only the menu opener is clicked"
        );
        assert_eq!(shown.0.len(), 1, "opening the menu is outlined first");
        assert_eq!(shown.0[0].bounds, Some(place(FILE)));
    }

    #[test]
    fn where_is_and_open_it_opens_only_the_menu() {
        let (mut window, mut shown) = (Window::default(), Shown::default());
        let result = run(
            &mut window,
            &mut shown,
            "where is Save as and open it",
            None,
        );
        assert_eq!(result.message, "Opened File. \"Save as\" is in this menu.");
        assert_eq!(window.executed.len(), 1);
        assert_eq!(window.executed[0].target.id, FILE);

        let (mut window, mut shown) = (Window::default(), Shown::default());
        let result = run(
            &mut window,
            &mut shown,
            "where is Settings and open it",
            None,
        );
        assert_eq!(result.message, "Here is \"Settings\".");
        assert!(
            window.executed.is_empty(),
            "a visible control is never clicked"
        );
    }

    #[test]
    fn open_it_without_a_guide_answer_is_an_ordinary_command() {
        let (mut window, mut shown) = (Window::default(), Shown::default());
        let result = run(&mut window, &mut shown, "open it", None);
        assert_eq!(result.outcome, StepOutcome::Unmatched);
        assert!(window.executed.is_empty());
    }

    #[test]
    fn no_match_says_so_with_the_closest_names_and_acts_on_nothing() {
        let (mut window, mut shown) = (Window::default(), Shown::default());
        let result = run(&mut window, &mut shown, "where is Setings", None);
        assert_eq!(result.outcome, StepOutcome::Unmatched);
        assert_eq!(
            result.message,
            "No \"Setings\" here. Closest: \"Settings\"."
        );
        assert_eq!(result.bounds, None);
        assert!(window.executed.is_empty());
    }
}
