//! Clicks, drags and menus on Windows. UI Automation patterns first (Invoke,
//! ExpandCollapse, SelectionItem, ShowContextMenu), synthesized input under a foreground
//! lease otherwise. Every key and button pressed here goes through `input::play`, which
//! releases it on every path.

use super::{
    ForegroundLease, LEASE_DURATION, NativeExecutor, absolute_point, action_error, key, mouse,
    pattern, user_input_held,
};
use crate::{
    actions::{
        gesture::{
            Click, Effect, GestureError, GestureExecutor, GestureReport, MenuSource, Method,
            OpenedMenu,
        },
        input::{self, Button, Held, InputSink, InputStep},
    },
    commands::same_name,
    uia::contract::ElementRef,
};
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HWND, POINT},
        UI::{Accessibility::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::Interface,
};

const DRAG_LEASE: Duration = Duration::from_secs(3);
const EFFECT_TIMEOUT: Duration = Duration::from_millis(1_000);
const EFFECT_POLL: Duration = Duration::from_millis(50);
const MAX_HIT_DEPTH: usize = 16;

pub(crate) struct OpenMenu {
    opener: IUIAutomationElement,
    context: bool,
    combo: bool,
}

fn report(method: Method, expected: Effect, observed: bool) -> GestureReport {
    GestureReport {
        method,
        expected,
        observed,
    }
}

fn failed(error: windows::core::Error) -> GestureError {
    action_error(error).into()
}

/// Poll until `seen` holds, the check times out, or the user stops.
fn wait_for(timeout: Duration, stop: &dyn Fn() -> bool, mut seen: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if seen() {
            return true;
        }
        if start.elapsed() >= timeout || stop() {
            return false;
        }
        thread::sleep(EFFECT_POLL);
    }
}

/// Sends one input at a time so a partial failure is known exactly. Presses and moves
/// go only while `window` is in front; releases always go.
struct Sink {
    window: HWND,
}

impl InputSink for Sink {
    fn send(&mut self, step: InputStep) -> bool {
        let in_front = || unsafe { GetForegroundWindow() } == self.window;
        let input = match step {
            InputStep::Pause(_) => return true,
            InputStep::MoveTo { x, y } => {
                if !in_front() {
                    return false;
                }
                let Ok((x, y)) = absolute_point(POINT { x, y }) else {
                    return false;
                };
                mouse(
                    x,
                    y,
                    0,
                    MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                )
            }
            InputStep::Press(held) => {
                if !in_front() {
                    return false;
                }
                match held {
                    Held::Mouse(Button::Left) => mouse(0, 0, 0, MOUSEEVENTF_LEFTDOWN),
                    Held::Mouse(Button::Right) => mouse(0, 0, 0, MOUSEEVENTF_RIGHTDOWN),
                    Held::Key(code) => key(VIRTUAL_KEY(code), 0, KEYBD_EVENT_FLAGS(0)),
                }
            }
            InputStep::Release(held) => match held {
                Held::Mouse(Button::Left) => mouse(0, 0, 0, MOUSEEVENTF_LEFTUP),
                Held::Mouse(Button::Right) => mouse(0, 0, 0, MOUSEEVENTF_RIGHTUP),
                Held::Key(code) => key(VIRTUAL_KEY(code), 0, KEYEVENTF_KEYUP),
            },
        };
        unsafe { SendInput(&[input], size_of::<INPUT>() as i32) == 1 }
    }
}

fn control_type(element: &IUIAutomationElement) -> Option<UIA_CONTROLTYPE_ID> {
    unsafe { element.CurrentControlType() }.ok()
}

fn expanded(element: &IUIAutomationElement) -> bool {
    pattern::<IUIAutomationExpandCollapsePattern>(element, UIA_ExpandCollapsePatternId)
        .ok()
        .flatten()
        .and_then(|expand| unsafe { expand.CurrentExpandCollapseState() }.ok())
        == Some(ExpandCollapseState_Expanded)
}

/// The combo box itself (its value, or its name when it has no value) reads as the item.
fn combo_shows(combo: &IUIAutomationElement, item: &str) -> bool {
    let value = pattern::<IUIAutomationValuePattern>(combo, UIA_ValuePatternId)
        .ok()
        .flatten()
        .and_then(|value| unsafe { value.CurrentValue() }.ok())
        .map(|value| value.to_string());
    let selected = || {
        let selection =
            pattern::<IUIAutomationSelectionPattern>(combo, UIA_SelectionPatternId).ok()??;
        let chosen = unsafe { selection.GetCurrentSelection() }.ok()?;
        if unsafe { chosen.Length() }.ok()? != 1 {
            return None;
        }
        Some(
            unsafe { chosen.GetElement(0).ok()?.CurrentName() }
                .ok()?
                .to_string(),
        )
    };
    value
        .or_else(selected)
        .is_some_and(|shown| same_name(&shown, item))
}

/// For list, tree and data items, Invoke is the default action a double click performs.
#[allow(non_upper_case_globals)]
fn invoke_is_activation(element: &IUIAutomationElement) -> bool {
    matches!(
        control_type(element),
        Some(UIA_ListItemControlTypeId | UIA_TreeItemControlTypeId | UIA_DataItemControlTypeId)
    )
}

impl NativeExecutor {
    fn live(&self, target: ElementRef) -> Result<IUIAutomationElement, GestureError> {
        let element = self
            .session
            .element(target)
            .ok_or(GestureError::StaleTarget)?;
        if !unsafe { element.CurrentIsEnabled() }
            .map_err(failed)?
            .as_bool()
        {
            return Err(GestureError::Unavailable);
        }
        Ok(element)
    }

    /// Where to press on the element: its clickable point, else the middle of its
    /// bounding rectangle.
    fn point(&self, element: &IUIAutomationElement) -> Result<POINT, GestureError> {
        if unsafe { element.CurrentIsOffscreen() }
            .map_err(failed)?
            .as_bool()
        {
            return Err(GestureError::Unavailable);
        }
        let mut point = POINT::default();
        if unsafe { element.GetClickablePoint(&mut point) }.is_ok_and(|found| found.as_bool()) {
            return Ok(point);
        }
        let rect = unsafe { element.CurrentBoundingRectangle() }.map_err(failed)?;
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return Err(GestureError::Unavailable);
        }
        Ok(POINT {
            x: rect.left + (rect.right - rect.left) / 2,
            y: rect.top + (rect.bottom - rect.top) / 2,
        })
    }

    /// The point lands on the element (or a part of it) in this window, or for a popup
    /// menu, in a window of the same process.
    fn hit(
        &self,
        element: &IUIAutomationElement,
        point: POINT,
        popup: bool,
    ) -> Result<(), GestureError> {
        let root = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
        let ours = if popup {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(root, Some(&mut pid)) };
            Some(pid) == self.session.process_id()
        } else {
            root == self.session.window
        };
        if !ours {
            return Err(GestureError::Unavailable);
        }
        let automation = &self.session.automation;
        let walker = unsafe { automation.ControlViewWalker() }.map_err(failed)?;
        let mut node = unsafe { automation.ElementFromPoint(point) }.map_err(failed)?;
        for _ in 0..MAX_HIT_DEPTH {
            if unsafe { automation.CompareElements(element, &node) }
                .map_err(failed)?
                .as_bool()
            {
                return Ok(());
            }
            node = unsafe { walker.GetParentElement(&node) }.map_err(failed)?;
        }
        Err(GestureError::Unavailable)
    }

    fn play(
        &self,
        lease: &ForegroundLease,
        steps: &[InputStep],
        stop: &dyn Fn() -> bool,
    ) -> Result<(), GestureError> {
        if user_input_held() {
            return Err(GestureError::Unavailable);
        }
        lease.check()?;
        input::play(
            &mut Sink {
                window: lease.window,
            },
            steps,
            stop,
            lease.start + lease.duration,
        )?;
        Ok(())
    }

    fn input_click(
        &self,
        element: &IUIAutomationElement,
        button: Button,
        clicks: usize,
        popup: bool,
        stop: &dyn Fn() -> bool,
    ) -> Result<(), GestureError> {
        let mut lease = ForegroundLease::acquire_for(self.session.window, LEASE_DURATION)?;
        lease.restore = false;
        let point = self.point(element)?;
        self.hit(element, point, popup)?;
        self.play(
            &lease,
            &input::click_steps((point.x, point.y), button, clicks),
            stop,
        )
    }

    /// A combo box's list stays in the tree when it closes, so only its expanded state
    /// tells whether it is open.
    fn menu_shown(&self, opener: &IUIAutomationElement, context: bool) -> bool {
        if !context && control_type(opener) == Some(UIA_ComboBoxControlTypeId) {
            return expanded(opener);
        }
        (!context && expanded(opener))
            || !self
                .session
                .menu_items((!context).then_some(opener), false)
                .is_empty()
    }

    /// Show the element's context menu: ShowContextMenu, and a right click if no menu
    /// appeared.
    fn show_context_menu(
        &self,
        element: &IUIAutomationElement,
        stop: &dyn Fn() -> bool,
    ) -> Result<(Method, bool), GestureError> {
        if element
            .cast::<IUIAutomationElement3>()
            .is_ok_and(|element| unsafe { element.ShowContextMenu() }.is_ok())
            && wait_for(EFFECT_TIMEOUT / 2, stop, || self.menu_shown(element, true))
        {
            return Ok((Method::ShowContextMenu, true));
        }
        if stop() {
            return Err(GestureError::Stopped);
        }
        self.input_click(element, Button::Right, 1, false, stop)?;
        Ok((
            Method::Input,
            wait_for(EFFECT_TIMEOUT, stop, || self.menu_shown(element, true)),
        ))
    }

    fn close(&self, menu: &OpenMenu) {
        if !menu.context
            && let Ok(Some(expand)) = pattern::<IUIAutomationExpandCollapsePattern>(
                &menu.opener,
                UIA_ExpandCollapsePatternId,
            )
            && expanded(&menu.opener)
        {
            let _ = unsafe { expand.Collapse() };
        }
        let never = || false;
        if wait_for(EFFECT_TIMEOUT / 4, &never, || {
            !self.menu_shown(&menu.opener, menu.context)
        }) {
            return;
        }
        if let Ok(mut lease) = ForegroundLease::acquire_for(self.session.window, LEASE_DURATION) {
            lease.restore = false;
            let escape = Held::Key(VK_ESCAPE.0);
            let _ = self.play(
                &lease,
                &[InputStep::Press(escape), InputStep::Release(escape)],
                &never,
            );
        }
    }
}

impl GestureExecutor for NativeExecutor {
    fn click(
        &mut self,
        target: ElementRef,
        click: Click,
        stop: &dyn Fn() -> bool,
    ) -> Result<GestureReport, GestureError> {
        let element = self.live(target)?;
        if click == Click::Right {
            self.close_menu();
            let (method, opened) = self.show_context_menu(&element, stop)?;
            if opened {
                self.menu = Some(OpenMenu {
                    opener: element,
                    context: true,
                    combo: false,
                });
            }
            return Ok(report(method, Effect::MenuOpened, opened));
        }
        let before = self.session.observe_before();
        let invoke = pattern::<IUIAutomationInvokePattern>(&element, UIA_InvokePatternId)
            .map_err(failed)?
            .filter(|_| click == Click::Left || invoke_is_activation(&element));
        let method = if let Some(invoke) = invoke {
            unsafe { invoke.Invoke() }.map_err(failed)?;
            Method::Invoke
        } else {
            let clicks = if click == Click::Double { 2 } else { 1 };
            self.input_click(&element, Button::Left, clicks, false, stop)?;
            Method::Input
        };
        let observed = wait_for(EFFECT_TIMEOUT, stop, || {
            before.changed_to(&self.session.observe())
        });
        Ok(report(method, Effect::WindowChanged, observed))
    }

    fn drag(
        &mut self,
        from: ElementRef,
        to: ElementRef,
        stop: &dyn Fn() -> bool,
    ) -> Result<GestureReport, GestureError> {
        if from == to {
            return Err(GestureError::Unavailable);
        }
        let (source, target) = (self.live(from)?, self.live(to)?);
        let before = self.session.observe_before();
        let mut lease = ForegroundLease::acquire_for(self.session.window, DRAG_LEASE)?;
        lease.restore = false;
        let start = self.point(&source)?;
        self.hit(&source, start, false)?;
        let end = self.point(&target)?;
        self.hit(&target, end, false)?;
        self.play(
            &lease,
            &input::drag_steps((start.x, start.y), (end.x, end.y)),
            stop,
        )?;
        let observed = wait_for(EFFECT_TIMEOUT, stop, || {
            before.changed_to(&self.session.observe())
        });
        Ok(report(Method::Input, Effect::WindowChanged, observed))
    }

    fn open_menu(
        &mut self,
        menu: MenuSource,
        stop: &dyn Fn() -> bool,
    ) -> Result<OpenedMenu, GestureError> {
        self.close_menu();
        let opener = self.live(menu.target())?;
        let context = matches!(menu, MenuSource::ContextOf(_));
        let combo = !context && control_type(&opener) == Some(UIA_ComboBoxControlTypeId);
        let (method, observed) = if context {
            self.show_context_menu(&opener, stop)?
        } else {
            let method = if let Some(expand) =
                pattern::<IUIAutomationExpandCollapsePattern>(&opener, UIA_ExpandCollapsePatternId)
                    .map_err(failed)?
            {
                unsafe { expand.Expand() }.map_err(failed)?;
                Method::ExpandCollapse
            } else {
                self.input_click(&opener, Button::Left, 1, false, stop)?;
                Method::Input
            };
            let listed = wait_for(EFFECT_TIMEOUT, stop, || {
                !self.session.menu_items(Some(&opener), combo).is_empty()
                    && (!combo || expanded(&opener))
            });
            (method, listed || self.menu_shown(&opener, false))
        };
        let items = self
            .session
            .menu_items((!context).then_some(&opener), combo);
        self.menu = Some(OpenMenu {
            opener,
            context,
            combo,
        });
        Ok(OpenedMenu {
            items: self.session.adopt_items(items),
            report: report(method, Effect::MenuOpened, observed),
        })
    }

    fn choose(
        &mut self,
        item: ElementRef,
        stop: &dyn Fn() -> bool,
    ) -> Result<GestureReport, GestureError> {
        let Some(menu) = self.menu.as_ref() else {
            return Err(GestureError::StaleTarget);
        };
        let (opener, context, combo) = (menu.opener.clone(), menu.context, menu.combo);
        let element = self.live(item)?;
        let invoke =
            pattern::<IUIAutomationInvokePattern>(&element, UIA_InvokePatternId).map_err(failed)?;
        let select =
            pattern::<IUIAutomationSelectionItemPattern>(&element, UIA_SelectionItemPatternId)
                .map_err(failed)?;
        if invoke.is_none()
            && select.is_none()
            && pattern::<IUIAutomationExpandCollapsePattern>(&element, UIA_ExpandCollapsePatternId)
                .map_err(failed)?
                .is_some()
        {
            // A submenu: opening it is not choosing anything.
            return Err(GestureError::Unavailable);
        }
        let before = self.session.observe_before();
        let list_item = control_type(&element) == Some(UIA_ListItemControlTypeId);
        let name = unsafe { element.CurrentName() }
            .map(|name| name.to_string())
            .unwrap_or_default();
        let shows_item = || combo_shows(&opener, &name);
        let method = match (invoke, select) {
            (_, Some(select)) if combo => {
                // Selecting a list item through UI Automation can leave a Win32 combo box
                // unaware of the change (no CBN_SELCHANGE), so pick the item the way a
                // user would, and fall back to SelectionItem only when that is refused.
                if !expanded(&opener)
                    && let Ok(Some(expand)) = pattern::<IUIAutomationExpandCollapsePattern>(
                        &opener,
                        UIA_ExpandCollapsePatternId,
                    )
                {
                    let _ = unsafe { expand.Expand() };
                    wait_for(EFFECT_TIMEOUT / 2, stop, || expanded(&opener));
                }
                match self.input_click(&element, Button::Left, 1, true, stop) {
                    Ok(()) => Method::Input,
                    Err(GestureError::Unavailable) => {
                        unsafe { select.Select() }.map_err(failed)?;
                        if let Ok(Some(expand)) = pattern::<IUIAutomationExpandCollapsePattern>(
                            &opener,
                            UIA_ExpandCollapsePatternId,
                        ) && expanded(&opener)
                        {
                            let _ = unsafe { expand.Collapse() };
                        }
                        Method::SelectionItem
                    }
                    Err(error) => return Err(error),
                }
            }
            (_, Some(select)) if list_item => {
                unsafe { select.Select() }.map_err(failed)?;
                Method::SelectionItem
            }
            (Some(invoke), _) => {
                unsafe { invoke.Invoke() }.map_err(failed)?;
                Method::Invoke
            }
            (None, Some(select)) => {
                unsafe { select.Select() }.map_err(failed)?;
                Method::SelectionItem
            }
            (None, None) => {
                self.input_click(&element, Button::Left, 1, true, stop)?;
                Method::Input
            }
        };
        let took_effect = || {
            if combo {
                shows_item() && before.changed_to(&self.session.observe())
            } else {
                before.changed_to(&self.session.observe())
            }
        };
        let observed = wait_for(EFFECT_TIMEOUT, stop, || {
            !self.menu_shown(&opener, context) && took_effect()
        });
        if !observed && self.menu_shown(&opener, context) {
            self.close_menu();
        }
        self.menu = None;
        Ok(report(method, Effect::ItemChosen, observed))
    }

    fn close_menu(&mut self) {
        if let Some(menu) = self.menu.take() {
            self.close(&menu);
        }
    }
}
