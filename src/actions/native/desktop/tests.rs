use super::*;
use crate::actions::desktop::WindowQuery;
use std::sync::mpsc;
use windows::{
    Win32::{Foundation::WPARAM, UI::WindowsAndMessaging::FindWindowW},
    core::w,
};

/// A visible window owned by this test process, shown without activation.
struct OwnWindow(HWND);

impl OwnWindow {
    fn new(title: PCWSTR) -> Self {
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("#32770"),
                title,
                WS_OVERLAPPEDWINDOW,
                40,
                40,
                320,
                160,
                None,
                None,
                None,
                None,
            )
        }
        .expect("create a window in this process");
        unsafe {
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        }
        Self(window)
    }
}

impl Drop for OwnWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

#[test]
fn shell_and_zipline_windows_are_refused_as_targets() {
    let confirm = OwnWindow::new(w!("Zipline \u{b7} Confirm action"));
    let reference = window_ref(confirm.0).unwrap();
    assert!(is_live(reference));
    assert!(
        top_level_windows().unwrap().contains(&confirm.0),
        "EnumWindows lists every top-level window, ours included"
    );
    assert_eq!(
        resolve(&WindowSelector::Window(reference)),
        Err(DesktopError::NotAppWindow),
        "a reference to Zipline's own dialog is refused"
    );
    assert_eq!(
        resolve(&WindowSelector::Query(WindowQuery::title(
            "Zipline \u{b7} Confirm action"
        ))),
        Err(DesktopError::NoMatch),
        "a query never finds Zipline's own dialog"
    );
    assert!(
        !windows()
            .unwrap()
            .iter()
            .any(|info| info.window.process_id == std::process::id())
    );
    for class in [w!("Progman"), w!("Shell_TrayWnd")] {
        let Ok(shell) = (unsafe { FindWindowW(class, PCWSTR::null()) }) else {
            println!("no {} window on this desktop", unsafe { class.display() });
            continue;
        };
        let Some(reference) = window_ref(shell).filter(|&reference| is_live(reference)) else {
            println!("{} is not visible here", unsafe { class.display() });
            continue;
        };
        assert_eq!(
            resolve(&WindowSelector::Window(reference)),
            Err(DesktopError::NotAppWindow),
            "{}",
            unsafe { class.display() }
        );
    }
}

/// A Notepad process this test started, killed when dropped.
struct Notepad {
    child: std::process::Child,
    window: WindowRef,
}

impl Notepad {
    fn open() -> Self {
        let child = Command::new(
            PathBuf::from(env::var_os("SystemRoot").unwrap()).join(r"System32\notepad.exe"),
        )
        .spawn()
        .expect("launch Notepad");
        let id = child.id();
        let start = Instant::now();
        let window = loop {
            if let Some(window) = windows()
                .unwrap_or_default()
                .into_iter()
                .find(|info| info.window.process_id == id)
            {
                break window.window;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "Notepad opens");
            thread::sleep(Duration::from_millis(100));
        };
        Self { child, window }
    }

    fn text(&self) -> String {
        let edit = unsafe { FindWindowExW(Some(handle(self.window)), None, w!("Edit"), None) }
            .expect("classic Notepad's edit control");
        window_text(edit)
    }
}

impl Drop for Notepad {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Activate a window from the test. A fresh test process has no foreground rights, so this
/// taps Alt first, as the native lease test does: Windows then allows activation.
fn bring_to_front(window: HWND) {
    let start = Instant::now();
    while unsafe { GetForegroundWindow() } != window {
        let alt = [
            key(VK_MENU, 0, KEYBD_EVENT_FLAGS(0)),
            key(VK_MENU, 0, KEYEVENTF_KEYUP),
        ];
        unsafe {
            SendInput(&alt, size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(window);
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "the test can activate a window"
        );
        thread::sleep(Duration::from_millis(20));
    }
    while user_input_held() {
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "the Alt tap is processed"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "requires an unlocked Windows desktop that grants foreground activation"]
fn a_press_is_refused_when_the_foreground_moves_away_inside_the_lease() {
    let target = Notepad::open();
    let other = Notepad::open();
    let chord = "Z".parse::<Chord>().unwrap();
    let result = press_with(&WindowSelector::Window(target.window), &chord, || {
        bring_to_front(handle(other.window));
    });
    println!("  press with the foreground moved to another window -> {result:?}");
    assert_eq!(result.map(|_| ()), Err(DesktopError::FocusLost));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(target.text(), "", "the target received nothing");
    assert_eq!(other.text(), "", "the window in front received nothing");
}

#[test]
#[ignore = "requires an unlocked Windows desktop that grants foreground activation"]
fn a_press_is_refused_when_the_target_cannot_come_to_the_front() {
    let target = Notepad::open();
    let (send, receive) = mpsc::channel();
    let pump = thread::spawn(move || {
        let front = OwnWindow::new(w!("Zipline foreground lock holder"));
        send.send(front.0.0 as usize).unwrap();
        let mut message = MSG::default();
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            if message.message == WM_APP {
                break;
            }
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    });
    let front = HWND(receive.recv().unwrap() as *mut c_void);
    bring_to_front(front);
    unsafe { LockSetForegroundWindow(LSFW_LOCK) }.expect("the foreground process locks activation");
    let result = press(
        &WindowSelector::Window(target.window),
        &"Z".parse::<Chord>().unwrap(),
    );
    unsafe { LockSetForegroundWindow(LSFW_UNLOCK) }.expect("unlock activation");
    println!("  press while activation is locked -> {result:?}");
    unsafe { PostMessageW(Some(front), WM_APP, WPARAM(0), LPARAM(0)) }.unwrap();
    pump.join().unwrap();
    assert_eq!(result.map(|_| ()), Err(DesktopError::FocusRefused));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(target.text(), "", "the target received nothing");
}
