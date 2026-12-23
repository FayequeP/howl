//! A native window as the instruction loop's scope, which follows a dialog that an
//! action opens.

use crate::{
    actions::{
        NativeExecutor,
        contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
    },
    commands::same_name,
    core::contract::Scope,
    uia::{
        NativeUi, NativeUiEvents,
        contract::{Bounds, Element, ElementRef, Snapshot, Toggled, UiEvent, UiEvents, UiReader},
    },
};
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, POINT},
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    UI::Accessibility::{
        CUIAutomation8, IUIAutomation, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
        UIA_ButtonControlTypeId, UIA_CONTROLTYPE_ID, UIA_ExpandCollapsePatternId,
        UIA_MenuItemControlTypeId,
    },
    UI::WindowsAndMessaging::{
        GA_ROOT, GW_HWNDNEXT, GW_OWNER, GWL_STYLE, GetAncestor, GetClassNameW, GetTopWindow,
        GetWindow, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, WS_CAPTION,
    },
};

/// How long to look for a dialog after an action that can open one.
pub const DIALOG_WAIT: Duration = Duration::from_millis(300);
const DIALOG_POLL: Duration = Duration::from_millis(25);
const DIALOG_CLASS: &str = "#32770";

/// The dialogs of `window` showing now: visible, captioned top-level windows it owns,
/// and standard dialogs of its process that no other document owns.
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
        (owned && captioned) || (standard && !is_of_another_document(hwnd, window))
    }
}

/// True when the nearest visible owner of `dialog` is neither `window` nor a window that
/// owns it, and `window` is not further up either. No visible owner says nothing: a dialog
/// may have none, or only a window its app keeps hidden.
fn is_of_another_document(dialog: HWND, window: HWND) -> bool {
    let owners = owners_of(dialog);
    !owners.contains(&window)
        && owners
            .into_iter()
            .find(|owner| is_shown(*owner))
            .is_some_and(|owner| !owners_of(window).contains(&owner))
}

/// The window that owns `window`, the one that owns that, and so on.
#[allow(unsafe_code)]
fn owners_of(window: HWND) -> Vec<HWND> {
    let owner = |window: &HWND| unsafe { GetWindow(*window, GW_OWNER) }.ok();
    std::iter::successors(owner(&window), owner).collect()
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
        Operation::Invoke | Operation::DoubleClick | Operation::Toggle | Operation::Select
    )
}

/// True when the control at the middle of `bounds`, or one of its two nearest ancestors,
/// is named `name` and opens a menu: a menu bar or menu item, or a menu button, that can
/// expand. A control's own text block is often what lies under the point.
#[allow(unsafe_code)]
fn menu_opener_at(bounds: Bounds, name: &str) -> bool {
    let point = POINT {
        x: bounds.left + (bounds.right - bounds.left) / 2,
        y: bounds.top + (bounds.bottom - bounds.top) / 2,
    };
    let Ok(automation) = (unsafe {
        CoCreateInstance::<_, IUIAutomation>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
    }) else {
        return false;
    };
    let (Ok(mut current), Ok(walker)) = (unsafe { automation.ElementFromPoint(point) }, unsafe {
        automation.ControlViewWalker()
    }) else {
        return false;
    };
    for _ in 0..3 {
        if is_menu_opener(&current, name) {
            return true;
        }
        match unsafe { walker.GetParentElement(&current) } {
            Ok(parent) => current = parent,
            Err(_) => return false,
        }
    }
    false
}

/// Control types "open it" can open with a click. A split button is left out: invoking
/// it runs its default command instead of opening its menu.
fn opener_control(control: UIA_CONTROLTYPE_ID) -> bool {
    [UIA_MenuItemControlTypeId, UIA_ButtonControlTypeId].contains(&control)
}

#[allow(unsafe_code)]
fn is_menu_opener(element: &IUIAutomationElement, name: &str) -> bool {
    let named =
        unsafe { element.CurrentName() }.is_ok_and(|current| same_name(&current.to_string(), name));
    let opener = unsafe { element.CurrentControlType() }.is_ok_and(opener_control);
    named
        && opener
        && unsafe {
            element.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                UIA_ExpandCollapsePatternId,
            )
        }
        .is_ok()
}

/// One top-level window read and driven through UI Automation. When an action opens a
/// dialog of this window, the scope moves to the dialog; when that dialog closes, the
/// scope moves back to the window it came from.
pub struct WindowScope {
    window: HWND,
    title: String,
    reader: NativeUi,
    events: NativeUiEvents,
    actions: NativeExecutor,
    dialogs_before: Option<Vec<isize>>,
    /// The windows whose dialogs the scope followed, the nearest last.
    came_from: Vec<(HWND, String)>,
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
            came_from: Vec::new(),
        })
    }

    /// When the window is a followed dialog that has closed, move back to the nearest
    /// window it came from that is still open.
    fn leave_closed_dialog(&mut self) {
        if is_shown(self.window) {
            return;
        }
        let mut came_from = std::mem::take(&mut self.came_from);
        let back = return_to(&mut came_from, is_shown, |window, title| {
            Self::attach(window, title).ok()
        });
        if let Some(back) = back {
            *self = back;
        }
        self.came_from = came_from;
    }

    pub fn window(&self) -> HWND {
        self.window
    }

    pub fn window_title(&self) -> &str {
        &self.title
    }

    /// See [`NativeUi::runtime_id`].
    pub fn runtime_id(&self, element: ElementRef) -> Option<Vec<i32>> {
        self.reader.runtime_id(element)
    }

    /// See [`NativeUi::is_password`].
    pub fn is_password(&self, element: ElementRef) -> Option<bool> {
        self.reader.is_password(element)
    }

    /// See [`NativeUi::focused_is_password`].
    pub fn focused_is_password(&self) -> Option<bool> {
        self.reader.focused_is_password()
    }

    /// See [`NativeUi::focused_text_state`].
    pub fn focused_text_state(&self) -> Option<u64> {
        self.reader.focused_text_state()
    }
}

/// The scope for the nearest window in `came_from` that is still shown, which is left
/// at the top of `came_from` no longer. Closed windows are dropped. When attaching to a
/// shown window fails, it stays in `came_from` for the next read and nothing is
/// returned: a failed attach is no sign that the window closed.
fn return_to<S>(
    came_from: &mut Vec<(HWND, String)>,
    shown: impl Fn(HWND) -> bool,
    mut attach: impl FnMut(HWND, String) -> Option<S>,
) -> Option<S> {
    while let Some((window, title)) = came_from.pop() {
        if !shown(window) {
            continue;
        }
        let back = attach(window, title.clone());
        if back.is_none() {
            came_from.push((window, title));
        }
        return back;
    }
    None
}

#[allow(unsafe_code)]
fn is_shown(window: HWND) -> bool {
    unsafe { IsWindow(Some(window)).as_bool() && IsWindowVisible(window).as_bool() }
}

impl UiReader for WindowScope {
    fn snapshot(&mut self) -> Snapshot {
        self.leave_closed_dialog();
        self.reader.snapshot()
    }

    fn bounds(&mut self, element: ElementRef) -> Option<Bounds> {
        self.reader.bounds(element)
    }

    fn identity(&mut self, element: ElementRef) -> Option<Vec<i32>> {
        self.reader.runtime_id(element)
    }

    fn value(&mut self, element: ElementRef) -> Option<String> {
        self.reader.value(element)
    }

    fn toggled(&mut self, element: ElementRef) -> Option<Toggled> {
        self.reader.toggled(element)
    }

    fn is_save_file_name(&mut self, element: ElementRef) -> bool {
        self.reader.is_save_file_name(element)
    }

    fn focus_is_password(&mut self) -> Option<bool> {
        self.reader.focused_is_password()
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

    fn must_take_screen(&mut self, element: &Element) -> bool {
        self.actions.must_take_screen(element.reference)
    }

    fn window_process(&mut self) -> Option<String> {
        self.reader.window_process()
    }

    fn title(&mut self) -> Option<String> {
        Some(self.title.clone())
    }

    fn window_id(&mut self) -> Option<u64> {
        Some(self.window.0 as usize as u64)
    }

    fn before_action(&mut self, action: &Action, _target: &Element) {
        self.dialogs_before = can_open_dialog(&action.operation).then(|| dialogs_of(self.window));
    }

    fn opens_menu(&mut self, element: &Element) -> bool {
        self.reader
            .bounds(element.reference)
            .is_some_and(|bounds| menu_opener_at(bounds, &element.name))
    }

    fn follow_dialog(&mut self) -> Option<String> {
        let before = self.dialogs_before.take()?;
        let (dialog, title) = opened_dialog(self.window, &before, DIALOG_WAIT)?;
        let mut followed = Self::attach(dialog, title.clone()).ok()?;
        followed.came_from = std::mem::take(&mut self.came_from);
        followed.came_from.push((self.window, self.title.clone()));
        *self = followed;
        Some(title)
    }

    fn gestures(&mut self) -> Option<&mut dyn crate::actions::gesture::GestureExecutor> {
        Some(&mut self.actions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Accessibility::{
        UIA_CheckBoxControlTypeId, UIA_HyperlinkControlTypeId, UIA_SplitButtonControlTypeId,
        UIA_TabItemControlTypeId,
    };

    #[test]
    fn a_failed_attach_to_an_open_window_is_retried_not_skipped() {
        let window = |n: usize| HWND(n as *mut _);
        let chain = || {
            vec![
                (window(1), "Parent".to_owned()),
                (window(2), "Inner".to_owned()),
            ]
        };
        let shown = |hwnd: HWND| hwnd != window(2);

        let mut came_from = chain();
        let mut tried = Vec::new();
        let back = return_to(&mut came_from, shown, |hwnd, _| {
            tried.push(hwnd);
            None::<String>
        });
        assert_eq!(back, None);
        assert_eq!(tried, [window(1)], "the closed inner window is skipped");
        assert_eq!(
            came_from,
            [(window(1), "Parent".to_owned())],
            "kept for the next read"
        );

        let back = return_to(&mut came_from, shown, |_, title| Some(title));
        assert_eq!(back.as_deref(), Some("Parent"));
        assert!(came_from.is_empty());
    }

    #[test]
    #[allow(unsafe_code)]
    fn a_standard_dialog_of_another_document_is_not_this_windows() {
        use windows::{
            Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, WINDOW_STYLE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
            },
            core::w,
        };
        struct Shown(HWND);
        impl Drop for Shown {
            fn drop(&mut self) {
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }
        let open = |owner: Option<&Shown>, visible: WINDOW_STYLE| {
            let owner = owner.map(|owner| owner.0);
            let style = WS_OVERLAPPEDWINDOW | visible;
            let class = w!("#32770");
            let created = unsafe {
                CreateWindowExW(
                    Default::default(),
                    class,
                    w!("Howl owner test"),
                    style,
                    40,
                    40,
                    300,
                    200,
                    owner,
                    None,
                    None,
                    None,
                )
            };
            Shown(created.unwrap())
        };
        let show = |owner: Option<&Shown>| open(owner, WS_VISIBLE);

        let hidden = open(None, WINDOW_STYLE(0));
        let frame = show(None);
        let (note, other) = (show(None), show(None));
        let (tool, other_tool) = (show(Some(&frame)), show(Some(&frame)));
        let (prompt, other_prompt) = (show(Some(&note)), show(Some(&other)));
        for (what, window, owner, its_own) in [
            ("its own", &note, Some(&note), true),
            ("one its own dialog opened", &note, Some(&prompt), true),
            ("nobody's", &note, None, true),
            ("one of the app's hidden window", &note, Some(&hidden), true),
            ("another document's", &note, Some(&other), false),
            (
                "one another's dialog opened",
                &note,
                Some(&other_prompt),
                false,
            ),
            ("from a dialog, its document's", &prompt, Some(&note), true),
            ("from a dialog, another's", &prompt, Some(&other), false),
            ("their shared frame's", &tool, Some(&frame), true),
            ("another's in the frame", &tool, Some(&other_tool), false),
        ] {
            let dialog = show(owner);
            let listed = dialogs_of(window.0).contains(&(dialog.0.0 as isize));
            assert_eq!(listed, its_own, "{what}");
        }
    }

    #[test]
    fn can_open_dialog_is_true_for_a_double_click() {
        assert!(can_open_dialog(&Operation::DoubleClick));
    }

    #[test]
    fn only_controls_a_click_opens_count_as_menu_openers() {
        assert!(opener_control(UIA_MenuItemControlTypeId));
        assert!(opener_control(UIA_ButtonControlTypeId));
        for other in [
            UIA_SplitButtonControlTypeId,
            UIA_HyperlinkControlTypeId,
            UIA_TabItemControlTypeId,
            UIA_CheckBoxControlTypeId,
        ] {
            assert!(!opener_control(other));
        }
    }
}
