use super::{
    contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
    receipt_for,
};
use crate::uia::{contract::UiEvent, native::Session};
use std::{
    rc::Rc,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{E_NOINTERFACE, HWND, POINT},
        UI::{Accessibility::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{BSTR, Error, HRESULT, Interface},
};

const LEASE_DURATION: Duration = Duration::from_millis(250);
const MAX_SCROLL_LINES: u32 = 32;
const MAX_FALLBACK_TEXT: usize = 2_048;

pub struct NativeExecutor {
    session: Rc<Session>,
    expected_title: Option<Vec<u16>>,
}

impl NativeExecutor {
    pub(crate) fn new(session: Rc<Session>) -> Self {
        Self {
            session,
            expected_title: None,
        }
    }

    pub(crate) fn expect_window_title(&mut self, title: &str) {
        self.expected_title = Some(title.encode_utf16().collect());
    }
}

impl ActionExecutor for NativeExecutor {
    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.execute_with(action, route, background)
    }
}

impl NativeExecutor {
    fn execute_with(
        &self,
        action: &Action,
        route: Route,
        dispatch: impl FnOnce(&IUIAutomationElement, &Operation) -> windows::core::Result<bool>,
    ) -> Result<Receipt, ActionError> {
        let element = self
            .session
            .element(action.target)
            .ok_or(ActionError::StaleTarget)?;
        if !unsafe { element.CurrentIsEnabled() }
            .map_err(action_error)?
            .as_bool()
        {
            return Err(ActionError::Unavailable);
        }
        if let Operation::SetValue(text) = &action.operation
            && text.contains('\0')
        {
            return Err(ActionError::Unavailable);
        }
        if let Operation::Scroll { lines } = action.operation
            && !(1..=MAX_SCROLL_LINES).contains(&lines.unsigned_abs())
        {
            return Err(ActionError::Unavailable);
        }
        if self.expected_title.is_some() && !matches!(action.operation, Operation::Invoke) {
            return Err(ActionError::Unavailable);
        }

        let receipt = receipt_for(action);
        let title_evidence = self
            .expected_title
            .as_ref()
            .and_then(|title| self.session.prepare_title_evidence(title, receipt.expected));
        match dispatch(&element, &action.operation) {
            Ok(true) => {
                if let Some(evidence) = title_evidence {
                    self.session.watch_title(evidence);
                }
            }
            Ok(false) if route == Route::ForegroundAllowed => {
                self.foreground(&element, &action.operation, receipt.expected)?
            }
            Ok(false) => return Err(ActionError::Unavailable),
            Err(error) => return Err(action_error(error)),
        }
        Ok(receipt)
    }
}

fn action_error(error: Error) -> ActionError {
    if error.code() == HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32) {
        ActionError::StaleTarget
    } else {
        ActionError::Unavailable
    }
}

fn pattern<T: Interface>(
    element: &IUIAutomationElement,
    id: UIA_PATTERN_ID,
) -> windows::core::Result<Option<T>> {
    match unsafe { element.GetCurrentPatternAs(id) } {
        Ok(pattern) => Ok(Some(pattern)),
        Err(error)
            if error.code() == E_NOINTERFACE
                || error.code() == HRESULT(UIA_E_NOTSUPPORTED as i32)
                || error.code() == windows::Win32::Foundation::E_POINTER =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn background(
    element: &IUIAutomationElement,
    operation: &Operation,
) -> windows::core::Result<bool> {
    match operation {
        Operation::Invoke => {
            let Some(pattern) =
                pattern::<IUIAutomationInvokePattern>(element, UIA_InvokePatternId)?
            else {
                return Ok(false);
            };
            unsafe { pattern.Invoke()? };
        }
        Operation::SetValue(text) => {
            let Some(pattern) = pattern::<IUIAutomationValuePattern>(element, UIA_ValuePatternId)?
            else {
                return Ok(false);
            };
            unsafe { pattern.SetValue(&BSTR::from(text.as_str()))? };
        }
        Operation::Toggle => {
            let Some(pattern) =
                pattern::<IUIAutomationTogglePattern>(element, UIA_TogglePatternId)?
            else {
                return Ok(false);
            };
            unsafe { pattern.Toggle()? };
        }
        Operation::Select => {
            let Some(pattern) =
                pattern::<IUIAutomationSelectionItemPattern>(element, UIA_SelectionItemPatternId)?
            else {
                return Ok(false);
            };
            unsafe { pattern.Select()? };
        }
        Operation::Scroll { lines } => {
            let Some(pattern) =
                pattern::<IUIAutomationScrollPattern>(element, UIA_ScrollPatternId)?
            else {
                return Ok(false);
            };
            let amount = if *lines > 0 {
                ScrollAmount_SmallIncrement
            } else {
                ScrollAmount_SmallDecrement
            };
            for _ in 0..lines.unsigned_abs() {
                unsafe { pattern.Scroll(ScrollAmount_NoAmount, amount)? };
            }
        }
    }
    Ok(true)
}

impl NativeExecutor {
    fn foreground(
        &self,
        element: &IUIAutomationElement,
        operation: &Operation,
        expected: UiEvent,
    ) -> Result<(), ActionError> {
        if unsafe { element.CurrentIsOffscreen() }
            .map_err(action_error)?
            .as_bool()
        {
            return Err(ActionError::Unavailable);
        }
        if let Operation::SetValue(text) = operation {
            let control = unsafe { element.CurrentControlType() }.map_err(action_error)?;
            if (control != UIA_EditControlTypeId && control != UIA_DocumentControlTypeId)
                || unsafe { element.CurrentIsPassword() }
                    .map_err(action_error)?
                    .as_bool()
                || text.encode_utf16().count() > MAX_FALLBACK_TEXT
            {
                return Err(ActionError::Unavailable);
            }
            let mut inputs = vec![
                key(VK_CONTROL, 0, KEYBD_EVENT_FLAGS(0)),
                key(VK_A, 0, KEYBD_EVENT_FLAGS(0)),
                key(VK_A, 0, KEYEVENTF_KEYUP),
                key(VK_CONTROL, 0, KEYEVENTF_KEYUP),
            ];
            if text.is_empty() {
                inputs.extend([
                    key(VK_BACK, 0, KEYBD_EVENT_FLAGS(0)),
                    key(VK_BACK, 0, KEYEVENTF_KEYUP),
                ]);
            }
            for unit in text.encode_utf16() {
                inputs.extend([
                    key(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE),
                    key(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP),
                ]);
            }
            let lease = ForegroundLease::acquire(self.session.window)?;
            unsafe { element.SetFocus() }.map_err(action_error)?;
            let focused =
                unsafe { self.session.automation.GetFocusedElement() }.map_err(action_error)?;
            if !unsafe { self.session.automation.CompareElements(element, &focused) }
                .map_err(action_error)?
                .as_bool()
            {
                return Err(ActionError::Unavailable);
            }
            return lease.send_and_wait(
                &self.session,
                expected,
                Some(text.encode_utf16().collect()),
                &inputs,
            );
        }

        let mut point = POINT::default();
        let lease = ForegroundLease::acquire(self.session.window)?;
        if !unsafe { element.GetClickablePoint(&mut point) }
            .map_err(action_error)?
            .as_bool()
            || unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) } != lease.window
        {
            return Err(ActionError::Unavailable);
        }
        let hit =
            unsafe { self.session.automation.ElementFromPoint(point) }.map_err(action_error)?;
        if !unsafe { self.session.automation.CompareElements(element, &hit) }
            .map_err(action_error)?
            .as_bool()
        {
            return Err(ActionError::Unavailable);
        }
        let (x, y) = absolute_point(point)?;
        let move_mouse = mouse(
            x,
            y,
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        );
        if let Operation::Scroll { lines } = operation {
            lease.send_and_wait(
                &self.session,
                expected,
                None,
                &[
                    move_mouse,
                    mouse(0, 0, (-120 * lines) as u32, MOUSEEVENTF_WHEEL),
                ],
            )
        } else {
            lease.send_and_wait(
                &self.session,
                expected,
                None,
                &[
                    move_mouse,
                    mouse(0, 0, 0, MOUSEEVENTF_LEFTDOWN),
                    mouse(0, 0, 0, MOUSEEVENTF_LEFTUP),
                ],
            )
        }
    }
}

struct ForegroundLease {
    window: HWND,
    previous: HWND,
    start: Instant,
    restore: bool,
}

impl ForegroundLease {
    fn acquire(window: HWND) -> Result<Self, ActionError> {
        let start = Instant::now();
        let previous = unsafe { GetForegroundWindow() };
        if unsafe { IsIconic(window) }.as_bool() {
            return Err(ActionError::Unavailable);
        }
        let lease = Self {
            window,
            previous,
            start,
            restore: true,
        };
        if previous != window {
            unsafe { SetForegroundWindow(window) }
                .ok()
                .map_err(action_error)?;
            while unsafe { GetForegroundWindow() } != window && start.elapsed() < LEASE_DURATION {
                thread::sleep(Duration::from_millis(5));
            }
        }
        lease.check()?;
        Ok(lease)
    }

    fn check(&self) -> Result<(), ActionError> {
        if self.start.elapsed() >= LEASE_DURATION || unsafe { GetForegroundWindow() } != self.window
        {
            return Err(ActionError::Unavailable);
        }
        Ok(())
    }

    fn send_and_wait(
        mut self,
        session: &Session,
        expected: UiEvent,
        value: Option<Vec<u16>>,
        inputs: &[INPUT],
    ) -> Result<(), ActionError> {
        let modifiers = [
            VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_LBUTTON, VK_RBUTTON, VK_MBUTTON,
        ];
        if modifiers
            .iter()
            .any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0)
        {
            return Err(ActionError::Unavailable);
        }
        self.check()?;
        let evidence = session.watch_input(expected, value);
        if let Err(error) = self.check() {
            session.stop_watching_input();
            return Err(error);
        }
        let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
        if sent != 0 {
            // Queued input cannot be recalled. Without evidence, don't direct it at another window.
            self.restore = sent as usize == inputs.len()
                && evidence
                    .recv_timeout(LEASE_DURATION.saturating_sub(self.start.elapsed()))
                    .is_ok();
        }
        session.stop_watching_input();
        if sent as usize != inputs.len() {
            return Err(ActionError::Unavailable);
        }
        Ok(())
    }
}

impl Drop for ForegroundLease {
    fn drop(&mut self) {
        if self.restore
            && !self.previous.is_invalid()
            && self.previous != self.window
            && unsafe { GetForegroundWindow() } == self.window
        {
            unsafe {
                let _ = SetForegroundWindow(self.previous);
            }
        }
    }
}

fn absolute_point(point: POINT) -> Result<(i32, i32), ActionError> {
    let convert = |point, origin, size| {
        let coordinate = i64::from(point) - i64::from(unsafe { GetSystemMetrics(origin) });
        let size = i64::from(unsafe { GetSystemMetrics(size) });
        if !(0..size).contains(&coordinate) {
            return Err(ActionError::Unavailable);
        }
        Ok(((coordinate * 65_536 + size - 1) / size).min(65_535) as i32)
    };
    Ok((
        convert(point.x, SM_XVIRTUALSCREEN, SM_CXVIRTUALSCREEN)?,
        convert(point.y, SM_YVIRTUALSCREEN, SM_CYVIRTUALSCREEN)?,
    ))
}

fn mouse(dx: i32, dy: i32, mouse_data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

fn key(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

#[cfg(test)]
mod tests;
