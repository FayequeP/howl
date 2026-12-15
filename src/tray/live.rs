use crate::shell::{self, ConfirmationDetail, PendingClarification, StepResult};
use std::{thread, time::Duration};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GA_ROOT, GW_HWNDNEXT, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetForegroundWindow,
        GetTopWindow, GetWindow, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId,
        IsIconic, IsWindow, IsWindowVisible, WS_EX_TOOLWINDOW,
    },
};
use zipline::{core::contract::StepOutcome, uia::NativeUi};

const LIVE_TIMEOUT: Duration = Duration::from_millis(750);
const CHROME_LAZY_UIA_RETRY: Duration = Duration::from_millis(150);

const IGNORED_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "Progman",
    "WorkerW",
    "ZiplineTrayInstanceWindow",
    "ZiplineActionHint",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetWindow {
    pub hwnd: isize,
    pub title: String,
}

impl TargetWindow {
    pub fn is_alive(&self) -> bool {
        let hwnd = HWND(self.hwnd as *mut _);
        unsafe { IsWindow(Some(hwnd)).as_bool() && IsWindowVisible(hwnd).as_bool() }
    }

    pub fn refreshed_title(&self) -> String {
        window_title(HWND(self.hwnd as *mut _)).unwrap_or_else(|| self.title.clone())
    }
}

/// Find the live desktop app window to target: prefer the current foreground window
/// when it is not Zipline or the Windows shell; otherwise pick the topmost visible
/// non-minimized app window in Z-order.
pub fn find_target_window(ignore_pid: u32) -> Option<TargetWindow> {
    let foreground = unsafe { GetForegroundWindow() };
    if let Some(target) = usable_target(foreground, ignore_pid, false) {
        return Some(target);
    }
    let mut candidate = unsafe { GetTopWindow(None) };
    while let Ok(window) = candidate {
        if let Some(target) = usable_target(window, ignore_pid, true) {
            return Some(target);
        }
        candidate = unsafe { GetWindow(window, GW_HWNDNEXT) };
    }
    None
}

fn usable_target(hwnd: HWND, ignore_pid: u32, require_title: bool) -> Option<TargetWindow> {
    if hwnd.is_invalid() {
        return None;
    }
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    if root.is_invalid() || root != hwnd {
        return None;
    }
    if !unsafe { IsWindowVisible(hwnd).as_bool() } || unsafe { IsIconic(hwnd).as_bool() } {
        return None;
    }
    let mut owner_pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner_pid)) };
    if owner_pid == 0 || owner_pid == ignore_pid {
        return None;
    }
    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        return None;
    }
    let class = window_class(hwnd);
    if IGNORED_CLASSES.iter().any(|&ignored| ignored == class) {
        return None;
    }
    let title = match window_title(hwnd) {
        Some(title) => title,
        None if require_title => return None,
        None if !class.is_empty() => class,
        None => "Active window".into(),
    };
    Some(TargetWindow {
        hwnd: hwnd.0 as isize,
        title,
    })
}

fn window_title(hwnd: HWND) -> Option<String> {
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

fn window_class(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

/// Execute `command` against a live top-level Windows window via UI Automation.
/// Must be called on a non-UI worker thread (initializes COM as MTA).
pub fn run_on_window(
    target: &TargetWindow,
    command: &str,
    spoken: bool,
    pending: Option<&PendingClarification>,
) -> StepResult {
    let hwnd = HWND(target.hwnd as *mut _);
    let Ok((mut reader, mut events, mut actions)) = NativeUi::for_window(hwnd) else {
        return StepResult {
            outcome: StepOutcome::Unmatched,
            message: format!("Could not connect to \"{}\".", target.title),
            clarification: None,
            confirmation: None,
            executed_any: false,
        };
    };

    let first = shell::execute_command(
        &mut reader,
        &mut events,
        &mut actions,
        command,
        spoken,
        pending,
        None,
        LIVE_TIMEOUT,
    );
    if first.outcome == StepOutcome::Unmatched && !first.executed_any {
        // Browsers like Chrome lazily enable their web accessibility tree on the first
        // UIA query; wait briefly and retry once before reporting unmatched.
        thread::sleep(CHROME_LAZY_UIA_RETRY);
        return shell::execute_command(
            &mut reader,
            &mut events,
            &mut actions,
            command,
            spoken,
            pending,
            None,
            LIVE_TIMEOUT,
        );
    }
    first
}

/// Execute a single previously confirmed sensitive action against `target`, then
/// continue any remaining clauses without carrying approval forward.
pub fn run_approved(target: &TargetWindow, confirmed: &ConfirmationDetail) -> StepResult {
    let hwnd = HWND(target.hwnd as *mut _);
    let Ok((mut reader, mut events, mut actions)) = NativeUi::for_window(hwnd) else {
        return StepResult {
            outcome: StepOutcome::Unmatched,
            message: format!("Could not connect to \"{}\".", target.title),
            clarification: None,
            confirmation: None,
            executed_any: false,
        };
    };
    shell::execute_approved(
        &mut reader,
        &mut events,
        &mut actions,
        confirmed,
        LIVE_TIMEOUT,
    )
}
