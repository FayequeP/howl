use super::{ForegroundLease, key, user_input_held};
use crate::actions::desktop::{
    AppSpec, Chord, DesktopAction, DesktopError, DesktopExecutor, DesktopReport, MAX_WAIT,
    OpenReport, PressReport, SwitchReport, WaitCondition, WaitReport, WindowInfo, WindowRef,
    WindowSelector, attribute_launch, is_app_window, select_window, window_changes,
};
use std::{
    collections::HashMap,
    env,
    ffi::c_void,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND},
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        System::{
            Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

/// How long a key press waits for a window-level change before reporting none.
const PRESS_SETTLE: Duration = Duration::from_secs(1);
const SWITCH_SETTLE: Duration = Duration::from_secs(1);
/// After a launcher exits with no new window, how long to wait before accepting that it
/// handed off to a window that already existed.
const REUSE_GRACE: Duration = Duration::from_millis(1_500);
const POLL: Duration = Duration::from_millis(25);

/// Carries out [`DesktopAction`]s on the interactive Windows desktop with Win32 calls. It
/// needs no UI Automation session; pair it with one through [`super::NativeExecutor::window`].
#[derive(Debug, Default)]
pub struct NativeDesktop;

impl NativeDesktop {
    pub fn new() -> Self {
        Self
    }

    /// Visible application windows, front first.
    pub fn windows(&self) -> Vec<WindowInfo> {
        windows()
    }
}

impl DesktopExecutor for NativeDesktop {
    fn execute(&mut self, action: &DesktopAction) -> Result<DesktopReport, DesktopError> {
        match action {
            DesktopAction::Press { target, chord } => {
                press(target, chord).map(DesktopReport::Pressed)
            }
            DesktopAction::Open { app, timeout } => open(app, *timeout).map(DesktopReport::Opened),
            DesktopAction::SwitchTo(target) => switch_to(target).map(DesktopReport::Switched),
            DesktopAction::Wait { condition, timeout } => {
                wait(condition, *timeout).map(DesktopReport::Waited)
            }
        }
    }
}

impl super::NativeExecutor {
    /// The window this executor's UI Automation session is bound to, for window-level actions.
    pub fn window(&self) -> Option<WindowRef> {
        window_ref(self.session.window)
    }
}

fn handle(window: WindowRef) -> HWND {
    HWND(window.handle as *mut c_void)
}

fn window_ref(window: HWND) -> Option<WindowRef> {
    let mut process_id = 0;
    let thread_id = unsafe { GetWindowThreadProcessId(window, Some(&mut process_id)) };
    (thread_id != 0 && process_id != 0).then_some(WindowRef {
        handle: window.0 as usize,
        process_id,
        thread_id,
    })
}

/// The window still exists, is visible, and its handle still belongs to the same thread.
fn is_live(window: WindowRef) -> bool {
    let hwnd = handle(window);
    unsafe { IsWindow(Some(hwnd)) }.as_bool()
        && unsafe { IsWindowVisible(hwnd) }.as_bool()
        && window_ref(hwnd) == Some(window)
}

fn window_text(window: HWND) -> String {
    let mut buffer = [0; 512];
    let length = unsafe { GetWindowTextW(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

fn class_name(window: HWND) -> String {
    let mut buffer = [0; 256];
    let length = unsafe { GetClassNameW(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

fn is_cloaked(window: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    }
    .is_ok()
        && cloaked != 0
}

fn process_name(process_id: u32) -> String {
    let Ok(process) =
        (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) })
    else {
        return String::new();
    };
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    let read = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    };
    unsafe {
        let _ = CloseHandle(process);
    }
    if read.is_err() {
        return String::new();
    }
    let path = String::from_utf16_lossy(&buffer[..length as usize]);
    path.rsplit('\\').next().unwrap_or_default().to_owned()
}

fn describe(window: HWND, names: &mut HashMap<u32, String>) -> Option<WindowInfo> {
    let reference = window_ref(window)?;
    let owner = unsafe { GetWindow(window, GW_OWNER) }
        .ok()
        .map(|owner| owner.0 as usize);
    Some(WindowInfo {
        window: reference,
        title: window_text(window),
        class: class_name(window),
        process: names
            .entry(reference.process_id)
            .or_insert_with(|| process_name(reference.process_id))
            .clone(),
        owner,
    })
}

fn windows() -> Vec<WindowInfo> {
    let mut names = HashMap::new();
    let mut found = Vec::new();
    let mut next = unsafe { GetTopWindow(None) };
    while let Ok(window) = next {
        if unsafe { IsWindowVisible(window) }.as_bool() {
            let ex_style = unsafe { GetWindowLongW(window, GWL_EXSTYLE) } as u32;
            let title = window_text(window);
            if is_app_window(&class_name(window), &title, ex_style, is_cloaked(window))
                && let Some(info) = describe(window, &mut names)
            {
                found.push(info);
            }
        }
        next = unsafe { GetWindow(window, GW_HWNDNEXT) };
    }
    found
}

fn foreground() -> Option<WindowInfo> {
    let window = unsafe { GetForegroundWindow() };
    (!window.is_invalid())
        .then(|| describe(window, &mut HashMap::new()))
        .flatten()
}

fn resolve(selector: &WindowSelector) -> Result<WindowInfo, DesktopError> {
    match selector {
        WindowSelector::Window(window) if is_live(*window) => {
            describe(handle(*window), &mut HashMap::new()).ok_or(DesktopError::StaleWindow)
        }
        WindowSelector::Window(_) => Err(DesktopError::StaleWindow),
        WindowSelector::Query(_) => select_window(&windows(), selector),
    }
}

fn press(target: &WindowSelector, chord: &Chord) -> Result<PressReport, DesktopError> {
    let strokes = chord.strokes()?;
    let target = resolve(target)?;
    let window = handle(target.window);
    if unsafe { IsIconic(window) }.as_bool() {
        return Err(DesktopError::Minimized);
    }
    if !unsafe { IsWindowEnabled(window) }.as_bool() {
        return Err(DesktopError::Disabled);
    }
    let inputs = strokes
        .iter()
        .map(|stroke| {
            let virtual_key = VIRTUAL_KEY(stroke.virtual_key);
            let scan = unsafe { MapVirtualKeyW(u32::from(stroke.virtual_key), MAPVK_VK_TO_VSC) };
            let mut flags = KEYBD_EVENT_FLAGS(0);
            if stroke.up {
                flags |= KEYEVENTF_KEYUP;
            }
            if stroke.extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            key(virtual_key, scan as u16, flags)
        })
        .collect::<Vec<_>>();
    if user_input_held() {
        return Err(DesktopError::UserInputActive);
    }
    let before = windows();
    let lease = ForegroundLease::acquire(window).map_err(|_| DesktopError::FocusRefused)?;
    send_keys(lease, &inputs)?;
    let start = Instant::now();
    let changes = loop {
        let title = is_live(target.window).then(|| window_text(window));
        let changes = window_changes(
            &target,
            &before,
            &windows(),
            title.as_deref(),
            foreground().as_ref(),
        );
        if !changes.is_empty() || start.elapsed() >= PRESS_SETTLE {
            break changes;
        }
        thread::sleep(POLL);
    };
    Ok(PressReport {
        target,
        chord: *chord,
        changes,
        foreground: foreground(),
    })
}

/// Send a key sequence inside the lease. Keys go only to the leased window: the user must
/// not be holding a modifier or mouse button, and the window must still be in front. The
/// lease does not restore the previous window, because input already queued to the target
/// cannot be recalled, and whatever the keys opened should stay in front.
fn send_keys(mut lease: ForegroundLease, inputs: &[INPUT]) -> Result<(), DesktopError> {
    lease.restore = false;
    if user_input_held() {
        return Err(DesktopError::UserInputActive);
    }
    lease.check().map_err(|_| DesktopError::FocusLost)?;
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) } as usize;
    if sent < inputs.len() {
        if sent > 0 {
            let releases = inputs[sent..]
                .iter()
                .filter(|input| unsafe { input.Anonymous.ki.dwFlags }.contains(KEYEVENTF_KEYUP))
                .copied()
                .collect::<Vec<_>>();
            unsafe { SendInput(&releases, size_of::<INPUT>() as i32) };
        }
        return Err(DesktopError::InputRejected);
    }
    Ok(())
}

fn registered_app(file: &str) -> Option<PathBuf> {
    let subkey = HSTRING::from(format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{file}"
    ));
    let read = |root: HKEY| {
        let mut buffer = vec![0u16; 4096];
        let mut bytes = (buffer.len() * 2) as u32;
        unsafe {
            RegGetValueW(
                root,
                &subkey,
                PCWSTR::null(),
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        }
        .ok()
        .ok()?;
        let length = (bytes as usize / 2).min(buffer.len());
        let value = String::from_utf16_lossy(&buffer[..length]);
        let value = value.trim_end_matches('\0').trim().trim_matches('"');
        (!value.is_empty()).then(|| PathBuf::from(value))
    };
    read(HKEY_CURRENT_USER).or_else(|| read(HKEY_LOCAL_MACHINE))
}

fn search_directories() -> Vec<PathBuf> {
    let root = env::var_os("SystemRoot").map(PathBuf::from);
    root.iter()
        .flat_map(|root| [root.join("System32"), root.clone()])
        .chain(env::var_os("PATH").iter().flat_map(env::split_paths))
        .filter(|directory| directory.is_absolute())
        .collect()
}

fn open(app: &AppSpec, timeout: Duration) -> Result<OpenReport, DesktopError> {
    if timeout > MAX_WAIT {
        return Err(DesktopError::TimeoutTooLong);
    }
    let program = app.resolve(registered_app, &search_directories(), Path::is_file)?;
    let before = windows();
    let mut child = Command::new(&program)
        .current_dir(program.parent().unwrap_or(Path::new(r"C:\")))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| DesktopError::LaunchFailed(error.to_string()))?;
    let process_id = child.id();
    let name = program
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let start = Instant::now();
    let mut exited = None;
    let window = loop {
        if exited.is_none() && matches!(child.try_wait(), Ok(Some(_))) {
            exited = Some(Instant::now());
        }
        let timed_out = start.elapsed() >= timeout;
        let allow_reuse = timed_out || exited.is_some_and(|at| at.elapsed() >= REUSE_GRACE);
        let attributed = attribute_launch(
            &before,
            &windows(),
            process_id,
            &name,
            foreground().map(|window| window.window),
            allow_reuse,
        );
        if attributed.is_some() || timed_out {
            break attributed;
        }
        thread::sleep(POLL * 2);
    };
    Ok(OpenReport {
        program,
        process_id,
        window,
        exit_code: child
            .try_wait()
            .ok()
            .flatten()
            .and_then(|status| status.code()),
    })
}

fn switch_to(target: &WindowSelector) -> Result<SwitchReport, DesktopError> {
    let window = resolve(target)?;
    let hwnd = handle(window.window);
    let restored = unsafe { IsIconic(hwnd) }.as_bool();
    if restored {
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
    }
    if unsafe { GetForegroundWindow() } != hwnd {
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
    }
    let start = Instant::now();
    loop {
        let report = SwitchReport {
            window: window.clone(),
            restored,
            foreground: foreground(),
        };
        if report.activated() || start.elapsed() >= SWITCH_SETTLE {
            return Ok(report);
        }
        thread::sleep(POLL);
    }
}

fn wait(condition: &WaitCondition, timeout: Duration) -> Result<WaitReport, DesktopError> {
    if timeout > MAX_WAIT {
        return Err(DesktopError::TimeoutTooLong);
    }
    if let WaitCondition::Appears(query) | WaitCondition::Closes(query) = condition {
        query.check()?;
    }
    let start = Instant::now();
    let mut seen = None;
    let mut first = true;
    loop {
        let (met, window) = match condition {
            WaitCondition::Appears(query) => {
                let found = windows().into_iter().find(|window| query.matches(window));
                (found.is_some(), found)
            }
            WaitCondition::Closes(query) => {
                let found = windows().into_iter().find(|window| query.matches(window));
                let met = found.is_none();
                if found.is_some() {
                    seen = found;
                }
                (met, seen.clone())
            }
            WaitCondition::ClosesWindow(window) => {
                let met = !is_live(*window);
                if !met && seen.is_none() {
                    seen = describe(handle(*window), &mut HashMap::new());
                }
                (met, seen.clone())
            }
        };
        let elapsed = start.elapsed();
        if met || elapsed >= timeout {
            return Ok(WaitReport {
                condition: condition.clone(),
                met,
                window,
                already: met && first,
                elapsed,
            });
        }
        first = false;
        thread::sleep((POLL * 2).min(timeout - elapsed));
    }
}
