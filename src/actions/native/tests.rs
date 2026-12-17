use super::*;
use crate::{
    uia::{
        NativeUi,
        contract::{Role, UiEvents, UiReader},
    },
    verification::{
        EventVerifier,
        contract::{Verification, Verifier},
    },
};
use std::{sync::mpsc, thread};
use windows::{
    Win32::Foundation::{LPARAM, WPARAM},
    core::w,
};

struct Desktop {
    previous: HWND,
    target: HWND,
    thread: Option<thread::JoinHandle<()>>,
}

impl Desktop {
    fn open() -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = thread::spawn(move || {
            let create = |name, x| {
                unsafe {
                    CreateWindowExW(
                        WS_EX_TOPMOST,
                        w!("#32770"),
                        name,
                        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                        x,
                        100,
                        300,
                        160,
                        None,
                        None,
                        None,
                        None,
                    )
                }
                .expect("create a native test window")
            };
            let target = create(w!("Howl input target"), 440);
            let previous = create(w!("Howl lease return window"), 100);
            unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("EDIT"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP,
                    20,
                    20,
                    240,
                    25,
                    Some(target),
                    None,
                    None,
                    None,
                )
                .expect("create the test editor");
            }
            tx.send((previous.0 as usize, target.0 as usize)).unwrap();
            let mut msg = MSG::default();
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                if msg.message == WM_APP {
                    break;
                }
                if msg.message == WM_APP + 1 {
                    unsafe {
                        let unlock = [
                            key(VK_MENU, 0, KEYBD_EVENT_FLAGS(0)),
                            key(VK_MENU, 0, KEYEVENTF_KEYUP),
                        ];
                        let _ = SendInput(&unlock, size_of::<INPUT>() as i32);
                        let _ = SetForegroundWindow(previous);
                    }
                    continue;
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            unsafe {
                let _ = DestroyWindow(target);
                let _ = DestroyWindow(previous);
            }
        });
        let (previous, target) = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("start desktop fixtures");
        Self {
            previous: HWND(previous as _),
            target: HWND(target as _),
            thread: Some(thread),
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe { PostMessageW(Some(self.target), WM_APP, WPARAM(0), LPARAM(0)) }.unwrap();
        self.thread.take().unwrap().join().unwrap();
    }
}

#[track_caller]
fn expect_foreground(window: HWND) {
    let start = Instant::now();
    while unsafe { GetForegroundWindow() } != window && start.elapsed() < Duration::from_secs(1) {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(unsafe { GetForegroundWindow() }, window);
}

#[test]
#[ignore = "requires an unlocked Windows desktop that grants foreground activation"]
fn send_input_requires_a_live_lease_and_produces_native_evidence() {
    let desktop = Desktop::open();
    let start = Instant::now();
    while unsafe { GetForegroundWindow() } != desktop.previous
        && start.elapsed() < Duration::from_secs(2)
    {
        unsafe { PostMessageW(Some(desktop.previous), WM_APP + 1, WPARAM(0), LPARAM(0)) }.unwrap();
        thread::sleep(Duration::from_millis(100));
    }
    expect_foreground(desktop.previous);
    let (mut reader, mut events, executor) = NativeUi::for_window(desktop.target).unwrap();
    let editor = reader
        .snapshot()
        .elements
        .into_iter()
        .find(|element| element.role == Role::Edit)
        .expect("native UIA editor")
        .reference;
    let action = Action {
        target: editor,
        operation: Operation::SetValue("Fallback via SendInput".into()),
    };

    events.discard_pending();
    assert_eq!(
        executor.execute_with(&action, Route::BackgroundOnly, |_, _| Ok(false)),
        Err(ActionError::NeedsForeground)
    );
    expect_foreground(desktop.previous);
    assert_eq!(
        EventVerifier.verify(
            receipt_for(&action),
            &mut events,
            Duration::from_millis(100)
        ),
        Verification::Unknown
    );

    {
        let lease = ForegroundLease {
            start: Instant::now() - LEASE_DURATION,
            ..ForegroundLease::acquire(desktop.target).expect("acquire foreground for expiry check")
        };
        assert_eq!(lease.check(), Err(ActionError::Unavailable));
    }
    expect_foreground(desktop.previous);

    events.discard_pending();
    let receipt = executor
        .execute_with(&action, Route::ForegroundAllowed, |_, _| Ok(false))
        .expect("SendInput dispatch with a valid foreground lease");
    assert_eq!(
        EventVerifier.verify(receipt, &mut events, Duration::from_secs(3)),
        Verification::Verified
    );
    expect_foreground(desktop.previous);
    let Operation::SetValue(text) = &action.operation else {
        unreachable!()
    };
    crate::uia::native::assert_document_text(&executor.session.element(editor).unwrap(), text);
}

#[test]
fn every_synthesized_event_carries_the_howl_tag() {
    let keyboard = key(VK_S, 0, KEYEVENTF_KEYUP);
    let pointer = mouse(0, 0, 0, MOUSEEVENTF_LEFTDOWN);
    unsafe {
        assert!(super::super::is_synthetic_input(
            keyboard.Anonymous.ki.dwExtraInfo
        ));
        assert!(super::super::is_synthetic_input(
            pointer.Anonymous.mi.dwExtraInfo
        ));
    }
    assert!(
        !super::super::is_synthetic_input(0),
        "the user's input carries no tag"
    );
}

/// A pattern call that failed or timed out may have acted, while a check that failed
/// before any call sent nothing.
#[test]
fn a_failed_pattern_call_may_have_acted_and_a_failed_check_sent_nothing() {
    let timed_out = || Error::from_hresult(windows::Win32::Foundation::E_FAIL);
    assert_eq!(dispatch_failed(timed_out()), ActionError::Interrupted);
    assert_eq!(action_error(timed_out()), ActionError::Unavailable);
}
