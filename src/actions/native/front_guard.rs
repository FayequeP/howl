//! Gives the front back to the window the user was in when the app a background action
//! went to brings itself forward. Windows refuses that while the user is active, but
//! allows it once there has been no input for the foreground lock time-out
//! (`SPI_GETFOREGROUNDLOCKTIMEOUT`), and the next key would then go to the wrong app.

use super::mouse;
use crate::actions::stops;
use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    System::SystemInformation::GetTickCount,
    UI::{
        Input::KeyboardAndMouse::{
            GetLastInputInfo, INPUT, LASTINPUTINFO, MOUSE_EVENT_FLAGS, SendInput,
        },
        WindowsAndMessaging::{
            GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId,
            IsWindowVisible, SPI_GETFOREGROUNDLOCKTIMEOUT, SetForegroundWindow,
            SystemParametersInfoW,
        },
    },
};

/// An app may handle a click only after the call that sent it returned.
const GUARD_DURATION: Duration = Duration::from_secs(2);
/// Something the user opened may take this long to show, with no further input.
const OPENING: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(10);

/// How many times Howl itself has brought a window forward. A guard ends when it changes.
static CLAIMS: Mutex<u64> = Mutex::new(0);

fn claims() -> MutexGuard<'static, u64> {
    CLAIMS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Howl is about to bring a window forward on purpose: no guard may undo it.
pub(super) fn claim_front() {
    *claims() += 1;
}

/// Call before a background action on an app of process `target`. For
/// [`GUARD_DURATION`], or until the user gives any input, the run is stopped or Howl
/// brings a window forward itself, the first window of `target` to come to the front is
/// put back behind the one in front now. Nothing is guarded when `target` is already in
/// front, or when the user is not [`away`], since the window may then be one they just
/// opened.
pub(super) fn guard_front(target: Option<u32>) {
    let claimed = *claims();
    let stopped = stops::current();
    let (Some(target), Some(input)) = (target, last_input()) else {
        return;
    };
    let front = unsafe { GetForegroundWindow() };
    if front.is_invalid() || process_of(front) == target || stopped() || !away(input) {
        return;
    }
    let front = front.0 as usize;
    let _ = thread::Builder::new()
        .name("front-guard".into())
        .spawn(move || {
            let front = HWND(front as *mut _);
            let start = Instant::now();
            while start.elapsed() < GUARD_DURATION {
                {
                    let claims = claims();
                    if *claims != claimed || last_input() != Some(input) || stopped() {
                        return;
                    }
                    // Given the front back while it is still losing it, a window ends up in
                    // front with no focus, and keys go nowhere.
                    if process_of(unsafe { GetForegroundWindow() }) == target && !is_active(front) {
                        if unsafe { IsWindowVisible(front) }.as_bool() && !stopped() {
                            give_front(front);
                        }
                        return;
                    }
                }
                thread::sleep(POLL);
            }
        });
}

/// Windows refuses `SetForegroundWindow` from a process that did not send the last input,
/// often even after the time-out. A mouse event that moves and presses nothing makes
/// Howl that process. It also starts the time-out again, so the app cannot come back.
fn give_front(window: HWND) {
    let nothing = mouse(0, 0, 0, MOUSE_EVENT_FLAGS(0));
    unsafe {
        SendInput(&[nothing], size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(window);
    }
}

/// Whether `window`'s thread still counts one of its windows as the active one.
fn is_active(window: HWND) -> bool {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    let thread = unsafe { GetWindowThreadProcessId(window, None) };
    unsafe { GetGUIThreadInfo(thread, &mut info) }.is_ok() && !info.hwndActive.is_invalid()
}

fn process_of(window: HWND) -> u32 {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
    process
}

/// Whether the user, last active at `input`, has been idle for so long that Windows may
/// let an app bring itself forward while the guard lasts, and that nothing they opened is
/// still about to show.
fn away(input: u32) -> bool {
    let mut lock = 0u32;
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETFOREGROUNDLOCKTIMEOUT,
            0,
            Some((&raw mut lock).cast()),
            Default::default(),
        )
    };
    // The last input can carry a time slightly ahead of the clock.
    let idle = (unsafe { GetTickCount() }.wrapping_sub(input) as i32).max(0);
    let idle = Duration::from_millis(idle as u64);
    read.is_ok() && idle >= OPENING && idle + GUARD_DURATION > Duration::from_millis(lock.into())
}

/// When the user, or Howl's own synthesized input, last pressed or moved anything.
fn last_input() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetLastInputInfo(&mut info) }
        .as_bool()
        .then_some(info.dwTime)
}
