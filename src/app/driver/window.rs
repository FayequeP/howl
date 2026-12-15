//! A native window as the instruction loop's scope, which follows a dialog that an
//! action opens.

use crate::{
    actions::{
        NativeExecutor,
        contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
    },
    core::contract::Scope,
    uia::{
        NativeUi, NativeUiEvents,
        contract::{Bounds, Element, ElementRef, Snapshot, UiEvent, UiEvents, UiReader},
    },
};
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GA_ROOT, GW_HWNDNEXT, GW_OWNER, GWL_STYLE, GetAncestor, GetClassNameW, GetTopWindow,
        GetWindow, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
        IsWindowVisible, WS_CAPTION,
    },
};

/// How long to look for a dialog after an action that can open one.
pub const DIALOG_WAIT: Duration = Duration::from_millis(300);
const DIALOG_POLL: Duration = Duration::from_millis(25);
const DIALOG_CLASS: &str = "#32770";

/// The dialogs of `window` showing now: visible, captioned top-level windows it owns,
/// and standard dialogs of its process.
#[allow(unsafe_code)]
pub fn dialogs_of(window: HWND) -> Vec<isize> {
    let mut found = Vec::new();
    let mut owner_pid = 0u32;
    unsafe { GetWindowThreadProcessId(window, Some(&mut owner_pid)) };
    let mut candidate = unsafe { GetTopWindow(None) };
    while let Ok(hwnd) = candidate {
        if hwnd != window && is_dialog_of(hwnd, window, owner_pid) {
            found.push(hwnd.0 as isize);
        }
        candidate = unsafe { GetWindow(hwnd, GW_HWNDNEXT) };
    }
    found
}

#[allow(unsafe_code)]
fn is_dialog_of(hwnd: HWND, window: HWND, owner_pid: u32) -> bool {
    unsafe {
        if GetAncestor(hwnd, GA_ROOT) != hwnd
            || !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
        {
            return false;
        }
        let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| owner == window);
        let captioned = GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0;
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let standard = owner_pid != 0 && pid == owner_pid && class_name(hwnd) == DIALOG_CLASS;
        (owned && captioned) || standard
    }
}

/// Wait up to `wait` for a dialog of `window` that was not in `before`, and return it
/// with its title.
pub fn opened_dialog(window: HWND, before: &[isize], wait: Duration) -> Option<(HWND, String)> {
    let deadline = Instant::now() + wait;
    loop {
        if let Some(hwnd) = dialogs_of(window)
            .into_iter()
            .find(|hwnd| !before.contains(hwnd))
        {
            let hwnd = HWND(hwnd as *mut _);
            let title = window_title(hwnd).unwrap_or_else(|| "Dialog".into());
            return Some((hwnd, title));
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        thread::sleep(DIALOG_POLL.min(deadline - now));
    }
}

#[allow(unsafe_code)]
pub fn window_title(hwnd: HWND) -> Option<String> {
    let mut buffer = [0u16; 512];
    let len = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    if len <= 0 {
        return None;
    }
    let title = String::from_utf16_lossy(&buffer[..len as usize])
        .trim()
        .to_string();
    (!title.is_empty()).then_some(title)
}

#[allow(unsafe_code)]
fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

/// Whether `operation` can open a dialog: a click can, typing into a box does not.
pub fn can_open_dialog(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::Invoke | Operation::Toggle | Operation::Select
    )
}

/// One top-level window read and driven through UI Automation. When an action opens a
/// dialog of this window, the scope moves to the dialog.
pub struct WindowScope {
    window: HWND,
    title: String,
    reader: NativeUi,
    events: NativeUiEvents,
    actions: NativeExecutor,
    dialogs_before: Option<Vec<isize>>,
}

impl WindowScope {
    /// Must be called on a non-UI worker thread (initializes COM as MTA).
    pub fn attach(window: HWND, title: String) -> windows::core::Result<Self> {
        let (reader, events, actions) = NativeUi::for_window(window)?;
        Ok(Self {
            window,
            title,
            reader,
            events,
            actions,
            dialogs_before: None,
        })
    }

    pub fn window(&self) -> HWND {
        self.window
    }

    pub fn window_title(&self) -> &str {
        &self.title
    }
}

impl UiReader for WindowScope {
    fn snapshot(&mut self) -> Snapshot {
        self.reader.snapshot()
    }

    fn bounds(&mut self, element: ElementRef) -> Option<Bounds> {
        self.reader.bounds(element)
    }
}

impl UiEvents for WindowScope {
    fn discard_pending(&mut self) {
        self.events.discard_pending();
    }

    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
        self.events.next_event(timeout)
    }
}

impl Scope for WindowScope {
    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.actions.execute(action, route)
    }

    fn title(&mut self) -> Option<String> {
        Some(self.title.clone())
    }

    fn before_action(&mut self, action: &Action, _target: &Element) {
        self.dialogs_before = can_open_dialog(&action.operation).then(|| dialogs_of(self.window));
    }

    fn follow_dialog(&mut self) -> Option<String> {
        let before = self.dialogs_before.take()?;
        let (dialog, title) = opened_dialog(self.window, &before, DIALOG_WAIT)?;
        let followed = Self::attach(dialog, title.clone()).ok()?;
        *self = followed;
        Some(title)
    }
}
