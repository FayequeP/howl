#![cfg(windows)]

use std::{
    env, fs, io,
    path::PathBuf,
    process::{Child, Command},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM},
    System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, TerminateProcess,
    },
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use zipline::{
    actions::{
        NativeDesktop,
        contract::{Action, ActionExecutor, Operation, Route},
        desktop::{
            AppSpec, Attribution, Chord, DesktopAction, DesktopError, DesktopExecutor,
            DesktopReport, OpenReport, PressReport, SwitchReport, TitleMatch, WaitCondition,
            WaitReport, WindowChange, WindowInfo, WindowQuery, WindowRef, WindowSelector,
            process_stem,
        },
    },
    uia::{
        NativeUi,
        contract::{Role, UiReader},
    },
    verification::contract::Verification,
};

const STARTUP: Duration = Duration::from_secs(20);

fn until<T>(description: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + STARTUP;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out: {description}");
        thread::sleep(Duration::from_millis(100));
    }
}

fn nonce() -> String {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("zipline-desktop-{}-{time}", std::process::id())
}

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let path = env::temp_dir().join(nonce());
        fs::create_dir(&path).expect("create isolated test workspace");
        Self(path)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while let Err(error) = fs::remove_dir_all(&self.0) {
            if error.kind() == io::ErrorKind::NotFound || Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

/// A process this test launched, held by handle so cleanup can only end that process, even
/// after its id is reused.
struct Owned(HANDLE);

impl Owned {
    /// Hold the launched process, but only when the window Open returned belongs to it: the
    /// test never kills, or sends input to, a process it cannot prove it started.
    fn launched(report: &OpenReport) -> Self {
        let (window, attribution) = report.window.as_ref().expect("Open returned a window");
        assert_eq!(
            (*attribution, window.window.process_id),
            (Attribution::LaunchedProcess, report.process_id),
            "this test needs a Notepad that opens its own process"
        );
        let process = unsafe {
            OpenProcess(
                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                report.process_id,
            )
        }
        .expect("open the launched process");
        let owned = Self(process);
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(hwnd(window.window), Some(&mut owner)) };
        assert_eq!(
            owner, report.process_id,
            "the handle is the window's process"
        );
        owned
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            let _ = TerminateProcess(self.0, 1);
            let _ = CloseHandle(self.0);
        }
    }
}

struct Launched(Child);

impl Drop for Launched {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn hwnd(window: WindowRef) -> HWND {
    HWND(window.handle as _)
}

fn notepad_path() -> PathBuf {
    PathBuf::from(env::var_os("SystemRoot").expect("SystemRoot")).join(r"System32\notepad.exe")
}

fn run(desktop: &mut NativeDesktop, action: DesktopAction) -> Result<DesktopReport, DesktopError> {
    let result = desktop.execute(&action);
    println!("  {action:?}\n    -> {result:?}");
    result
}

fn open(desktop: &mut NativeDesktop, app: AppSpec) -> (OpenReport, WindowInfo, Owned) {
    let Ok(DesktopReport::Opened(report)) = run(
        desktop,
        DesktopAction::Open {
            app,
            timeout: STARTUP,
        },
    ) else {
        panic!("Notepad launches")
    };
    let owner = Owned::launched(&report);
    let (window, _) = report.window.clone().unwrap();
    (report, window, owner)
}

fn press(
    desktop: &mut NativeDesktop,
    target: WindowRef,
    chord: &str,
) -> Result<PressReport, DesktopError> {
    run(
        desktop,
        DesktopAction::Press {
            target: WindowSelector::Window(target),
            chord: chord.parse::<Chord>().unwrap(),
        },
    )
    .map(|report| match report {
        DesktopReport::Pressed(report) => report,
        other => panic!("unexpected report {other:?}"),
    })
}

fn wait(desktop: &mut NativeDesktop, condition: WaitCondition, timeout: Duration) -> WaitReport {
    match run(desktop, DesktopAction::Wait { condition, timeout }) {
        Ok(DesktopReport::Waited(report)) => report,
        other => panic!("unexpected wait result {other:?}"),
    }
}

fn switch(desktop: &mut NativeDesktop, target: WindowRef) -> SwitchReport {
    match run(
        desktop,
        DesktopAction::SwitchTo(WindowSelector::Window(target)),
    ) {
        Ok(DesktopReport::Switched(report)) => report,
        other => panic!("unexpected switch result {other:?}"),
    }
}

fn hold_shift(up: bool) {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_SHIFT,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                ..Default::default()
            },
        },
    };
    assert_eq!(unsafe { SendInput(&[input], size_of::<INPUT>() as i32) }, 1);
}

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn open_returns_notepads_new_window_and_alt_f4_closes_it() {
    let mut desktop = NativeDesktop::new();
    let (report, window, _owner) = open(&mut desktop, AppSpec::Name("notepad".into()));
    assert_eq!(process_stem(&window.process), "notepad");
    assert!(
        window.title.contains("Notepad"),
        "Notepad's own window: {window:?}"
    );
    assert!(unsafe { IsWindowVisible(hwnd(window.window)) }.as_bool());
    assert!(
        desktop
            .windows()
            .unwrap()
            .iter()
            .any(|other| other.window == window.window),
        "the returned window is a live desktop window"
    );
    assert_eq!(
        DesktopReport::Opened(report).verification(),
        Verification::Verified
    );

    let closed = press(&mut desktop, window.window, "Alt+F4").expect("Alt+F4 is sent");
    let gone = wait(
        &mut desktop,
        WaitCondition::ClosesWindow(window.window),
        Duration::from_secs(10),
    );
    assert!(
        gone.met,
        "Alt+F4 closed the untitled, unchanged Notepad window"
    );
    println!(
        "  Alt+F4 press observed {:?}; the wait saw the window close",
        closed.changes
    );
    assert_eq!(
        press(&mut desktop, window.window, "Enter").map(|_| ()),
        Err(DesktopError::StaleWindow),
        "keys are never sent through a closed window's handle"
    );
}

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn ctrl_s_saves_the_document_to_disk() {
    let workspace = Workspace::new();
    let name = nonce();
    let document = workspace.0.join(format!("{name}.txt"));
    fs::write(&document, "").expect("seed the empty document");
    let notepad = Launched(
        Command::new(notepad_path())
            .arg(&document)
            .spawn()
            .expect("launch Notepad on the test document"),
    );
    let mut desktop = NativeDesktop::new();
    let appeared = wait(
        &mut desktop,
        WaitCondition::Appears(WindowQuery {
            title: Some(TitleMatch::Contains(name.clone())),
            process: Some("notepad".into()),
        }),
        STARTUP,
    );
    assert!(appeared.met, "Notepad shows the test document");
    let window = appeared
        .window
        .expect("the wait names the window that appeared");
    assert_eq!(
        window.window.process_id,
        notepad.0.id(),
        "the document opened in the Notepad process this test started"
    );

    let (mut reader, _events, mut executor) = until("attach UI Automation to Notepad", || {
        NativeUi::for_window(hwnd(window.window)).ok()
    });
    assert_eq!(executor.window(), Some(window.window));
    let editor = until("Notepad exposes its editor", || {
        reader
            .snapshot()
            .elements
            .into_iter()
            .find(|element| matches!(element.role, Role::Edit | Role::Document))
    });
    let text = "Zipline saved this with Ctrl+S";
    executor
        .execute(
            &Action {
                target: editor.reference,
                operation: Operation::SetValue(text.into()),
            },
            Route::BackgroundOnly,
        )
        .expect("set the document text through UI Automation");
    assert_eq!(
        fs::read_to_string(&document).unwrap(),
        "",
        "nothing saved yet"
    );

    let report = press(&mut desktop, window.window, "Ctrl+S").expect("Ctrl+S is sent");
    assert_eq!(report.target.window, window.window);
    let saved = until("Ctrl+S writes the document", || {
        fs::read_to_string(&document)
            .ok()
            .filter(|value| !value.is_empty())
    });
    assert_eq!(saved.trim_start_matches('\u{feff}'), text);
    println!("  verified the exact document text on disk after Ctrl+S");
}

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn ctrl_s_opens_save_as_and_refusals_hold_until_escape_and_switch() {
    let mut desktop = NativeDesktop::new();
    let (_, notepad, _owner) = open(&mut desktop, AppSpec::Path(notepad_path()));
    let report = press(&mut desktop, notepad.window, "Ctrl+S").expect("Ctrl+S is sent");
    let save_as = WindowQuery {
        title: Some(TitleMatch::Exact("Save As".into())),
        process: Some(notepad.process.clone()),
    };
    let appeared = wait(&mut desktop, WaitCondition::Appears(save_as), STARTUP);
    assert!(appeared.met, "Ctrl+S on an untitled document opens Save As");
    let dialog = appeared.window.unwrap();
    assert_eq!(
        dialog.owner,
        Some(notepad.window.handle),
        "the dialog belongs to this Notepad"
    );
    // A cold file dialog can take longer than the press's settle time, so the press may
    // report no change; the wait above is the evidence. Anything it did report must be this.
    if let Some(opened) = report.changes.iter().find_map(|change| match change {
        WindowChange::Opened(window) => Some(window),
        _ => None,
    }) {
        assert_eq!(
            opened.window, dialog.window,
            "the press reported the dialog it opened"
        );
        assert_eq!(
            DesktopReport::Pressed(report.clone()).verification(),
            Verification::Verified
        );
    }

    assert_eq!(
        press(&mut desktop, notepad.window, "Ctrl+S").map(|_| ()),
        Err(DesktopError::Disabled),
        "keys are refused for a window behind its modal dialog"
    );
    hold_shift(false);
    let held = press(&mut desktop, dialog.window, "Escape").map(|_| ());
    hold_shift(true);
    assert_eq!(held, Err(DesktopError::UserInputActive));
    assert!(
        unsafe { IsWindowVisible(hwnd(dialog.window)) }.as_bool(),
        "the refused Escape did not close the dialog"
    );

    let escaped = press(&mut desktop, dialog.window, "Escape").expect("Escape is sent");
    let closed = wait(
        &mut desktop,
        WaitCondition::ClosesWindow(dialog.window),
        Duration::from_secs(10),
    );
    assert!(closed.met, "Escape closed Save As: {escaped:?}");

    unsafe {
        let _ = ShowWindow(hwnd(notepad.window), SW_MINIMIZE);
    }
    until("Notepad minimizes", || {
        unsafe { IsIconic(hwnd(notepad.window)) }
            .as_bool()
            .then_some(())
    });
    assert_eq!(
        press(&mut desktop, notepad.window, "Ctrl+S").map(|_| ()),
        Err(DesktopError::Minimized)
    );
    let switched = switch(&mut desktop, notepad.window);
    assert!(switched.restored);
    assert!(
        switched.activated(),
        "switch observed Notepad in front: {switched:?}"
    );
    assert_eq!(unsafe { GetForegroundWindow() }, hwnd(notepad.window));
    assert!(!unsafe { IsIconic(hwnd(notepad.window)) }.as_bool());
}

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn waits_time_out_honestly_and_observe_a_window_closing() {
    let mut desktop = NativeDesktop::new();
    let timeout = Duration::from_millis(750);
    let never = wait(
        &mut desktop,
        WaitCondition::Appears(WindowQuery::title(nonce())),
        timeout,
    );
    assert!(!never.met);
    assert!(never.window.is_none());
    assert!(
        never.elapsed >= timeout,
        "waited the full timeout: {never:?}"
    );
    assert_eq!(
        DesktopReport::Waited(never).verification(),
        Verification::Unknown
    );

    let (_, notepad, _owner) = open(&mut desktop, AppSpec::Name("notepad".into()));
    let still_open = wait(
        &mut desktop,
        WaitCondition::Closes(WindowQuery {
            title: Some(TitleMatch::Exact(notepad.title.clone())),
            process: Some(notepad.process.clone()),
        }),
        timeout,
    );
    assert!(!still_open.met, "Notepad is still open: {still_open:?}");
    assert!(still_open.elapsed >= timeout);
    assert!(still_open.window.is_some());

    let window = notepad.window;
    let closer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        unsafe {
            let _ = PostMessageW(Some(hwnd(window)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    });
    let closed = wait(
        &mut desktop,
        WaitCondition::ClosesWindow(window),
        Duration::from_secs(10),
    );
    closer.join().unwrap();
    assert!(closed.met, "the wait saw Notepad close: {closed:?}");
    assert!(!closed.already);
    assert_eq!(closed.window.map(|info| info.window), Some(window));
}

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn a_press_reaches_the_named_window_behind_another() {
    let mut desktop = NativeDesktop::new();
    let (_, behind, _behind_owner) = open(&mut desktop, AppSpec::Path(notepad_path()));
    let (_, front, _front_owner) = open(&mut desktop, AppSpec::Name("notepad".into()));
    assert!(switch(&mut desktop, front.window).activated());
    assert_eq!(unsafe { GetForegroundWindow() }, hwnd(front.window));

    let report = press(&mut desktop, behind.window, "Ctrl+S").expect("Ctrl+S is sent");
    let save_as = WindowQuery {
        title: Some(TitleMatch::Exact("Save As".into())),
        process: Some("notepad".into()),
    };
    let appeared = wait(
        &mut desktop,
        WaitCondition::Appears(save_as.clone()),
        STARTUP,
    );
    assert!(appeared.met, "Ctrl+S opened Save As: {report:?}");
    let dialogs = desktop
        .windows()
        .unwrap()
        .into_iter()
        .filter(|window| save_as.matches(window))
        .collect::<Vec<_>>();
    assert_eq!(
        dialogs
            .iter()
            .map(|dialog| dialog.owner)
            .collect::<Vec<_>>(),
        [Some(behind.window.handle)],
        "the dialog belongs to the window behind, and the window in front got nothing"
    );
    assert!(
        unsafe { IsWindowEnabled(hwnd(front.window)) }.as_bool(),
        "the window that was in front has no dialog"
    );
    let dialog = dialogs[0].window;
    press(&mut desktop, dialog, "Escape").expect("Escape is sent");
    assert!(
        wait(
            &mut desktop,
            WaitCondition::ClosesWindow(dialog),
            Duration::from_secs(10)
        )
        .met
    );
}

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn shell_windows_are_refused_without_sending_input() {
    let mut desktop = NativeDesktop::new();
    for class in ["Progman", "Shell_TrayWnd"] {
        let Ok(shell) = (unsafe { FindWindowW(&windows::core::HSTRING::from(class), None) }) else {
            println!("  no {class} window on this desktop");
            continue;
        };
        let mut process_id = 0;
        let thread_id = unsafe { GetWindowThreadProcessId(shell, Some(&mut process_id)) };
        let reference = WindowRef {
            handle: shell.0 as usize,
            process_id,
            thread_id,
        };
        if !unsafe { IsWindowVisible(shell) }.as_bool() {
            println!("  {class} is not visible here");
            continue;
        }
        assert_eq!(
            press(&mut desktop, reference, "Alt+F4").map(|_| ()),
            Err(DesktopError::NotAppWindow),
            "{class}"
        );
        assert!(matches!(
            run(
                &mut desktop,
                DesktopAction::SwitchTo(WindowSelector::Window(reference))
            ),
            Err(DesktopError::NotAppWindow)
        ));
    }
    assert!(
        windows_with_title("Shut Down Windows").is_empty(),
        "Alt+F4 never reached the desktop"
    );
}

fn windows_with_title(title: &str) -> Vec<HWND> {
    let title = windows::core::HSTRING::from(title);
    unsafe { FindWindowW(None, &title) }.into_iter().collect()
}
