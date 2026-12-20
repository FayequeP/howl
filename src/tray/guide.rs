//! Guide mode in the tray: "where is X" outlines the control and says where it is.
//! It reads the window and never acts on it. Only "open it", after an answer that
//! outlined a menu, opens that same menu, through the normal instruction loop.

use crate::{
    activity_log::Typed,
    shell::{PendingClarification, StepResult},
};
use howlpc::{
    commands::guide::{self, GuideRequest, Located},
    core::contract::{Scope, StepOutcome},
    safety::contract::Proposal,
    uia::contract::{Bounds, Element, Snapshot},
};
use std::{
    thread,
    time::{Duration, Instant},
};

/// What a guide answer waits for from the user next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GuideFollowUp {
    /// The answer outlined the opener of the menu holding `item`. "open it" opens that
    /// opener: the one with this name that still opens a menu at these bounds.
    OpenMenu {
        menu: String,
        item: String,
        bounds: Bounds,
    },
    /// Several controls matched `target`; the reply says which one to point at.
    Choose { target: String },
}

/// A guide answer's steps as the overlay annotates them, the user on step `current`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tour {
    pub steps: Vec<TourStep>,
    pub current: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TourStep {
    /// Where the step's control is, or `None` while it is not on screen yet.
    pub bounds: Option<Bounds>,
    pub note: String,
}

impl Tour {
    /// The steps `notes` names, the first `bounds.len()` with their controls at
    /// `bounds`, the user on the last of those. `None` without a step to be on.
    pub(crate) fn new(notes: Vec<String>, bounds: &[Option<Bounds>]) -> Option<Self> {
        let steps: Vec<TourStep> = notes
            .into_iter()
            .enumerate()
            .map(|(index, note)| TourStep {
                bounds: bounds.get(index).copied().flatten(),
                note,
            })
            .collect();
        let current = bounds
            .len()
            .checked_sub(1)?
            .min(steps.len().checked_sub(1)?);
        Some(Self { steps, current })
    }
}

pub(crate) enum Guided {
    /// The answer to show, with the control to outline and the control it points at, if
    /// any. Nothing was acted on.
    Shown(Box<StepResult>, Option<Element>),
    /// Open the menu the answer outlined: `proposal` clicks its opener in `snapshot`.
    /// `menu` and `bounds` identify that opener again if the click needs approval first.
    OpenMenu {
        snapshot: Snapshot,
        proposal: Proposal,
        menu: String,
        item: String,
        bounds: Bounds,
    },
}

/// Answer a guide-mode instruction, or the user's reply to a guide answer. Returns
/// `None` for anything else, so the instruction runs as usual.
pub(crate) fn intercept(
    scope: &mut dyn Scope,
    command: &str,
    spoken: bool,
    pending: Option<&PendingClarification>,
) -> Option<Guided> {
    if let Some(request) = guide::parse(command) {
        return Some(answer(scope, command, spoken, request));
    }
    match pending.and_then(|pending| pending.guide.as_deref())? {
        GuideFollowUp::OpenMenu { menu, item, bounds } if guide::is_open_reply(command) => {
            Some(reopen(scope, menu, item, *bounds))
        }
        GuideFollowUp::OpenMenu { .. } => None,
        GuideFollowUp::Choose { target } => Some(choose(scope, command, spoken, target)),
    }
}

fn answer(scope: &mut dyn Scope, command: &str, spoken: bool, request: GuideRequest) -> Guided {
    let snapshot = scope.snapshot();
    let located = guide::locate(&request.target, &snapshot, |element| {
        scope.opens_menu(element)
    });
    let found = match &located {
        Located::Here(element) | Located::InMenu { menu: element } => Some((*element).clone()),
        _ => None,
    };
    let Some(found) = found else {
        let (outcome, guide) = match &located {
            Located::Several(_) => (
                StepOutcome::Ambiguous,
                Some(GuideFollowUp::Choose {
                    target: request.target.clone(),
                }),
            ),
            _ => (StepOutcome::Unmatched, None),
        };
        return shown(
            outcome,
            guide::message(&request.target, &located),
            None,
            follow_up(command, spoken, guide),
        );
    };
    let Some(bounds) = scope.bounds(found.reference) else {
        return shown(
            StepOutcome::Unmatched,
            guide::not_visible_message(&found),
            None,
            None,
        );
    };
    let message = guide::message(&request.target, &located);
    let tour = Tour::new(
        guide::step_notes(&request.target, &located),
        &[Some(bounds)],
    );
    if !matches!(located, Located::InMenu { .. }) {
        return pointed(shown(SHOWN, message, Some(bounds), None), found, tour);
    }
    if request.open_menu {
        return Guided::OpenMenu {
            proposal: guide::open_menu_proposal(&found),
            snapshot,
            menu: found.name.clone(),
            item: request.target,
            bounds,
        };
    }
    let guide = GuideFollowUp::OpenMenu {
        menu: found.name.clone(),
        item: request.target,
        bounds,
    };
    let answer = shown(
        SHOWN,
        message,
        Some(bounds),
        follow_up(command, spoken, Some(guide)),
    );
    pointed(answer, found, tour)
}

/// Where `item` is in the menu that just opened: among the controls that were not in
/// the window `before` it opened, the one named `item`, shortcut aside. A menu can show
/// before its items are listed, as a Windows 11 flyout fills in after it opens, so the
/// window is read again until it lists the item, `wait` runs out or the user `stopped`.
/// `None` when the menu does not list it, so step 2 never points at another control.
pub(crate) fn opened_item(
    scope: &mut dyn Scope,
    before: &Snapshot,
    item: &str,
    wait: Duration,
    stopped: &dyn Fn() -> bool,
) -> Option<Bounds> {
    let start = Instant::now();
    loop {
        if stopped() {
            return None;
        }
        let after = scope.snapshot();
        let shown: Vec<&Element> = after
            .elements
            .iter()
            .filter(|element| {
                !before
                    .elements
                    .iter()
                    .any(|old| old.role == element.role && old.name == element.name)
            })
            .collect();
        let found = guide::find_in_menu(item, &shown).map(|found| found.reference);
        if let Some(bounds) = found.and_then(|found| scope.bounds(found)) {
            return Some(bounds);
        }
        if start.elapsed() >= wait {
            return None;
        }
        thread::sleep(MENU_POLL);
    }
}

/// How often [`opened_item`] reads the window again while the menu fills in.
const MENU_POLL: Duration = Duration::from_millis(20);

/// The steps after the menu `menu` at `menu_bounds` opened: its opener, done, then
/// `item`, at `item_bounds` when the open menu lists it.
pub(crate) fn opened_menu_tour(
    menu: &str,
    menu_bounds: Bounds,
    item: &str,
    item_bounds: Option<Bounds>,
) -> Option<Tour> {
    Tour::new(
        guide::menu_step_notes(menu, item),
        &[Some(menu_bounds), item_bounds],
    )
}

/// "open it": open exactly the opener the answer outlined, or nothing.
fn reopen(scope: &mut dyn Scope, menu: &str, item: &str, bounds: Bounds) -> Guided {
    let snapshot = scope.snapshot();
    let same: Vec<Element> = snapshot
        .elements
        .iter()
        .filter(|element| {
            element.name == menu
                && scope.bounds(element.reference) == Some(bounds)
                && scope.opens_menu(element)
        })
        .cloned()
        .collect();
    match same.as_slice() {
        [opener] => Guided::OpenMenu {
            proposal: guide::open_menu_proposal(opener),
            snapshot,
            menu: menu.to_string(),
            item: item.to_string(),
            bounds,
        },
        _ => shown(
            StepOutcome::Unmatched,
            format!(
                "The {} menu is no longer where I pointed, so nothing was opened.",
                menu.trim().replace('&', "")
            ),
            None,
            None,
        ),
    }
}

/// The reply to "Say which one.": point at the control it names. It is never run as a
/// command.
fn choose(scope: &mut dyn Scope, reply: &str, spoken: bool, target: &str) -> Guided {
    let reply = guide::parse(reply).map_or_else(|| reply.trim().to_string(), |r| r.target);
    let snapshot = scope.snapshot();
    let picked = match guide::locate(target, &snapshot, |element| scope.opens_menu(element)) {
        Located::Several(candidates) => match guide::pick(&reply, &candidates).as_slice() {
            [one] => Some((*one).clone()),
            _ => None,
        },
        _ => None,
    };
    let Some(picked) = picked else {
        let request = GuideRequest {
            target: reply.clone(),
            open_menu: false,
        };
        return answer(scope, &format!("where is {reply}"), spoken, request);
    };
    let here = Located::Here(&picked);
    match scope.bounds(picked.reference) {
        Some(bounds) => pointed(
            shown(SHOWN, guide::message(&reply, &here), Some(bounds), None),
            picked.clone(),
            Tour::new(guide::step_notes(&reply, &here), &[Some(bounds)]),
        ),
        None => shown(
            StepOutcome::Unmatched,
            guide::not_visible_message(&picked),
            None,
            None,
        ),
    }
}

/// A guide answer that outlined its control. It ran nothing, so it is never Done.
const SHOWN: StepOutcome = StepOutcome::Shown;

fn follow_up(
    command: &str,
    spoken: bool,
    guide: Option<GuideFollowUp>,
) -> Option<PendingClarification> {
    guide.map(|guide| PendingClarification {
        earlier: Default::default(),
        original_command: command.to_string(),
        spoken,
        remaining: String::new(),
        guide: Some(Box::new(guide)),
        typed: Typed::default(),
    })
}

fn shown(
    outcome: StepOutcome,
    message: String,
    bounds: Option<Bounds>,
    clarification: Option<PendingClarification>,
) -> Guided {
    Guided::Shown(
        Box::new(StepResult {
            outcome,
            message,
            clarification,
            confirmation: None,
            executed_any: false,
            skipped_any: false,
            bounds,
            dialog: None,
            tour: None,
        }),
        None,
    )
}

/// The same answer, naming the control it points at and with the steps to annotate.
fn pointed(answer: Guided, control: Element, tour: Option<Tour>) -> Guided {
    match answer {
        Guided::Shown(mut result, _) => {
            result.tour = tour;
            Guided::Shown(result, Some(control))
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::{Tour, TourStep};
    use crate::{
        activity_log::{Entry, Typed},
        push_to_talk::{Event, Status},
        shell::{
            PendingClarification, Presenter, Preview, StepResult, execute_approved_in_window,
            execute_command_in_window,
        },
    };
    use howlpc::{
        actions::contract::{Action, ActionError, Operation, Receipt, Route},
        core::contract::{Planned, Proceed, Report, Scope, StepOutcome},
        overlay::contract::WolfState,
        uia::contract::{
            Bounds, ChangeKind, Element, ElementRef, Role, Snapshot, TreeQuality, UiEvent,
            UiEvents, UiReader,
        },
        verification::contract::Verification,
    };
    use std::time::{Duration, Instant};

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

    /// A window that records everything done to it. Controls are `(id, role, name)`;
    /// `openers` open menus, `hidden` have no area on screen, and a control is placed by
    /// `place` of its id unless `moved`.
    struct Window {
        controls: Vec<(u64, Role, &'static str)>,
        openers: Vec<u64>,
        hidden: Vec<u64>,
        moved: Vec<u64>,
        executed: Vec<Action>,
        event: Option<UiEvent>,
        /// Controls that appear once something is clicked, such as a menu's items.
        revealed: Vec<(u64, Role, &'static str)>,
        /// Controls the tree lists only [`LISTED_LATE`] after something is clicked, as a
        /// Windows 11 menu flyout fills in after it opens.
        late: Vec<(u64, Role, &'static str)>,
        clicked_at: Option<Instant>,
    }

    const LISTED_LATE: Duration = Duration::from_millis(30);

    impl Default for Window {
        fn default() -> Self {
            Self::with(
                &[
                    (FILE, Role::Other, "File"),
                    (2, Role::Other, "Edit"),
                    (3, Role::Other, "View"),
                    (4, Role::Edit, "Text editor"),
                    (SETTINGS, Role::Button, "Settings"),
                    (6, Role::Button, "Delete draft"),
                ],
                &[FILE, 2, 3],
            )
        }
    }

    impl Window {
        fn with(controls: &[(u64, Role, &'static str)], openers: &[u64]) -> Self {
            Self {
                controls: controls.to_vec(),
                openers: openers.to_vec(),
                hidden: Vec::new(),
                moved: Vec::new(),
                executed: Vec::new(),
                event: None,
                revealed: Vec::new(),
                late: Vec::new(),
                clicked_at: None,
            }
        }

        fn element(&self, id: u64) -> Option<&(u64, Role, &'static str)> {
            self.controls.iter().find(|(known, _, _)| *known == id)
        }
    }

    impl UiReader for Window {
        fn snapshot(&mut self) -> Snapshot {
            if self
                .clicked_at
                .is_some_and(|at| at.elapsed() >= LISTED_LATE)
            {
                self.controls.append(&mut self.late);
            }
            Snapshot {
                version: 1,
                quality: TreeQuality::Usable,
                elements: self
                    .controls
                    .iter()
                    .map(|&(id, role, name)| Element {
                        reference: ElementRef { snapshot: 1, id },
                        role,
                        name: name.into(),
                    })
                    .collect(),
            }
        }

        fn bounds(&mut self, element: ElementRef) -> Option<Bounds> {
            let (id, _, _) = *self.element(element.id)?;
            if self.hidden.contains(&id) {
                return None;
            }
            Some(if self.moved.contains(&id) {
                place(id + 50)
            } else {
                place(id)
            })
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
            self.controls.append(&mut self.revealed);
            self.clicked_at = Some(Instant::now());
            let expected = UiEvent {
                source: action.target,
                kind: ChangeKind::Invoked,
            };
            self.event = Some(expected);
            Ok(Receipt { expected })
        }

        fn opens_menu(&mut self, element: &Element) -> bool {
            self.openers.contains(&element.reference.id)
        }
    }

    #[derive(Default)]
    struct Shown(Vec<Preview>, Vec<(String, Report)>);

    impl Presenter for Shown {
        fn waits(&self) -> u64 {
            0
        }
        fn needs_screen(
            &mut self,
            _planned: &Planned<'_>,
            _window: Option<&str>,
            _typed: &Typed,
        ) -> Proceed {
            Proceed::Act
        }
        fn stopped(&self) -> bool {
            false
        }

        fn paused(&self) -> bool {
            false
        }

        fn about_to_act(&mut self, preview: &Preview) -> Proceed {
            self.0.push(preview.clone());
            Proceed::Act
        }

        fn step_done(&mut self, clause: &str, report: &Report, _typed: &Typed) {
            self.1.push((clause.to_string(), report.clone()));
        }
    }

    fn run(
        window: &mut Window,
        command: &str,
        pending: Option<&PendingClarification>,
    ) -> StepResult {
        execute_command_in_window(
            window,
            &mut Shown::default(),
            command,
            false,
            pending,
            None,
            None,
            Duration::from_millis(50),
        )
    }

    fn clicked(window: &Window) -> Vec<u64> {
        window
            .executed
            .iter()
            .map(|action| {
                assert_eq!(action.operation, Operation::Invoke);
                action.target.id
            })
            .collect()
    }

    #[test]
    fn where_is_outlines_the_control_and_acts_on_nothing() {
        let (mut window, mut shown) = (Window::default(), Shown::default());
        let result = execute_command_in_window(
            &mut window,
            &mut shown,
            "where is the Settings button?",
            false,
            None,
            None,
            None,
            Duration::from_millis(50),
        );
        assert_eq!(result.message, "Here is \"Settings\".");
        assert_eq!(result.bounds, Some(place(SETTINGS)));
        assert_eq!(result.outcome, StepOutcome::Shown);
        assert_eq!(
            crate::wolf::finished(Some(result.outcome)),
            WolfState::Targeting,
            "a guide answer points, it never shows the Done wolf"
        );
        let mut status = Status::Working;
        assert!(status.update(Event::Finished(Some(result.outcome))));
        assert_ne!(status, Status::Done);
        assert!(!result.executed_any);
        assert!(result.confirmation.is_none());
        assert!(window.executed.is_empty(), "guide mode must never execute");
        assert!(
            shown.0.is_empty(),
            "no action preview: nothing is about to run"
        );
        let [(clause, report)] = shown.1.as_slice() else {
            panic!("one log entry: {:?}", shown.1);
        };
        let line = Entry::step(clause, report).line();
        assert!(
            line.contains("instruction: [where-is question] |"),
            "{line}"
        );
        assert!(!line.contains("not understood"), "{line}");
        assert!(line.contains("control: Settings"), "{line}");
        assert!(line.contains("result: shown, nothing was run"), "{line}");
        assert!(!line.contains("done"), "{line}");
    }

    #[test]
    fn pointing_at_a_risky_control_neither_asks_nor_acts() {
        let mut window = Window::default();
        let result = run(&mut window, "show me where Delete draft is", None);
        assert_eq!(result.message, "Here is \"Delete draft\".");
        assert_eq!(result.bounds, Some(place(6)));
        assert!(result.confirmation.is_none());
        assert!(window.executed.is_empty());
    }

    #[test]
    fn a_closed_menu_item_names_its_menu_and_opens_it_only_when_asked() {
        let mut window = Window::default();
        let result = run(&mut window, "show me where Save as is", None);
        assert_eq!(
            result.message,
            "\"Save as\" is usually in the File menu. Say \"open it\" to open File."
        );
        assert_eq!(result.bounds, Some(place(FILE)));
        assert!(window.executed.is_empty());
        let pending = result
            .clarification
            .expect("an open-it follow-up is remembered");

        window.revealed.push((7, Role::Other, "Save as"));
        let mut shown = Shown::default();
        let opened = execute_command_in_window(
            &mut window,
            &mut shown,
            "open it",
            false,
            Some(&pending),
            None,
            None,
            Duration::from_millis(50),
        );
        assert_eq!(opened.message, "Opened File. \"Save as\" is in this menu.");
        assert_eq!(clicked(&window), [FILE], "only the menu opener is clicked");
        assert_eq!(shown.0.len(), 1, "opening the menu is outlined first");
        assert_eq!(shown.0[0].bounds, Some(place(FILE)));
    }

    #[test]
    fn where_is_and_open_it_opens_only_the_menu() {
        let mut window = Window::default();
        window.revealed.push((7, Role::Other, "Save as"));
        let result = run(&mut window, "where is Save as and open it", None);
        assert_eq!(result.message, "Opened File. \"Save as\" is in this menu.");
        assert_eq!(clicked(&window), [FILE]);

        let mut window = Window::default();
        let result = run(&mut window, "where is Settings and open it", None);
        assert_eq!(result.message, "Here is \"Settings\".");
        assert!(
            window.executed.is_empty(),
            "a visible control is never clicked"
        );
    }

    #[test]
    fn a_menu_command_never_points_at_a_control_named_after_part_of_it() {
        let mut window = Window::with(
            &[
                (1, Role::Button, "Close"),
                (2, Role::Button, "Minimize"),
                (3, Role::Edit, "Text editor"),
            ],
            &[],
        );
        let result = run(&mut window, "where is close tab", None);
        assert_eq!(result.outcome, StepOutcome::Unmatched);
        assert_eq!(result.bounds, None, "the Close button is not outlined");
        assert!(
            result.message.starts_with("No \"close tab\" here."),
            "{}",
            result.message
        );
        assert!(window.executed.is_empty());

        let mut window = Window::default();
        let result = run(&mut window, "where is close tab", None);
        assert_eq!(
            result.message,
            "\"close tab\" is usually in the File menu. Say \"open it\" to open File."
        );
        assert_eq!(result.bounds, Some(place(FILE)));
    }

    #[test]
    fn a_menu_command_finds_a_control_that_names_all_of_it_beside_a_close_button() {
        let mut window = Window::with(
            &[
                (1, Role::Button, "Close"),
                (2, Role::Button, "Close tab (Ctrl+W)"),
                (3, Role::Edit, "Text editor"),
            ],
            &[],
        );
        let result = run(&mut window, "where is close tab", None);
        assert_eq!(result.outcome, StepOutcome::Shown, "{}", result.message);
        assert_eq!(result.bounds, Some(place(2)));
        assert!(result.message.contains("Close tab"), "{}", result.message);
        assert!(window.executed.is_empty());
    }

    #[test]
    fn a_menu_command_never_points_at_a_control_that_holds_its_words_apart() {
        let mut window = Window::with(
            &[
                (1, Role::Button, "Close"),
                (2, Role::Other, "Close tabs to the right of this tab"),
                (3, Role::Checkbox, "Save changes as default"),
            ],
            &[],
        );
        for command in ["where is close tab", "where is save as"] {
            let result = run(&mut window, command, None);
            assert_ne!(result.outcome, StepOutcome::Shown, "{command}");
            assert_eq!(result.bounds, None, "{command}: {}", result.message);
        }
        assert!(window.executed.is_empty());
    }

    #[test]
    fn open_it_without_a_guide_answer_is_an_ordinary_command() {
        let mut window = Window::default();
        let result = run(&mut window, "open it", None);
        assert_eq!(result.outcome, StepOutcome::Unmatched);
        assert!(window.executed.is_empty());
    }

    #[test]
    fn no_match_says_so_with_the_closest_names_and_acts_on_nothing() {
        let mut window = Window::default();
        let result = run(&mut window, "where is Setings", None);
        assert_eq!(result.outcome, StepOutcome::Unmatched);
        assert_eq!(
            result.message,
            "No \"Setings\" here. Closest: \"Settings\"."
        );
        assert_eq!(result.bounds, None);
        assert!(window.executed.is_empty());
    }

    #[test]
    fn a_plain_button_or_link_named_like_a_menu_is_not_a_menu() {
        let mut window = Window::with(
            &[
                (1, Role::Button, "Edit"),
                (2, Role::Other, "Help"),
                (3, Role::Button, "Settings"),
            ],
            &[],
        );
        let result = run(&mut window, "where is Copy and open it", None);
        assert_eq!(result.message, "No \"Copy\" in this window.");
        assert!(result.clarification.is_none());
        let result = run(&mut window, "where is About and open it", None);
        assert_eq!(result.outcome, StepOutcome::Unmatched);
        assert!(window.executed.is_empty());
    }

    #[test]
    fn open_it_clicks_the_outlined_opener_not_another_control_of_that_name() {
        let mut window = Window::with(&[(1, Role::Button, "Edit"), (2, Role::Other, "Edit")], &[2]);
        let result = run(&mut window, "where is Copy", None);
        assert_eq!(result.bounds, Some(place(2)));
        let pending = result.clarification.expect("open-it follow-up");
        run(&mut window, "open it", Some(&pending));
        assert_eq!(clicked(&window), [2]);
    }

    #[test]
    fn open_it_refuses_when_the_outlined_opener_is_gone_or_moved() {
        let mut window = Window::default();
        let pending = run(&mut window, "where is Save as", None)
            .clarification
            .expect("open-it follow-up");

        window.controls[0] = (FILE, Role::Other, "Choose file");
        let result = run(&mut window, "open it", Some(&pending));
        assert_eq!(
            result.message,
            "The File menu is no longer where I pointed, so nothing was opened."
        );
        assert!(window.executed.is_empty());

        window.controls[0] = (FILE, Role::Other, "File");
        window.moved.push(FILE);
        run(&mut window, "open it", Some(&pending));
        assert!(window.executed.is_empty());

        let mut window = Window::with(
            &[(1, Role::Other, "File"), (2, Role::Other, "File")],
            &[1, 2],
        );
        let result = run(&mut window, "where is Save as", None);
        assert_eq!(result.outcome, StepOutcome::Ambiguous);
        assert!(window.executed.is_empty());
    }

    #[test]
    fn the_reply_to_which_one_only_points_and_never_acts() {
        let mut window = Window::with(
            &[
                (1, Role::Button, "Save draft"),
                (2, Role::Button, "Save copy"),
                (3, Role::Edit, "Search"),
            ],
            &[],
        );
        let result = run(&mut window, "where is save", None);
        assert_eq!(result.outcome, StepOutcome::Ambiguous);
        let pending = result.clarification.expect("the choice is remembered");

        let result = run(&mut window, "Save copy", Some(&pending));
        assert_eq!(result.message, "Here is \"Save copy\".");
        assert_eq!(result.bounds, Some(place(2)));

        let result = run(&mut window, "Search history", Some(&pending));
        assert_eq!(result.outcome, StepOutcome::Unmatched);

        let result = run(&mut window, "Save", Some(&pending));
        assert_eq!(result.outcome, StepOutcome::Ambiguous);

        run(&mut window, "click Save copy", Some(&pending));

        assert!(
            window.executed.is_empty(),
            "a reply to a guide answer never acts"
        );
    }

    #[test]
    fn a_control_off_screen_is_reported_as_not_visible_and_never_opened() {
        let mut window = Window::default();
        window.hidden.push(SETTINGS);
        let result = run(&mut window, "where is Settings", None);
        assert_eq!(
            result.message,
            "\"Settings\" is in this window but not visible. Scroll or resize the window to find it."
        );
        assert_eq!(result.bounds, None);
        assert_ne!(
            result.outcome,
            StepOutcome::Completed(Verification::Verified)
        );

        window.hidden.push(FILE);
        let result = run(&mut window, "where is Save as and open it", None);
        assert_eq!(result.bounds, None);
        assert!(
            result.clarification.is_none(),
            "nothing to open later either"
        );
        assert!(window.executed.is_empty());
    }

    #[test]
    fn a_guide_question_that_finds_nothing_never_goes_to_the_planner() {
        let mut window = Window::default();
        for command in ["where is Setings", "where is Frobnicate and open it"] {
            let result = run(&mut window, command, None);
            assert_eq!(result.outcome, StepOutcome::Unmatched, "{command}");
            assert!(
                !crate::planner::takes_over(command, &result, None, false),
                "{command}"
            );
        }

        window.hidden.push(SETTINGS);
        let command = "where is Settings";
        let result = run(&mut window, command, None);
        assert_eq!(result.outcome, StepOutcome::Unmatched);
        assert!(!crate::planner::takes_over(command, &result, None, false));
        assert!(window.executed.is_empty());

        let command = "open Frobnicate";
        let result = run(&mut window, command, None);
        assert_eq!(result.outcome, StepOutcome::Unmatched);
        assert!(
            crate::planner::takes_over(command, &result, None, false),
            "an ordinary instruction the grammar cannot run still goes to the planner"
        );
    }

    fn approve(window: &mut Window, confirmed: &crate::shell::ConfirmationDetail) -> StepResult {
        execute_approved_in_window(
            window,
            &mut Shown::default(),
            confirmed,
            None,
            Duration::from_millis(50),
        )
    }

    #[test]
    fn the_format_menu_opens_without_asking_on_the_outlined_menu() {
        let format_window = || {
            Window::with(
                &[(1, Role::Button, "Format"), (2, Role::Other, "Format")],
                &[2],
            )
        };
        let mut window = format_window();
        let pending = run(&mut window, "where is Font", None)
            .clarification
            .expect("open-it follow-up");
        let opened = run(&mut window, "open it", Some(&pending));
        assert!(opened.confirmation.is_none(), "the Format menu never asks");
        assert_eq!(
            clicked(&window),
            [2],
            "the click lands on the outlined menu"
        );

        let mut window = format_window();
        let opened = run(&mut window, "where is Font and open it", None);
        assert!(opened.confirmation.is_none());
        assert_eq!(clicked(&window), [2]);
    }

    #[test]
    fn an_approved_risky_menu_opens_the_outlined_menu_not_a_button_of_that_name() {
        let format_window = || {
            Window::with(
                &[
                    (1, Role::Button, "Format..."),
                    (2, Role::Other, "Format..."),
                ],
                &[2],
            )
        };
        let mut window = format_window();
        let pending = run(&mut window, "where is Font", None)
            .clarification
            .expect("open-it follow-up");
        let asked = run(&mut window, "open it", Some(&pending));
        let confirmed = asked.confirmation.expect("Format... asks first");
        assert!(window.executed.is_empty());
        approve(&mut window, &confirmed);
        assert_eq!(
            clicked(&window),
            [2],
            "the approved click lands on the outlined menu"
        );

        let mut window = format_window();
        let asked = run(&mut window, "where is Font and open it", None);
        let confirmed = asked.confirmation.expect("Format... asks first");
        approve(&mut window, &confirmed);
        assert_eq!(clicked(&window), [2]);

        let mut window = format_window();
        window.controls.remove(1);
        let result = approve(&mut window, &confirmed);
        assert_eq!(
            result.message,
            "The Format... menu is no longer where I pointed, so nothing was opened."
        );
        assert!(window.executed.is_empty());
    }

    fn step(bounds: Option<Bounds>, note: &str) -> TourStep {
        TourStep {
            bounds,
            note: note.into(),
        }
    }

    #[test]
    fn a_control_in_the_window_is_one_annotated_step() {
        let result = run(&mut Window::default(), "where is the Settings button", None);
        assert_eq!(
            result.tour,
            Some(Tour {
                steps: vec![step(Some(place(SETTINGS)), "\"Settings\" is here")],
                current: 0,
            })
        );
    }

    #[test]
    fn a_closed_menu_item_is_two_steps_and_open_it_moves_to_the_second() {
        let mut window = Window::default();
        let first = run(&mut window, "where is Save as", None);
        assert_eq!(
            first.tour,
            Some(Tour {
                steps: vec![
                    step(Some(place(FILE)), "Open File"),
                    step(None, "Choose \"Save as\""),
                ],
                current: 0,
            })
        );
        window.revealed.push((7, Role::Button, "Save as"));
        let pending = first.clarification.unwrap();
        let opened = run(&mut window, "open it", Some(&pending));
        assert_eq!(clicked(&window), [FILE]);
        assert_eq!(
            opened.tour,
            Some(Tour {
                steps: vec![
                    step(Some(place(FILE)), "Open File"),
                    step(Some(place(7)), "Choose \"Save as\""),
                ],
                current: 1,
            })
        );
    }

    #[test]
    fn an_item_not_found_in_the_opened_menu_is_the_current_step_without_a_control() {
        let mut window = Window::default();
        let first = run(&mut window, "where is Save as", None);
        let opened = run(&mut window, "open it", first.clarification.as_ref());
        let tour = opened.tour.unwrap();
        assert_eq!(tour.current, 1);
        assert_eq!(tour.steps[1], step(None, "Choose \"Save as\""));
    }

    #[test]
    fn answers_that_point_at_nothing_have_no_steps() {
        let mut window = Window::default();
        window.hidden.push(SETTINGS);
        for command in ["where is Frobnicate", "where is Settings"] {
            let result = run(&mut window, command, None);
            assert_eq!(result.bounds, None, "{command}: {}", result.message);
            assert_eq!(result.tour, None, "{command}");
        }
    }

    #[test]
    fn a_command_that_acts_is_never_annotated_as_a_guide() {
        let mut window = Window::default();
        let result = run(&mut window, "click Settings", None);
        assert_eq!(clicked(&window), [SETTINGS]);
        assert_eq!(result.bounds, Some(place(SETTINGS)));
        assert_eq!(result.tour, None);
    }

    #[test]
    fn open_it_points_at_a_menu_item_whose_name_carries_its_shortcut() {
        for (wanted, item) in [
            ("Close tab", "Close tab (Ctrl+W)"),
            ("Save as", "Save as\tCtrl+Shift+S"),
            ("Save as", "Save as (Ctrl+Shift+S)"),
        ] {
            let mut window = Window::default();
            let first = run(&mut window, &format!("where is {wanted}"), None);
            window.revealed.push((7, Role::Other, item));
            let opened = run(&mut window, "open it", first.clarification.as_ref());
            assert_eq!(clicked(&window), [FILE], "{item}");
            let tour = opened.tour.expect("the opened menu has steps");
            assert_eq!(tour.current, 1, "{item}");
            assert_eq!(tour.steps[1].bounds, Some(place(7)), "{item}");
        }
    }

    /// "where is `target`", then "open it" with the menu showing `items`: what step 2
    /// points at, and what the label says.
    fn open_menu_showing(
        window: &mut Window,
        target: &str,
        items: &[(u64, Role, &'static str)],
    ) -> (Option<Bounds>, String) {
        let first = run(window, &format!("where is {target}"), None);
        window.revealed.extend_from_slice(items);
        let opened = run(window, "open it", first.clarification.as_ref());
        assert_eq!(clicked(window), [FILE], "{target}");
        let tour = opened.tour.expect("the opened menu has steps");
        assert_eq!(tour.current, 1);
        (tour.steps[1].bounds, opened.message)
    }

    #[test]
    fn open_it_stops_looking_for_the_item_once_the_user_stopped() {
        /// The user presses Esc twice once the menu has opened.
        struct StopsAfterTheMenuOpens(bool);
        impl Presenter for StopsAfterTheMenuOpens {
            fn waits(&self) -> u64 {
                0
            }
            fn needs_screen(
                &mut self,
                _planned: &Planned<'_>,
                _window: Option<&str>,
                _typed: &Typed,
            ) -> Proceed {
                Proceed::Act
            }
            fn stopped(&self) -> bool {
                self.0
            }
            fn paused(&self) -> bool {
                false
            }
            fn about_to_act(&mut self, _preview: &Preview) -> Proceed {
                Proceed::Act
            }
            fn step_done(&mut self, _clause: &str, _report: &Report, _typed: &Typed) {
                self.0 = true;
            }
        }
        let mut window = Window::default();
        let first = run(&mut window, "where is Save as", None);
        window.revealed.push((7, Role::Other, "Popup"));
        window.late.push((8, Role::Other, "Save as"));
        let started = Instant::now();
        let opened = execute_command_in_window(
            &mut window,
            &mut StopsAfterTheMenuOpens(false),
            "open it",
            false,
            first.clarification.as_ref(),
            None,
            None,
            Duration::from_secs(2),
        );
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(
            clicked(&window),
            [FILE],
            "the opener that ran stays as it was"
        );
        assert_eq!(opened.tour, None);
        assert!(!opened.message.contains("Save as"), "{}", opened.message);
    }

    #[test]
    fn open_it_points_at_a_menu_item_the_tree_lists_only_after_the_menu_opened() {
        let mut window = Window::default();
        let first = run(&mut window, "where is Save as", None);
        window.revealed.push((7, Role::Other, "Popup"));
        window.late.push((8, Role::Other, "Save as"));
        let opened = run(&mut window, "open it", first.clarification.as_ref());
        assert_eq!(clicked(&window), [FILE]);
        assert_eq!(opened.message, "Opened File. \"Save as\" is in this menu.");
        assert_eq!(opened.tour.unwrap().steps[1].bounds, Some(place(8)));
    }

    #[test]
    fn open_it_points_at_the_exact_item_among_longer_siblings() {
        let saves = [
            (7, Role::Other, "Save\tCtrl+S"),
            (8, Role::Other, "Save as\tCtrl+Shift+S"),
            (9, Role::Other, "Save all"),
        ];
        let (save, _) = open_menu_showing(&mut Window::default(), "Save", &saves);
        assert_eq!(save, Some(place(7)));
        let mut window = Window::with(
            &[(FILE, Role::Other, "File"), (2, Role::Other, "Edit")],
            &[FILE, 2],
        );
        let finds = [
            (7, Role::Other, "Find\tCtrl+F"),
            (8, Role::Other, "Find next\tF3"),
            (9, Role::Other, "Find previous\tShift+F3"),
        ];
        window.revealed.extend_from_slice(&finds);
        let first = run(&mut window, "where is Find", None);
        let opened = run(&mut window, "open it", first.clarification.as_ref());
        assert_eq!(opened.tour.unwrap().steps[1].bounds, Some(place(7)));
    }

    #[test]
    fn open_it_never_points_outside_the_opened_menu() {
        for (target, visible, items) in [
            ("Save as", (20, Role::Button, "Save as PDF"), vec![]),
            ("Save", (20, Role::Button, "Save draft"), vec![]),
            (
                "Save",
                (20, Role::Button, "Settings"),
                vec![(7, Role::Other, "Save as\tCtrl+Shift+S")],
            ),
        ] {
            let mut window = Window::default();
            window.controls.push(visible);
            let (pointed, message) = open_menu_showing(&mut window, target, &items);
            assert_eq!(pointed, None, "{target} with {visible:?}");
            assert_eq!(
                message,
                format!("Opened File. \"{target}\" is usually here, but I can't see it."),
            );
        }
    }

    #[test]
    fn open_it_finds_the_item_however_the_question_named_it() {
        for target in [
            "Save as",
            "the Save as option",
            "Save as option",
            "the Save as button",
            "Save as item",
        ] {
            let items = [(7, Role::Other, "Save as\tCtrl+Shift+S")];
            let (pointed, message) = open_menu_showing(&mut Window::default(), target, &items);
            assert_eq!(pointed, Some(place(7)), "{target}: {message}");
        }
    }

    #[test]
    fn open_it_never_takes_a_shorter_command_for_a_tab_command() {
        for (target, shorter) in [("Close tab", "Close"), ("New tab", "New")] {
            let items = [(7, Role::Other, shorter)];
            let (pointed, message) = open_menu_showing(&mut Window::default(), target, &items);
            assert_eq!(pointed, None, "{target}");
            assert_eq!(
                message,
                format!("Opened File. \"{target}\" is usually here, but I can't see it.")
            );
        }
    }
}
