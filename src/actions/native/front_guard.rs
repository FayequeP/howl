//! Gives the front back to the window the user was in when the app a background action
//! went to brings itself forward. Windows refuses that while the user is active, but
//! allows it once there has been no input for the foreground lock time-out
//! (`SPI_GETFOREGROUNDLOCKTIMEOUT`), and the next key would then go to the wrong app.

use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    UI::{
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible, SetForegroundWindow,
        },
    },
};

/// An app may handle a click only after the call that sent it returned.
const GUARD_DURATION: Duration = Duration::from_secs(2);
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
/// [`GUARD_DURATION`], or until the user gives any input or Howl brings a window forward
/// itself, a window of `target` that comes to the front is put back behind the one in
/// front now. Nothing is guarded when `target` is already in front.
pub(super) fn guard_front(target: Option<u32>) {
    let claimed = *claims();
    let (Some(target), Some(input)) = (target, last_input()) else {
        return;
    };
    let front = unsafe { GetForegroundWindow() };
    if front.is_invalid() || process_of(front) == target {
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
                    if *claims != claimed || last_input() != Some(input) {
                        return;
                    }
                    if process_of(unsafe { GetForegroundWindow() }) == target
                        && (!unsafe { IsWindowVisible(front) }.as_bool()
                            || !unsafe { SetForegroundWindow(front) }.as_bool())
                    {
                        return;
                    }
                }
                thread::sleep(POLL);
            }
        });
}

fn process_of(window: HWND) -> u32 {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
    process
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
