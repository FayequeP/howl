use super::{ForegroundLease, key, user_input_held};
use crate::actions::desktop::{
    AppSpec, Chord, DesktopAction, DesktopError, DesktopExecutor, DesktopReport, LaunchGate,
    MAX_WAIT, OpenReport, PressReport, SwitchReport, WaitCondition, WaitReport, WindowInfo,
    WindowRef, WindowSelector, attribute_launch, check_wait, gate_passes, is_target_window,
    select_window, window_changes,
};
use crate::{
    safety::{
        secret_field::{check_chord_into_focus, types_or_pastes},
        windows::is_password_field,
    },
    uia::native::FocusReader,
};
use std::{
    collections::HashMap,
    env,
    ffi::c_void,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM},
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
    core::{BOOL, HSTRING, PCWSTR, PWSTR},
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
pub struct NativeDesktop {
    gate: Option<Arc<LaunchGate>>,
}

impl NativeDesktop {
    pub fn new() -> Self {
        Self::default()
    }

    /// A desktop whose launches can be called off through `gate` until their program
    /// starts.
    pub fn gated(gate: Arc<LaunchGate>) -> Self {
        Self { gate: Some(gate) }
    }

    /// Visible application windows that actions may target, front first. Howl's own
    /// windows are never listed.
    pub fn windows(&self) -> Result<Vec<WindowInfo>, DesktopError> {
        windows()
    }
}

impl DesktopExecutor for NativeDesktop {
    fn execute(&mut self, action: &DesktopAction) -> Result<DesktopReport, DesktopError> {
        match action {
            DesktopAction::Press { target, chord } => {
                press(target, chord).map(DesktopReport::Pressed)
            }
            DesktopAction::Open { app, timeout } => {
                open(app, *timeout, self.gate.as_deref()).map(DesktopReport::Opened)
            }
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

unsafe extern "system" fn collect(window: HWND, list: LPARAM) -> BOOL {
    unsafe { (*(list.0 as *mut Vec<HWND>)).push(window) };
    BOOL(1)
}

/// Every top-level window. `EnumWindows` snapshots the list before calling back, so a window
/// destroyed during the scan cannot end it early; a failed scan is an error, never a short list.
fn top_level_windows() -> Result<Vec<HWND>, DesktopError> {
    let mut list = Vec::<HWND>::new();
    unsafe { EnumWindows(Some(collect), LPARAM(&raw mut list as isize)) }
        .map_err(|_| DesktopError::Unavailable)?;
    Ok(list)
}

fn style(window: HWND) -> (u32, bool) {
    (
        unsafe { GetWindowLongW(window, GWL_EXSTYLE) } as u32,
        is_cloaked(window),
    )
}

fn windows() -> Result<Vec<WindowInfo>, DesktopError> {
    let own = std::process::id();
    let mut names = HashMap::new();
    Ok(top_level_windows()?
        .into_iter()
        .filter(|&window| unsafe { IsWindowVisible(window) }.as_bool())
        .filter_map(|window| {
            let info = describe(window, &mut names)?;
            let (ex_style, cloaked) = style(window);
            is_target_window(&info, ex_style, cloaked, own).then_some(info)
        })
        .collect())
}

fn foreground() -> Option<WindowInfo> {
    let window = unsafe { GetForegroundWindow() };
    (!window.is_invalid())
        .then(|| describe(window, &mut HashMap::new()))
        .flatten()
}

/// Name exactly one target window. A reference gets the same policy as a query: the desktop,
/// the taskbar, cloaked, tool and non-activating windows and Howl's own windows are refused.
fn resolve(selector: &WindowSelector) -> Result<WindowInfo, DesktopError> {
    match selector {
        WindowSelector::Window(window) if is_live(*window) => {
            let hwnd = handle(*window);
            let info = describe(hwnd, &mut HashMap::new()).ok_or(DesktopError::StaleWindow)?;
            if info.window != *window {
                return Err(DesktopError::StaleWindow);
            }
            let (ex_style, cloaked) = style(hwnd);
            if is_target_window(&info, ex_style, cloaked, std::process::id()) {
                Ok(info)
            } else {
                Err(DesktopError::NotAppWindow)
            }
        }
        WindowSelector::Window(_) => Err(DesktopError::StaleWindow),
        WindowSelector::Query(_) => select_window(&windows()?, selector),
    }
}

fn press(target: &WindowSelector, chord: &Chord) -> Result<PressReport, DesktopError> {
    press_with(target, chord, || {}, || {})
}

/// `before_activate` runs after the press's own checks and just before the lease activates
/// the window; `before_send` runs inside the lease just before the final checks. Tests use
/// them to change the desktop at those moments and observe the refusals.
fn press_with(
    target: &WindowSelector,
    chord: &Chord,
    before_activate: impl FnOnce(),
    before_send: impl FnOnce(),
) -> Result<PressReport, DesktopError> {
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
    let before = windows()?;
    let focus = types_or_pastes(chord).then(FocusReader::new);
    before_activate();
    let lease = ForegroundLease::acquire(window).map_err(|_| DesktopError::FocusRefused)?;
    before_send();
    if let Some(focus) = focus {
        let focused = focus.and_then(|focus| focus.focused());
        check_chord_into_focus(chord, focused.as_ref().and_then(is_password_field))
            .map_err(DesktopError::PasswordField)?;
    }
    send_keys(lease, &inputs)?;
    let start = Instant::now();
    let changes = loop {
        let title = is_live(target.window).then(|| window_text(window));
        let changes = windows()
            .map(|after| {
                window_changes(
                    &target,
                    &before,
                    &after,
                    title.as_deref(),
                    foreground().as_ref(),
                )
            })
            .unwrap_or_default();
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

fn open(
    app: &AppSpec,
    timeout: Duration,
    gate: Option<&LaunchGate>,
) -> Result<OpenReport, DesktopError> {
    if timeout > MAX_WAIT {
        return Err(DesktopError::TimeoutTooLong);
    }
    let program = app.resolve(registered_app, &search_directories(), Path::is_file)?;
    let before = windows()?;
    if !gate_passes(gate) {
        return Err(DesktopError::CalledOff);
    }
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
    let mut after = before.clone();
    let window = loop {
        if exited.is_none() && matches!(child.try_wait(), Ok(Some(_))) {
            exited = Some(Instant::now());
        }
        let timed_out = start.elapsed() >= timeout;
        let allow_reuse = timed_out || exited.is_some_and(|at| at.elapsed() >= REUSE_GRACE);
        if let Ok(scan) = windows() {
            after = scan;
        }
        let attributed = attribute_launch(
            &before,
            &after,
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
    let unattributed = if window.is_some() {
        Vec::new()
    } else {
        after
            .into_iter()
            .filter(|window| !before.iter().any(|old| old.window == window.window))
            .collect()
    };
    Ok(OpenReport {
        program,
        process_id,
        window,
        unattributed,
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
        let scan = windows().ok();
        let (met, found) = check_wait(condition, scan.as_deref(), is_live);
        if found.is_some() {
            seen = found.clone();
        }
        if let WaitCondition::ClosesWindow(target) = condition
            && !met
            && seen.is_none()
        {
            seen = describe(handle(*target), &mut HashMap::new());
        }
        let window = match condition {
            WaitCondition::Appears(_) => found,
            _ => seen.clone(),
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

#[cfg(test)]
mod tests;
