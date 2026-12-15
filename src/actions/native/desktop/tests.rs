use super::*;
use crate::actions::desktop::WindowQuery;
use windows::{Win32::UI::WindowsAndMessaging::FindWindowW, core::w};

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

/// A separate process that comes to the front and then locks foreground activation, so
/// another process's `SetForegroundWindow` is refused. Windows does not hold a process to its
/// own lock, so the lock must come from another process.
const LOCK_HOLDER: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class ZiplineForeground {
    [DllImport("user32.dll")] public static extern bool LockSetForegroundWindow(uint code);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
}
'@
$form = New-Object Windows.Forms.Form
$form.Text = 'Zipline foreground lock holder'
$state = @{ locked = $false }
$timer = New-Object Windows.Forms.Timer
$timer.Interval = 20
$timer.Add_Tick({
    if (Test-Path -LiteralPath $env:ZIPLINE_UNLOCK) {
        [void][ZiplineForeground]::LockSetForegroundWindow(2)
        $form.Close()
    } elseif (-not $state.locked -and (Test-Path -LiteralPath $env:ZIPLINE_LOCK) -and
              [ZiplineForeground]::GetForegroundWindow() -eq $form.Handle) {
        $state.locked = [ZiplineForeground]::LockSetForegroundWindow(1)
        if ($state.locked) { Set-Content -LiteralPath $env:ZIPLINE_LOCKED -Value 'locked' }
    }
})
$timer.Start()
[Windows.Forms.Application]::Run($form)
"#;

#[test]
#[ignore = "requires an unlocked Windows desktop that grants foreground activation"]
fn a_press_is_refused_when_the_target_cannot_come_to_the_front() {
    let target = Notepad::open();
    let signals = env::temp_dir().join(format!(
        "zipline-lock-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&signals).unwrap();
    let [lock, locked, unlock] = ["lock", "locked", "unlock"].map(|name| signals.join(name));
    let mut holder = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-Command",
            LOCK_HOLDER,
        ])
        .env("ZIPLINE_LOCK", &lock)
        .env("ZIPLINE_LOCKED", &locked)
        .env("ZIPLINE_UNLOCK", &unlock)
        .stdout(Stdio::null())
        .spawn()
        .expect("start the lock holder");
    let id = holder.id();
    let start = Instant::now();
    let front = loop {
        if let Some(window) = windows()
            .unwrap_or_default()
            .into_iter()
            .find(|info| info.window.process_id == id)
        {
            break handle(window.window);
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "the lock holder opens"
        );
        thread::sleep(Duration::from_millis(100));
    };
    bring_to_front(front);
    std::fs::write(&lock, "").unwrap();
    let start = Instant::now();
    while !locked.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the lock holder locked activation"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let result = press(
        &WindowSelector::Window(target.window),
        &"Z".parse::<Chord>().unwrap(),
    );
    let foreground_after = unsafe { GetForegroundWindow() };
    std::fs::write(&unlock, "").unwrap();
    let start = Instant::now();
    while matches!(holder.try_wait(), Ok(None)) && start.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(50));
    }
    let _ = holder.kill();
    let _ = holder.wait();
    let _ = std::fs::remove_dir_all(&signals);
    println!("  press while another process locks activation -> {result:?}");
    assert_eq!(result.map(|_| ()), Err(DesktopError::FocusRefused));
    assert_eq!(
        foreground_after, front,
        "the target never came to the front"
    );
    thread::sleep(Duration::from_millis(300));
    assert_eq!(target.text(), "", "the target received nothing");
}
