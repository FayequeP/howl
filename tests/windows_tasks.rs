#![cfg(windows)]

use std::{
    cell::RefCell,
    env, fs, io,
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
    process::{Child, Command},
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use zipline::{
    actions::{
        NativeExecutor,
        contract::{Action, ActionError, ActionExecutor, Receipt, Route},
    },
    browser::{
        CdpBrowser, CdpConfig,
        contract::{Browser, BrowserDriver},
    },
    commands::{Grammar, same_name},
    core::contract::{Engine, StepOutcome},
    safety::{
        FixedPolicy,
        contract::{Decision, Impact, Proposal, SafetyGate},
    },
    uia::{
        NativeUi, NativeUiEvents,
        contract::{Element, Role, Snapshot, UiEvent, UiEvents, UiReader},
    },
    verification::{EventVerifier, contract::Verification},
};

const STARTUP: Duration = Duration::from_secs(20);
const EVENT_WAIT: Duration = Duration::from_millis(750);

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

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = env::temp_dir().join(format!("zipline-e2e-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).expect("create isolated task workspace");
        Self(path)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match fs::remove_dir_all(&self.0) {
                Ok(()) => break,
                Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
                Err(error) => {
                    eprintln!("could not clean up {}: {error}", self.0.display());
                    break;
                }
            }
        }
    }
}

fn system_app(exe: &str) -> Command {
    let root = PathBuf::from(env::var_os("SystemRoot").expect("SystemRoot"));
    Command::new(root.join(exe))
}

struct Window(HWND, bool);

impl Drop for Window {
    fn drop(&mut self) {
        if self.1 {
            unsafe {
                let _ = PostMessageW(Some(self.0), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

struct Launched(Child);

impl Drop for Launched {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn windows_with(title: impl Fn(&str) -> bool, classes: &[&str]) -> Vec<HWND> {
    let mut found = Vec::new();
    let mut next = unsafe { GetTopWindow(None) };
    while let Ok(window) = next {
        if unsafe { IsWindowVisible(window) }.as_bool() {
            let mut buffer = [0; 512];
            let count = unsafe { GetWindowTextW(window, &mut buffer) };
            if count > 0 && title(&String::from_utf16_lossy(&buffer[..count as usize])) {
                let count = unsafe { GetClassNameW(window, &mut buffer) };
                if count > 0
                    && classes
                        .contains(&String::from_utf16_lossy(&buffer[..count as usize]).as_str())
                {
                    found.push(window);
                }
            }
        }
        next = unsafe { GetWindow(window, GW_HWNDNEXT) };
    }
    found
}

fn window(description: &str, find: impl Fn() -> Vec<HWND>) -> Window {
    Window(
        until(description, || match find().as_slice() {
            [one] => Some(*one),
            _ => None,
        }),
        true,
    )
}

fn native(window: &Window) -> (NativeUi, NativeUiEvents, NativeExecutor) {
    until("attach to the app UI Automation tree", || {
        NativeUi::for_window(window.0).ok()
    })
}

fn wait_for(reader: &mut impl UiReader, description: &str, predicate: impl Fn(&Element) -> bool) {
    let mut last = Vec::new();
    let deadline = Instant::now() + STARTUP;
    while Instant::now() < deadline {
        let snapshot = reader.snapshot();
        if snapshot.elements.iter().any(&predicate) {
            return;
        }
        last = snapshot
            .elements
            .into_iter()
            .map(|e| (e.role, e.name))
            .collect();
        thread::sleep(Duration::from_millis(100));
    }
    panic!("timed out: {description}; last accessible elements: {last:?}");
}

struct Foreground<'a>(&'a mut NativeExecutor);

impl ActionExecutor for Foreground<'_> {
    fn execute(&mut self, action: &Action, _: Route) -> Result<Receipt, ActionError> {
        self.0.execute(action, Route::ForegroundAllowed)
    }
}

fn run_step(
    reader: &mut dyn UiReader,
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
    command: &str,
) -> StepOutcome {
    struct ApproveIsolatedTestStep;

    impl SafetyGate for ApproveIsolatedTestStep {
        fn assess(&self, proposal: &Proposal) -> Decision {
            match FixedPolicy.assess(proposal) {
                Decision::Confirm(Impact::Unknown) => Decision::Allow,
                decision => decision,
            }
        }
    }

    let outcome = Engine {
        reader,
        events,
        commands: &Grammar,
        safety: &ApproveIsolatedTestStep,
        actions,
        verifier: &mut EventVerifier,
    }
    .run_step(command, EVENT_WAIT);
    println!("  {command}: {outcome:?}");
    outcome
}

fn native_step(
    (reader, events, actions): &mut (NativeUi, NativeUiEvents, NativeExecutor),
    command: &str,
) {
    let outcome = run_step(reader, events, &mut Foreground(actions), command);
    assert!(
        matches!(outcome, StepOutcome::Completed(_)),
        "{command}: {outcome:?}"
    );
}

fn keys(window: &Window, modifiers: &[VIRTUAL_KEY], strokes: &[VIRTUAL_KEY]) {
    until("activate only the task window for keyboard input", || {
        if unsafe { GetForegroundWindow() } != window.0 {
            unsafe {
                let _ = SetForegroundWindow(window.0);
            }
        }
        (unsafe { GetForegroundWindow() } == window.0).then_some(())
    });
    let input = |key, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let mut inputs = Vec::new();
    for &modifier in modifiers {
        inputs.push(input(modifier, KEYBD_EVENT_FLAGS(0)));
    }
    for &stroke in strokes {
        inputs.push(input(stroke, KEYBD_EVENT_FLAGS(0)));
        inputs.push(input(stroke, KEYEVENTF_KEYUP));
    }
    for &modifier in modifiers.iter().rev() {
        inputs.push(input(modifier, KEYEVENTF_KEYUP));
    }
    assert_eq!(unsafe { GetForegroundWindow() }, window.0);
    assert_eq!(
        unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) } as usize,
        inputs.len()
    );
}

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn notepad_writes_and_saves_a_document() {
    let workspace = Workspace::new();
    let name = format!("{}.txt", workspace.0.file_name().unwrap().to_string_lossy());
    let document = workspace.0.join(&name);
    fs::write(&document, "").expect("seed the empty document");
    let notepad = Launched(
        system_app("System32/notepad.exe")
            .arg(&document)
            .spawn()
            .expect("launch Notepad"),
    );
    let mut window = window("Notepad opens the test document", || {
        windows_with(
            |title| title.contains(name.trim_end_matches(".txt")),
            &["Notepad"],
        )
    });
    let mut owner = 0;
    unsafe { GetWindowThreadProcessId(window.0, Some(&mut owner)) };
    // If Notepad reused an existing window, leave the test tab open.
    window.1 = owner == notepad.0.id();
    let mut adapters = native(&window);
    wait_for(&mut adapters.0, "Notepad editor", |e| e.role == Role::Edit);
    let text = "Zipline saved this document";
    native_step(&mut adapters, &format!("type \"{text}\""));
    keys(&window, &[VK_CONTROL], &[VK_S]);
    let saved = until("Notepad saves the test document", || {
        fs::read_to_string(&document)
            .ok()
            .filter(|value| !value.is_empty())
    });
    assert_eq!(saved.trim_start_matches('\u{feff}'), text);
    println!("  verified exact saved document text");
}

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn calculator_evaluates_an_expression() {
    let find = || {
        windows_with(
            |title| title == "Calculator",
            &["CalcFrame", "ApplicationFrameWindow"],
        )
    };
    let previous = find();
    let _launcher = Launched(
        system_app("System32/calc.exe")
            .spawn()
            .expect("launch Calculator"),
    );
    let window = window("a new Calculator window", || {
        find()
            .into_iter()
            .filter(|handle| !previous.contains(handle))
            .collect()
    });
    let mut adapters = native(&window);
    let initial = adapters.0.snapshot();
    if initial
        .elements
        .iter()
        .any(|element| same_name(&element.name, "Seven"))
    {
        for button in ["Seven", "Multiply by", "Six", "Equals"] {
            native_step(&mut adapters, &format!("click {button}"));
        }
    } else {
        // The classic Server Calculator exposes its result through UIA but its keypad
        // has no accessible button names. Use its standard keyboard bindings.
        keys(
            &window,
            &[],
            &[VK_ESCAPE, VK_7, VK_MULTIPLY, VK_6, VK_RETURN],
        );
    }
    wait_for(&mut adapters.0, "Calculator displays 42", |element| {
        matches!(element.name.trim(), "42" | "Display is 42")
    });
    println!("  UI Automation display: 7 × 6 = 42");
}

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn explorer_navigates_and_creates_a_folder() {
    let workspace = Workspace::new();
    let root_name = workspace.0.file_name().unwrap().to_str().unwrap();
    let destination = workspace.0.join(format!("{root_name}-destination"));
    fs::create_dir(&destination).expect("seed the navigation target");
    fs::write(destination.join("Destination marker"), "").expect("seed the navigation marker");
    let destination_name = destination.file_name().unwrap().to_str().unwrap();
    let window = open_explorer(&workspace);
    let mut adapters = native(&window);
    wait_for(
        &mut adapters.0,
        "Explorer lists the destination folder",
        |element| element.name == destination_name,
    );
    native_step(&mut adapters, &format!("click {destination_name}"));
    wait_for(
        &mut adapters.0,
        "Explorer is at the destination",
        |element| element.name == "Destination marker",
    );
    keys(&window, &[VK_CONTROL, VK_SHIFT], &[VK_N]);
    let new_folder = destination.join("New folder");
    until("Explorer creates the folder on disk", || {
        new_folder.is_dir().then_some(())
    });
    keys(&window, &[], &[VK_RETURN]);
    println!("  verified Explorer created a folder inside the navigation target");
}

fn open_explorer(workspace: &Workspace) -> Window {
    let output = system_app("System32/WindowsPowerShell/v1.0/powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"
$ErrorActionPreference = 'Stop'
$path = (Get-Item -LiteralPath $env:ZIPLINE_EXPLORER_WORKSPACE).FullName
$shell = New-Object -ComObject Shell.Application
$shell.Explore($path)
$deadline = [DateTime]::UtcNow.AddSeconds(20)
do {
    $locations = @()
    foreach ($window in $shell.Windows()) {
        $location = [Uri]$window.LocationURL
        $locations += "$($window.Name): $location"
        if ($location -and $location.IsAbsoluteUri -and $location.IsFile -and $location.LocalPath -eq $path) {
            $window.HWND
            exit 0
        }
    }
    Start-Sleep -Milliseconds 100
} while ([DateTime]::UtcNow -lt $deadline)
throw "Explorer did not open '$path'; shell windows: $locations"
"#,
        ])
        .env("ZIPLINE_EXPLORER_WORKSPACE", &workspace.0)
        .output()
        .expect("launch Explorer through the Windows shell");
    assert!(
        output.status.success(),
        "Explorer launch failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let handle = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<isize>()
        .expect("Explorer shell window handle");
    Window(HWND(handle as _), true)
}

const FORM: &str = r#"<!doctype html><title>Zipline local form</title>
<form action="/receipt" method="get">
<label>Display name <input name="name" required></label>
<label>Email address <input name="email" type="email" required></label>
<button>Save response</button>
</form>"#;

fn serve_form(listener: TcpListener, received: mpsc::Sender<String>) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + STARTUP;
    while Instant::now() < deadline {
        let (mut socket, _) = match listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(error) => return Err(error),
        };
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        socket.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut request = String::new();
        let mut reader = BufReader::new(&socket);
        match reader.read_line(&mut request) {
            Ok(0) => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                continue;
            }
            result => {
                result?;
            }
        }
        let target = request
            .split_ascii_whitespace()
            .nth(1)
            .unwrap_or("")
            .to_owned();
        loop {
            request.clear();
            if reader.read_line(&mut request)? == 0 || request == "\r\n" {
                break;
            }
        }
        let receipt = target.strip_prefix("/receipt?");
        let body = if target == "/" {
            FORM
        } else {
            "Response received"
        };
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        )?;
        if let Some(query) = receipt {
            received.send(query.into()).map_err(io::Error::other)?;
            return Ok(());
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "no form submission",
    ))
}

struct BrowserAdapter<'a>(&'a RefCell<CdpBrowser>);

impl UiReader for BrowserAdapter<'_> {
    fn snapshot(&mut self) -> Snapshot {
        self.0.borrow_mut().snapshot()
    }
}

impl UiEvents for BrowserAdapter<'_> {
    fn discard_pending(&mut self) {
        self.0.borrow_mut().discard_pending();
    }

    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
        self.0.borrow_mut().next_event(timeout)
    }
}

impl ActionExecutor for BrowserAdapter<'_> {
    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.0.borrow_mut().execute(action, route)
    }
}

#[test]
#[ignore = "requires installed Google Chrome"]
fn chrome_fills_and_submits_a_local_form() {
    let workspace = Workspace::new();
    let mut browser = CdpBrowser::new(CdpConfig {
        profile_dir: Some(workspace.0.join("chrome-profile")),
        headless: true,
        startup_timeout: STARTUP,
        ..CdpConfig::default()
    });
    browser
        .connect_agent_profile(Browser::Chrome)
        .expect("launch isolated Chrome");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind the form server");
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let (send, receive) = mpsc::channel();
    let server = thread::spawn(move || {
        let result = serve_form(listener, send);
        if let Err(error) = &result {
            eprintln!("form server: {error}");
        }
        result
    });
    until("Chrome accepts navigation to the loopback form", || {
        browser.navigate(&url).ok()
    });
    let browser = RefCell::new(browser);
    let mut reader = BrowserAdapter(&browser);
    let mut events = BrowserAdapter(&browser);
    let mut actions = BrowserAdapter(&browser);
    wait_for(&mut reader, "Chrome exposes the form", |e| {
        e.name == "Display name"
    });
    for command in [
        "type \"Zipline QA + Tests\" into Display name",
        "type \"qa@example.test\" into Email address",
        "click Save response",
    ] {
        assert_eq!(
            run_step(&mut reader, &mut events, &mut actions, command),
            StepOutcome::Completed(Verification::Verified),
            "{command}"
        );
    }
    let query = receive
        .recv_timeout(STARTUP)
        .expect("server received the submitted form");
    assert_eq!(
        form_urlencoded::parse(query.as_bytes()).collect::<Vec<_>>(),
        [
            ("name".into(), "Zipline QA + Tests".into()),
            ("email".into(), "qa@example.test".into())
        ]
    );
    server
        .join()
        .expect("form server thread")
        .expect("serve the form and receipt");
    println!("  loopback HTTP server received both exact form values");
}
