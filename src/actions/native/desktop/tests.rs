use super::{super::mouse, *};
use crate::{
    actions::{
        contract::{Action, Operation, Route},
        desktop::WindowQuery,
        stops::run_started,
    },
    app::driver::window::WindowScope,
    core::contract::{InstructionLoop, Operator, Planned, Resolved, Settings, Step, StepOutcome},
    safety::{
        FixedPolicy,
        contract::{Impact, Proposal},
    },
    uia::contract::UiReader,
    verification::{EventVerifier, contract::Verification},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use windows::{
    Win32::{
        System::DataExchange::GetClipboardSequenceNumber, UI::WindowsAndMessaging::FindWindowW,
    },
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
fn shell_and_howl_windows_are_refused_as_targets() {
    let confirm = OwnWindow::new(w!("Howl \u{b7} Confirm action"));
    let reference = window_ref(confirm.0).unwrap();
    assert!(is_live(reference));
    assert!(
        top_level_windows().unwrap().contains(&confirm.0),
        "EnumWindows lists every top-level window, ours included"
    );
    assert_eq!(
        resolve(&WindowSelector::Window(reference)),
        Err(DesktopError::NotAppWindow),
        "a reference to Howl's own dialog is refused"
    );
    assert_eq!(
        resolve(&WindowSelector::Query(WindowQuery::title(
            "Howl \u{b7} Confirm action"
        ))),
        Err(DesktopError::NoMatch),
        "a query never finds Howl's own dialog"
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
    let result = press_with(
        &WindowSelector::Window(target.window),
        &chord,
        || {},
        || bring_to_front(handle(other.window)),
    );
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
    let window = handle(target.window);
    let result = press_with(
        &WindowSelector::Window(target.window),
        &"Z".parse::<Chord>().unwrap(),
        || {
            unsafe {
                let _ = ShowWindow(window, SW_MINIMIZE);
            }
            let start = Instant::now();
            while !unsafe { IsIconic(window) }.as_bool() {
                assert!(
                    start.elapsed() < Duration::from_secs(2),
                    "Notepad minimizes"
                );
                thread::sleep(Duration::from_millis(10));
            }
        },
        || {},
    );
    println!("  press with the target minimized before activation -> {result:?}");
    assert_eq!(result.map(|_| ()), Err(DesktopError::FocusRefused));
    assert!(
        unsafe { IsIconic(window) }.as_bool(),
        "the target was never brought to the front"
    );
    assert_ne!(unsafe { GetForegroundWindow() }, window);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(target.text(), "", "the target received nothing");
}

/// An app whose buttons bring its own window to the front, at once or a little later, as
/// some apps do when they handle a click, and a second app for the user to be typing in,
/// where F9 opens the first one after a moment.
const SELF_ACTIVATING: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form
$form.Text = $env:HOWL_TITLE
$form.Width = 320
$form.Height = 240
$script:clicks = 0
function Add-Button($text, $top, $click) {
    $button = New-Object Windows.Forms.Button
    $button.Text = $text
    $button.Top = $top
    $button.Width = 200
    $button.Add_Click($click)
    $form.Controls.Add($button)
}
function Count-Click { $script:clicks++; $form.Text = "$env:HOWL_TITLE, clicks: $script:clicks" }
if ($env:HOWL_TITLE -like '*notes*') {
    $box = New-Object Windows.Forms.TextBox
    $form.Controls.Add($box)
    $form.Add_Shown({ [void]$box.Focus() })
    Add-Type -AssemblyName Microsoft.VisualBasic
    $timer = New-Object Windows.Forms.Timer
    $timer.Interval = 1500
    $timer.Add_Tick({ $timer.Stop(); [Microsoft.VisualBasic.Interaction]::AppActivate([int]$env:HOWL_OPENS) })
    $box.Add_KeyDown({ if ($_.KeyCode -eq 'F9') { $timer.Start() } })
} else {
    $timer = New-Object Windows.Forms.Timer
    $timer.Add_Tick({ $timer.Stop(); $form.Activate() })
    Add-Button 'Only count' 90 { Count-Click }
    Add-Button 'Raise now' 10 { Count-Click; $form.Activate() }
    Add-Button 'Raise later' 50 { Count-Click; $timer.Interval = 300; $timer.Start() }
    Add-Button 'Raise much later' 130 { Count-Click; $timer.Interval = 1500; $timer.Start() }
}
[Windows.Forms.Application]::Run($form)
"#;

struct SelfActivating {
    child: std::process::Child,
    window: HWND,
    title: String,
}

impl SelfActivating {
    fn open(name: &str) -> Self {
        Self::launch(name, 0)
    }

    /// The app the user types in, where F9 opens `app`.
    fn notes(app: &Self) -> Self {
        Self::launch("notes", app.child.id())
    }

    fn launch(name: &str, opens: u32) -> Self {
        let title = format!("Howl {name} {}", std::process::id());
        let mut app = Self {
            child: Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-STA", "-Command"])
                .arg(SELF_ACTIVATING)
                .env("HOWL_TITLE", &title)
                .env("HOWL_OPENS", opens.to_string())
                .stdout(Stdio::null())
                .spawn()
                .expect("launch the fixture app"),
            window: HWND::default(),
            title,
        };
        let title = HSTRING::from(&app.title);
        let start = Instant::now();
        app.window = loop {
            if let Ok(window) = unsafe { FindWindowW(None, &title) } {
                break window;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "{title} opens");
            thread::sleep(Duration::from_millis(100));
        };
        app
    }

    /// The control that gets the keys typed while this app is in front.
    fn focused(&self) -> HWND {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let thread = unsafe { GetWindowThreadProcessId(self.window, None) };
        unsafe { GetGUIThreadInfo(thread, &mut info) }.expect("read the app's focus");
        info.hwndFocus
    }

    /// The text of the focused control.
    fn typed(&self) -> String {
        let mut text = [0u16; 16];
        let length = unsafe {
            SendMessageW(
                self.focused(),
                WM_GETTEXT,
                Some(windows::Win32::Foundation::WPARAM(text.len())),
                Some(LPARAM(text.as_mut_ptr() as isize)),
            )
        };
        String::from_utf16_lossy(&text[..length.0 as usize])
    }

    fn assert_clicks(&self, clicks: usize) {
        assert_eq!(
            window_text(self.window),
            format!("{}, clicks: {clicks}", self.title)
        );
    }
}

impl Drop for SelfActivating {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Makes this process the one that sent the last input, which Windows wants before it
/// lets a process set the front window or the lock time-out. Moves and presses nothing.
fn send_last_input() {
    let nothing = mouse(0, 0, 0, MOUSE_EVENT_FLAGS(0));
    unsafe { SendInput(&[nothing], size_of::<INPUT>() as i32) };
    thread::sleep(Duration::from_millis(50));
}

/// Types into the window in front from another process, so that the last input is not
/// this one's, as it is not Howl's when the user typed it.
fn type_as_the_user(text: &str) {
    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-STA", "-Command"])
        .arg(
            "Add-Type -AssemblyName System.Windows.Forms; \
             [Windows.Forms.SendKeys]::SendWait($env:HOWL_TEXT)",
        )
        .env("HOWL_TEXT", text)
        .status()
        .expect("type from another process");
    assert!(status.success());
}

/// How long Windows keeps other apps from the front after the last input. At 0, any app
/// may come forward at any time.
struct ForegroundLock(u32);

impl ForegroundLock {
    fn lasting(timeout: u32) -> Self {
        let mut before = 0u32;
        unsafe {
            SystemParametersInfoW(
                SPI_GETFOREGROUNDLOCKTIMEOUT,
                0,
                Some((&raw mut before).cast()),
                Default::default(),
            )
        }
        .expect("read the foreground lock time-out");
        send_last_input();
        Self::set(timeout).expect("change the foreground lock");
        Self(before)
    }

    fn set(timeout: u32) -> windows::core::Result<()> {
        unsafe {
            SystemParametersInfoW(
                SPI_SETFOREGROUNDLOCKTIMEOUT,
                0,
                Some(timeout as usize as *mut c_void),
                Default::default(),
            )
        }
    }
}

impl Drop for ForegroundLock {
    fn drop(&mut self) {
        send_last_input();
        let _ = Self::set(self.0);
    }
}

struct NoQuestions;

impl Operator for NoQuestions {
    fn confirm(&mut self, _planned: &Planned<'_>) -> bool {
        false
    }
}

/// Clicks `button` as a background job does: through the instruction loop, with the
/// background-only route.
fn click_in_background(scope: &mut WindowScope, button: &str) -> StepOutcome {
    InstructionLoop {
        scope,
        safety: &FixedPolicy,
        verifier: &mut EventVerifier,
        operator: &mut NoQuestions,
        settings: Settings {
            route: Route::BackgroundOnly,
            confirm_live: false,
            timeout: Duration::from_secs(1),
        },
    }
    .run(Step::new(|snapshot| {
        match snapshot
            .elements
            .iter()
            .find(|element| element.name == button)
        {
            Some(element) => Resolved::Proposal(Proposal {
                action: Action {
                    target: element.reference,
                    operation: Operation::Invoke,
                },
                impact: Impact::Routine,
            }),
            None => Resolved::Unmatched,
        }
    }))
    .outcome
}

fn attach(app: &SelfActivating) -> WindowScope {
    let start = Instant::now();
    loop {
        if let Ok(mut scope) = WindowScope::attach(app.window, app.title.clone())
            && scope
                .snapshot()
                .elements
                .iter()
                .any(|element| element.name == "Raise later")
        {
            return scope;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the app's buttons are in the tree"
        );
        thread::sleep(Duration::from_millis(100));
    }
}

/// No input for longer than the guard asks of a user who is away.
fn stay_idle() {
    thread::sleep(Duration::from_millis(10_500));
}

/// Whether `window` comes to the front by itself within 3 s and then never leaves it for
/// longer than the guard lasts. Changes nothing, so a reversal is not repaired.
fn comes_and_stays(window: HWND) -> bool {
    let in_front = || unsafe { GetForegroundWindow() } == window;
    let poll = Duration::from_millis(1);
    let start = Instant::now();
    while !in_front() {
        if start.elapsed() > Duration::from_secs(3) {
            return false;
        }
        thread::sleep(poll);
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(2_500) {
        if !in_front() {
            return false;
        }
        thread::sleep(poll);
    }
    true
}

const CLICKED: StepOutcome = StepOutcome::Completed(Verification::Verified);

#[test]
#[ignore = "requires an unlocked Windows desktop that grants foreground activation"]
fn a_background_click_leaves_the_user_typing_where_they_were() {
    let app = SelfActivating::open("app");
    let notes = SelfActivating::notes(&app);
    let mut scope = attach(&app);
    let _lock = ForegroundLock::lasting(0);
    bring_to_front(notes.window);
    let focused = notes.focused();
    let clipboard = unsafe { GetClipboardSequenceNumber() };

    // The app's title changes with each click, so the second one meets a changed window.
    for (clicks, button) in [(1, "Raise now"), (2, "Raise later")] {
        type_as_the_user("a");
        stay_idle();
        assert_eq!(click_in_background(&mut scope, button), CLICKED, "{button}");
        thread::sleep(Duration::from_secs(1));
        assert_eq!(
            unsafe { GetForegroundWindow() },
            notes.window,
            "{button}: the user's window is in front"
        );
        assert_eq!(notes.focused(), focused, "{button}: the caret did not move");
        app.assert_clicks(clicks);
    }
    assert_eq!(unsafe { GetClipboardSequenceNumber() }, clipboard);
    type_as_the_user("z");
    assert_eq!(
        notes.typed(),
        "aaz",
        "every key went to the user's window, the last one after both clicks"
    );
}

#[test]
#[ignore = "requires an unlocked Windows desktop that grants foreground activation"]
fn a_window_brought_forward_on_purpose_after_a_background_click_stays() {
    let app = SelfActivating::open("app");
    let notes = SelfActivating::notes(&app);
    let mut scope = attach(&app);
    let _lock = ForegroundLock::lasting(0);

    bring_to_front(notes.window);
    stay_idle();
    assert_eq!(click_in_background(&mut scope, "Only count"), CLICKED);
    let target = WindowSelector::Window(window_ref(app.window).unwrap());
    switch_to(&target, None).expect("Howl switches to the app");
    assert!(comes_and_stays(app.window), "Howl's own switch stays");

    bring_to_front(notes.window);
    stay_idle();
    assert_eq!(click_in_background(&mut scope, "Only count"), CLICKED);
    let alt = [
        key(VK_MENU, 0, KEYBD_EVENT_FLAGS(0)),
        key(VK_MENU, 0, KEYEVENTF_KEYUP),
    ];
    // Once: trying again would hide a guard that undid it.
    unsafe {
        SendInput(&alt, size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(app.window);
    }
    assert!(comes_and_stays(app.window), "the user's own switch stays");
    app.assert_clicks(2);
}

#[test]
#[ignore = "requires an unlocked Windows desktop that grants foreground activation"]
fn an_app_the_user_opened_just_before_a_background_click_stays() {
    let app = SelfActivating::open("app");
    let notes = SelfActivating::notes(&app);
    let mut scope = attach(&app);
    for (clicks, timeout) in [(1, 0), (2, 200_000)] {
        let _lock = ForegroundLock::lasting(timeout);
        bring_to_front(notes.window);
        type_as_the_user("{F9}");
        assert_eq!(click_in_background(&mut scope, "Only count"), CLICKED);
        assert_eq!(
            unsafe { GetForegroundWindow() },
            notes.window,
            "the click came before the app the user opened"
        );
        assert!(comes_and_stays(app.window), "lock of {timeout} ms");
        app.assert_clicks(clicks);
    }
}

#[test]
#[ignore = "requires an unlocked Windows desktop that grants foreground activation"]
fn after_a_stop_howl_sends_no_input_and_moves_no_window() {
    let app = SelfActivating::open("app");
    let notes = SelfActivating::notes(&app);
    let mut scope = attach(&app);
    let _lock = ForegroundLock::lasting(0);
    let last_input = || {
        let mut info = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        assert!(unsafe { GetLastInputInfo(&mut info) }.as_bool());
        info.dwTime
    };
    // The Stop comes after the click was sent, then while it was about to be.
    for (clicks, stop_first) in [(1, false), (2, true)] {
        bring_to_front(notes.window);
        stay_idle();
        let input = last_input();
        let stop = Arc::new(AtomicBool::new(stop_first));
        let stopped = stop.clone();
        run_started(move || stopped.load(Ordering::SeqCst));
        assert_eq!(click_in_background(&mut scope, "Raise much later"), CLICKED);
        stop.store(true, Ordering::SeqCst);
        assert_eq!(
            unsafe { GetForegroundWindow() },
            notes.window,
            "the Stop came before the app did"
        );
        assert!(
            comes_and_stays(app.window),
            "stopped before the click: {stop_first}"
        );
        assert_eq!(last_input(), input, "no input after the Stop");
        app.assert_clicks(clicks);
    }
}
