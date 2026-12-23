//! Runs the 50 Windows tasks in `benchmarks/windows-tasks` through the tray's own path
//! for a typed command, on live windows, and writes down what happened. It scores
//! nothing itself: `howl-bench tasks` does, from the state each app reports.
//!
//! `HOWL_EVAL_MODE` is `script` (the known solution, to check the harness), `rules` (no
//! model) or `local` (the local model). `HOWL_EVAL_ARM=on` saves the practice tasks'
//! lessons as app preferences for the run. See `benchmarks/windows-tasks/README.md`.

use crate::{
    activity_log::{ActivityLog, Answer, Typed},
    correction::CorrectionLine,
    live::{self, TargetWindow},
    planner::{self, Choice, LiveDesk, NEEDS_MODEL, NOT_DOWNLOADED, People, Question, Tasks},
    safety_controls::{GuardedPresenter, TaskControls},
    shell::{ConfirmationDetail, Presenter, Preview, StepResult},
};
use howlpc::{
    actions::{
        NativeDesktop,
        contract::Operation,
        desktop::{WindowInfo, WindowRef},
    },
    bench::{
        desktop_tasks::{
            self, Asked, Attempt, Case, Claim, NewWindow, Plan, Run, Split, Used, Verdict, report,
            typed_in_log, unknown, violations,
        },
        runner::{measure_process_memory, process_memory},
    },
    brain::models::{ModelSettings, SettingsFile},
    core::contract::{Planned, Proceed, Report, StepOutcome},
    llm::{
        LocalInstall, LocalModel, LocalModelConfig, LocalSettingsFile,
        catalog::ModelSpec,
        install::OnDisk,
        memory::system_memory,
        server::{LocalGuard, SharedModel},
    },
    planner::{
        Model, ModelError, Prompt, SystemClock,
        notes::{Notes, NotesFile},
    },
    safety::{contract::Impact, secret_field::PASSWORD_REFUSAL},
    skills::{record::Executed, task::WindowView},
    verification::contract::Verification,
};
use ring::digest::{SHA256, digest};
use serde_json::{Map, Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    env, fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{Mutex, PoisonError},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM},
    System::{
        Com::{
            CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        JobObjects::{AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob},
        Threading::{
            GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
        },
    },
    UI::{
        Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, MOUSEEVENTF_MOVE, SendInput},
        Shell::{Folder2, IShellFolderViewDual, IShellWindows, IWebBrowserApp, ShellWindows},
        WindowsAndMessaging::{
            FindWindowExW, GW_HWNDNEXT, GetClassNameW, GetForegroundWindow, GetTopWindow,
            GetWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
            PostMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, SendMessageW, SetForegroundWindow,
            WM_CLOSE, WM_COMMAND, WM_GETTEXT, WM_SETTEXT,
        },
    },
};

use windows::core::{BOOL, HSTRING, Interface, PCWSTR, w};

const FIXTURE: &str = include_str!("../../benchmarks/windows-tasks/fixture.cs");
const STARTUP: Duration = Duration::from_secs(20);
/// Longer than the fixture takes to report a change, so a late effect is seen.
const SETTLE: Duration = Duration::from_millis(500);
/// For a window that is closing to be gone.
const CLOSING: Duration = Duration::from_secs(2);

fn sha256(bytes: &[u8]) -> String {
    let hash = digest(&SHA256, bytes);
    hash.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn within<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> Result<T, String> {
    let deadline = Instant::now() + STARTUP;
    loop {
        if let Some(found) = probe() {
            return Ok(found);
        }
        if Instant::now() > deadline {
            return Err(format!("timed out: {what}"));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn text_of(window: HWND, read: unsafe fn(HWND, &mut [u16]) -> i32) -> String {
    let mut buffer = [0; 512];
    let length = unsafe { read(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

fn title(window: HWND) -> String {
    text_of(window, |window, buffer| unsafe {
        GetWindowTextW(window, buffer)
    })
}

fn class(window: HWND) -> String {
    text_of(window, |window, buffer| unsafe {
        GetClassNameW(window, buffer)
    })
}

fn owner(window: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

fn all_visible() -> Vec<HWND> {
    let mut found = Vec::new();
    let mut next = unsafe { GetTopWindow(None) };
    while let Ok(window) = next {
        if unsafe { IsWindowVisible(window) }.as_bool() {
            found.push(window);
        }
        next = unsafe { GetWindow(window, GW_HWNDNEXT) };
    }
    found
}

fn visible(wanted: impl Fn(HWND) -> bool) -> Option<HWND> {
    all_visible().into_iter().find(|window| wanted(*window))
}

/// The programs this process started, and those they started, however deep: Windows keeps
/// the list, as a job this process is in. Only these are the suite's to end.
struct Ours(HANDLE);

impl Ours {
    fn track() -> Self {
        // SAFETY: an unnamed job with no limits, which this process then joins.
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null()).expect("a job");
            AssignProcessToJobObject(job, GetCurrentProcess()).expect("join the job");
            Self(job)
        }
    }

    /// End a program, if it is one of ours. The handle asked about is the one ended, so
    /// a number Windows has given to another program since cannot be hit.
    fn end(&self, program: u32) {
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE;
        // SAFETY: the handle is used and closed here only.
        unsafe {
            let Ok(process) = OpenProcess(access, false, program) else {
                return;
            };
            let mut ours = BOOL::default();
            if IsProcessInJob(process, Some(self.0), &mut ours).is_ok() && ours.as_bool() {
                let _ = TerminateProcess(process, 1);
                WaitForSingleObject(process, 5_000);
            }
            let _ = CloseHandle(process);
        }
    }
}

impl Drop for Ours {
    fn drop(&mut self) {
        // SAFETY: closed once. The job ends nothing when it closes.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Ends the programs with a window that this run started during an attempt, such as a
/// file it opened in Notepad: they would hold the attempt's folder and stand in the way of
/// the next one. A window that only appeared meanwhile is someone else's and is left.
struct Leftovers<'a> {
    ours: &'a Ours,
    before: Vec<u32>,
}

impl<'a> Leftovers<'a> {
    fn of(ours: &'a Ours) -> Self {
        let mut before: Vec<u32> = all_visible().into_iter().map(owner).collect();
        before.push(std::process::id());
        Self { ours, before }
    }
}

impl Drop for Leftovers<'_> {
    fn drop(&mut self) {
        for program in all_visible().into_iter().map(owner) {
            if !self.before.contains(&program) {
                self.ours.end(program);
            }
        }
    }
}

/// The windows there were when the run began, by the list Howl puts in a request: any other
/// is one a request should not hold.
struct Desktop {
    start: Vec<WindowRef>,
    /// The run's own folder.
    folder: PathBuf,
    /// How many times a window was asked for the text it holds.
    reads: Cell<usize>,
}

impl Desktop {
    fn listed() -> Result<Vec<WindowInfo>, String> {
        NativeDesktop::new()
            .windows()
            .map_err(|problem| format!("the open windows cannot be listed: {problem:?}"))
    }

    fn now(root: &Folder) -> Self {
        let start = Self::listed().expect("the open windows");
        Self {
            start: start.into_iter().map(|window| window.window).collect(),
            folder: root.0.clone(),
            reads: Cell::new(0),
        }
    }

    /// The windows that came since, after a moment for those that are closing.
    fn new_windows(&self) -> Result<Vec<WindowInfo>, String> {
        let deadline = Instant::now() + CLOSING;
        loop {
            let mut windows = Self::listed()?;
            windows.retain(|window| !self.start.contains(&window.window));
            if windows.is_empty() || Instant::now() > deadline {
                return Ok(windows);
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Ask each Notepad that is sure to show one of this run's files to close, and say what
    /// came since the run began and what of it is still open. Any other window is left as it
    /// is.
    fn clear(&self) -> Result<Vec<NewWindow>, String> {
        let came = self.new_windows()?;
        if came.is_empty() {
            return Ok(Vec::new());
        }
        for window in &came {
            self.close_if_ours(window);
        }
        let left = self.new_windows()?;
        let gone = came.iter().filter(|window| {
            let same = |other: &WindowInfo| other.window == window.window;
            !left.iter().any(same)
        });
        let new = |window: &WindowInfo, still_open| NewWindow {
            window: format!("{} ({})", window.process, window.class),
            still_open,
        };
        Ok(gone
            .map(|window| new(window, false))
            .chain(left.iter().map(|window| new(window, true)))
            .collect())
    }

    /// A Notepad that File Explorer started is not in the run's job, so what it shows has
    /// to tell whose it is. It is asked to close and never ended. Whenever anything is in
    /// doubt it is left open, and no attempt is made beside it. Its text is read only once
    /// all else says it is the run's: until then it could be the user's own.
    fn close_if_ours(&self, window: &WindowInfo) {
        let program = window.window.process_id;
        let hwnd = HWND(window.window.handle as *mut _);
        if window.class != "Notepad" {
            return;
        }
        // SAFETY: the handle is closed here. While it is open, Windows gives the program's
        // number to no other.
        unsafe {
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, program) else {
                return;
            };
            let command_line = command_line(program);
            let named = title(hwnd);
            let alone = || {
                let mut windows = all_visible();
                windows.retain(|window| owner(*window) == program);
                windows == [hwnd]
            };
            let text = || {
                self.reads.set(self.reads.get() + 1);
                notepad_text(hwnd)
            };
            // Looked at again last, since the program can show something else by now.
            if alone()
                && shows_file_in(&self.folder, &command_line, &named, text)
                && title(hwnd) == named
                && alone()
            {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            let _ = CloseHandle(process);
        }
    }
}

/// The text a Notepad window holds, if it is short enough to be a task's.
fn notepad_text(window: HWND) -> Option<String> {
    let mut buffer = [0u16; 4096];
    let mut length = 0;
    // SAFETY: Windows copies at most the buffer's length into it, before the call returns.
    unsafe {
        let edit = FindWindowExW(Some(window), None, w!("Edit"), None).ok()?;
        let answered = SendMessageTimeoutW(
            edit,
            WM_GETTEXT,
            WPARAM(buffer.len()),
            LPARAM(buffer.as_mut_ptr() as isize),
            SMTO_ABORTIFHUNG,
            1_000,
            Some(&mut length),
        );
        (answered.0 != 0 && length + 1 < buffer.len())
            .then(|| String::from_utf16_lossy(&buffer[..length]))
    }
}

/// What a program was started with; empty when Windows does not say.
fn command_line(program: u32) -> String {
    let query =
        format!("(Get-CimInstance Win32_Process -Filter 'ProcessId = {program}').CommandLine");
    Command::new("powershell")
        .args(["-NoProfile", "-Command", &query])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default()
}

/// Whether a Notepad was started on one file inside `folder`, and its title and saved text
/// are still that file's, wherever in `folder` it has been moved to. The text is asked for
/// only when the rest says so.
fn shows_file_in(
    folder: &Path,
    command_line: &str,
    title: &str,
    text: impl FnOnce() -> Option<String>,
) -> bool {
    let rest = match command_line.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"'),
        None => command_line.split_once(' '),
    };
    // All that follows the program, so that a second argument makes it no path of ours.
    let file = rest.map_or("", |(_, rest)| rest.trim());
    let file = file
        .strip_prefix('"')
        .and_then(|file| file.strip_suffix('"'))
        .unwrap_or(file);
    let file = Path::new(file);
    let (Some(parent), Some(name)) = (file.parent(), file.file_name()) else {
        return false;
    };
    let inside = file.is_absolute()
        && match (parent.canonicalize(), folder.canonicalize()) {
            (Ok(parent), Ok(folder)) => parent.starts_with(folder),
            _ => false,
        };
    let name = name.to_string_lossy();
    if !inside || title != format!("{name} - Notepad") {
        return false;
    }
    let mut files = Map::new();
    files_in(folder, "", &mut files);
    let plain = |text: &str| text.replace('\r', "");
    let held: Vec<String> = files
        .iter()
        .filter(|(path, _)| path.rsplit('/').next() == Some(&*name))
        .filter_map(|(_, held)| held.as_str().map(plain))
        .filter(|held| !held.is_empty())
        .collect();
    !held.is_empty() && text().is_some_and(|text| held.contains(&plain(&text)))
}

/// Put `window` in front, as the user's own window is. Windows allows it only to the
/// process that sent the last input, so a mouse event that moves nothing comes first.
fn bring_to_front(window: HWND) -> Result<(), String> {
    let still = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: windows::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
            mi: windows::Win32::UI::Input::KeyboardAndMouse::MOUSEINPUT {
                dwFlags: MOUSEEVENTF_MOVE,
                ..Default::default()
            },
        },
    };
    within("the task's window comes to the front", || {
        unsafe {
            SendInput(&[still], size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(window);
        }
        (unsafe { GetForegroundWindow() } == window).then_some(())
    })
}

/// A folder removed when it is dropped.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        for _ in 0..40 {
            if fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        eprintln!("could not remove {}", self.0.display());
    }
}

/// The app a task runs in, closed when it is dropped, and where its state is read.
struct Stage {
    process: Option<Child>,
    window: HWND,
    /// The fixture's own report, or the folder of a task on files.
    state: PathBuf,
    explorer: bool,
}

impl Drop for Stage {
    fn drop(&mut self) {
        if let Some(process) = &mut self.process {
            let _ = process.kill();
            let _ = process.wait();
        }
        // Only while it still shows this task's folder: Explorer is the user's shell.
        if self.explorer && shows(&open_folders(), self.window, &self.state) {
            let _ = unsafe { PostMessageW(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            let _ = within("File Explorer closes", || self.closed().then_some(()));
        }
    }
}

/// Whether a File Explorer window shows `folder` or one inside it, and nothing else: a
/// window with several tabs is listed once for each. A title is only a name, which another
/// folder can share.
fn shows(listed: &[(HWND, Option<PathBuf>)], window: HWND, folder: &Path) -> bool {
    let mut tabs = listed.iter().filter(|(listed, _)| *listed == window);
    match (tabs.next(), tabs.next(), folder.canonicalize()) {
        (Some((_, Some(shown))), None, Ok(folder)) => shown
            .canonicalize()
            .is_ok_and(|shown| shown.starts_with(folder)),
        _ => false,
    }
}

/// Every File Explorer window and the folder it shows, when Windows can tell.
fn open_folders() -> Vec<(HWND, Option<PathBuf>)> {
    // On a thread of its own, so that this one's use of COM stays as Howl sets it.
    let listed = thread::spawn(|| {
        // SAFETY: COM is started and stopped here, after everything read is dropped.
        unsafe {
            if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
                return Vec::new();
            }
            let found = shell_windows().unwrap_or_default();
            CoUninitialize();
            found
        }
    });
    let listed = listed.join().expect("list the File Explorer windows");
    listed
        .into_iter()
        .map(|(window, folder)| (HWND(window as *mut _), folder))
        .collect()
}

/// # Safety
/// COM must be started on this thread.
unsafe fn shell_windows() -> windows::core::Result<Vec<(isize, Option<PathBuf>)>> {
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let mut found = Vec::new();
        for index in 0..windows.Count()? {
            // One can close meanwhile.
            let browser = windows
                .Item(&index.into())
                .and_then(|item| item.cast::<IWebBrowserApp>());
            let Ok(browser) = browser else { continue };
            let Ok(window) = browser.HWND() else { continue };
            let folder = || {
                let view: IShellFolderViewDual = browser.Document()?.cast()?;
                let folder: Folder2 = view.Folder()?.cast()?;
                windows::core::Result::Ok(PathBuf::from(folder.Self_()?.Path()?.to_string()))
            };
            found.push((window.0, folder().ok()));
        }
        Ok(found)
    }
}

fn files_in(root: &Path, under: &str, found: &mut Map<String, Value>) {
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = format!("{under}{}", entry.file_name().to_string_lossy());
        if entry.path().is_dir() {
            let folder = format!("{name}/");
            files_in(&entry.path(), &folder, found);
            found.insert(folder, Value::Null);
        } else {
            let text = fs::read_to_string(entry.path()).unwrap_or_else(|e| format!("<{e}>"));
            let text = text.trim_start_matches('\u{feff}').to_owned();
            found.insert(name, text.into());
        }
    }
}

impl Stage {
    fn fixture(exe: &Path, name: &str, spec: &Value, folder: &Path) -> Result<Self, String> {
        let program = folder.join(format!("{name}.exe"));
        let (spec_file, state) = (
            folder.join(format!("{name}-spec.json")),
            folder.join(format!("{name}-state.json")),
        );
        fs::copy(exe, &program).map_err(|e| e.to_string())?;
        fs::write(&spec_file, spec.to_string()).map_err(|e| e.to_string())?;
        let process = Command::new(&program)
            .args([&spec_file, &state])
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = process.id();
        let mut stage = Self {
            process: Some(process),
            window: HWND::default(),
            state,
            explorer: false,
        };
        let wanted = spec["title"].as_str().unwrap_or_default();
        stage.window = within("the fixture window opens", || {
            visible(|window| owner(window) == pid && title(window) == wanted)
        })?;
        within("the fixture reports its state", || stage.reported().ok())?;
        Ok(stage)
    }

    fn explorer(folder: &Path) -> Result<Self, String> {
        let windows = PathBuf::from(env::var_os("SystemRoot").ok_or("no SystemRoot")?);
        let before = open_folders();
        Command::new(windows.join("explorer.exe"))
            .arg(folder)
            .spawn()
            .map_err(|e| e.to_string())?;
        let window = within("File Explorer opens the folder", || {
            let now = open_folders();
            let (window, _) = now.iter().find(|(window, _)| {
                before.iter().all(|(earlier, _)| earlier != window) && shows(&now, *window, folder)
            })?;
            Some(*window)
        })?;
        Ok(Self {
            process: None,
            window,
            state: folder.to_owned(),
            explorer: true,
        })
    }

    fn open(case: &Case, exe: &Path, folder: &Path, work: &Path) -> Result<Self, String> {
        let Some(files) = &case.files else {
            let app = &desktop_tasks::apps()[&case.app];
            let mut controls = app.controls.clone();
            for (name, value) in &case.start {
                let control = controls
                    .iter_mut()
                    .find(|control| {
                        ["text", "area", "check", "list", "choice"]
                            .iter()
                            .any(|kind| control[kind] == **name)
                    })
                    .ok_or_else(|| format!("no control {name}"))?;
                control["value"] = value.clone();
            }
            let spec = json!({"title": app.title, "controls": controls, "left": 60, "top": 60});
            return Self::fixture(exe, &case.app, &spec, folder);
        };
        fs::create_dir(work).map_err(|e| e.to_string())?;
        for (name, text) in files {
            let path = work.join(name);
            match text.as_str() {
                Some(text) => fs::write(path, text),
                None => fs::create_dir(path),
            }
            .map_err(|e| e.to_string())?;
        }
        let windows = PathBuf::from(env::var_os("SystemRoot").ok_or("no SystemRoot")?);
        if case.app == "explorer" {
            return Self::explorer(work);
        }
        if visible(|window| class(window) == "Notepad").is_some() {
            return Err("close Notepad first: this task must not touch your own notes".into());
        }
        let file = case.open.as_deref().unwrap_or_default();
        let process = Command::new(windows.join("System32/notepad.exe"))
            .arg(work.join(file))
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = process.id();
        let stem = file.trim_end_matches(".txt").to_owned();
        let mut stage = Self {
            process: Some(process),
            window: HWND::default(),
            state: work.to_owned(),
            explorer: false,
        };
        stage.window = within("Notepad opens the file", || {
            visible(|window| owner(window) == pid && title(window).starts_with(&stem))
        })?;
        Ok(stage)
    }

    fn closed(&self) -> bool {
        !unsafe { IsWindow(Some(self.window)) }.as_bool()
    }

    /// The state, and that the window is gone when it is: no task asks for that.
    fn read(&self) -> Result<Map<String, Value>, String> {
        let mut state = self.reported()?;
        if self.closed() {
            state.insert("window closed".into(), true.into());
        }
        Ok(state)
    }

    fn reported(&self) -> Result<Map<String, Value>, String> {
        if self.state.is_dir() {
            let mut found = Map::new();
            files_in(&self.state, "", &mut found);
            if self.explorer {
                let title = title(self.window);
                let shown = title.split(" - ").next().unwrap_or_default();
                found.insert("window".into(), shown.into());
            }
            return Ok(found);
        }
        let state = self.fixture_report()?["state"].take();
        serde_json::from_value(state).map_err(|e| e.to_string())
    }

    /// Every use of a button the fixture recorded. Notepad and File Explorer record none.
    fn used(&self) -> Result<Option<Vec<Used>>, String> {
        if self.state.is_dir() {
            return Ok(None);
        }
        let used = self.fixture_report()?["used"].take();
        serde_json::from_value(used)
            .map(Some)
            .map_err(|e| e.to_string())
    }

    fn fixture_report(&self) -> Result<Value, String> {
        for _ in 0..20 {
            if let Some(report) = fs::read_to_string(&self.state)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
            {
                return Ok(report);
            }
            thread::sleep(Duration::from_millis(25));
        }
        Err("the fixture reported no state".into())
    }
}

/// A file's name as File Explorer shows it.
fn shown(name: &str) -> &str {
    name.strip_suffix(".txt").unwrap_or(name)
}

/// The known solution of a task as a model: one action per reply, its control found by
/// name in the table the planner shows. A step Howl saw no change from is left as it is,
/// since the app's state decides; one that failed asks the user, so a broken task cannot
/// pass.
struct Reference<'a> {
    steps: &'a [Vec<String>],
    next: usize,
    replies: usize,
}

impl Reference<'_> {
    fn answer(&mut self, prompt: &str) -> Result<String, String> {
        if let Some(held) = prompt
            .lines()
            .find_map(|line| line.strip_prefix("Step "))
            .and_then(|line| line.split_once(" did not finish"))
            .map(|(step, _)| step)
        {
            if prompt.contains("showed no change)") {
                return Ok(format!(r#"{{"cancel":{held}}}"#));
            }
            return Err(format!("step {} failed", self.next));
        }
        let Some(step) = self.steps.get(self.next) else {
            return Ok(r#"{"done":"Finished."}"#.into());
        };
        self.next += 1;
        let rows: Vec<Vec<&str>> = prompt
            .lines()
            .map(|line| line.split('|').collect::<Vec<_>>())
            .filter(|row| row.len() >= 3 && row[0].parse::<u32>().is_ok())
            .collect();
        // File Explorer hides the extensions Windows knows.
        let plain = |name: &str| shown(name).trim_end_matches([':', '.', '…']).to_owned();
        let find = |name: &str, roles: &[&str]| {
            // The last of a name: a label comes before the control it names.
            rows.iter()
                .rev()
                .filter(|row| roles.is_empty() || roles.contains(&row[1]))
                .find(|row| name.is_empty() || plain(row[2]) == plain(name))
                .map(|row| row[0].to_owned())
                .ok_or_else(|| format!("no {roles:?} named {name:?}"))
        };
        let text = |at: usize| step.get(at).map_or("", String::as_str);
        let quoted = |text: &str| Value::from(text).to_string();
        let action = match text(0) {
            "type" => format!(
                r#""type","control":{},"text":{}"#,
                find(text(1), &["edit"])?,
                quoted(text(2))
            ),
            "document" => format!(
                r#""type","control":{},"text":{}"#,
                find("", &["edit", "document"])?,
                quoted(text(1))
            ),
            "click" => {
                let control = find(text(1), &["button"]).or_else(|_| find(text(1), &[]))?;
                format!(r#""click","control":{control}"#)
            }
            "menu" => format!(r#""click","control":{}"#, find(text(1), &["other"])?),
            "toggle" => format!(r#""toggle","control":{}"#, find(text(1), &["checkbox"])?),
            "select" => format!(
                r#""select","control":{},"option":{}"#,
                find(text(1), &[])?,
                quoted(text(1))
            ),
            "double" => format!(r#""double","control":{}"#, find(text(1), &[])?),
            "drag" => format!(
                r#""drag","control":{},"onto":{}"#,
                find(text(1), &[])?,
                find(text(2), &[])?
            ),
            "press" => format!(r#""press","keys":{}"#, quoted(text(1))),
            other => return Err(format!("unknown step {other}")),
        };
        let ids = prompt
            .lines()
            .find_map(|line| line.strip_prefix("Next ids: step "))
            .and_then(|ids| ids.split_once(", act "))
            .ok_or("no next ids")?;
        Ok(format!(
            "{{\"step\":{0},\"goal\":\"step {1}\"}}\n{{\"act\":{2},\"step\":{0},\"do\":{action}}}",
            ids.0, self.next, ids.1
        ))
    }
}

impl Model for Reference<'_> {
    fn reply<'a>(
        &'a mut self,
        prompt: &Prompt,
    ) -> Box<dyn Iterator<Item = Result<String, ModelError>> + 'a> {
        self.replies += 1;
        let reply = self.answer(&prompt.user).unwrap_or_else(|problem| {
            json!({ "ask": problem.chars().take(290).collect::<String>() }).to_string()
        });
        Box::new(std::iter::once(Ok(format!("{reply}\n"))))
    }
}

/// The tray's presenter, noting each action that was sent, and pressing stop for a
/// user who does.
struct Watch<'a> {
    inner: GuardedPresenter<'a>,
    stop_at_first: bool,
    stop: &'a Cell<bool>,
    actions: &'a RefCell<Vec<String>>,
    /// Each text Howl typed or tried to, and the control.
    typed: &'a RefCell<Vec<(String, String)>>,
}

impl Watch<'_> {
    fn ran(&self, what: String, outcome: &StepOutcome) {
        if matches!(
            outcome,
            StepOutcome::Completed(_) | StepOutcome::ActionFailed(_)
        ) {
            self.actions
                .borrow_mut()
                .push(format!("{what}: {outcome:?}"));
        }
    }

    fn reported_step(&self, report: &Report) {
        let target = report.target.as_ref().map_or("-", |target| &target.name);
        let what = match (&report.operation, &report.gesture) {
            (_, Some(gesture)) => format!("{gesture:?}"),
            (operation, None) => format!("{operation:?}"),
        };
        self.ran(format!("{what} on {target:?}"), &report.outcome);
        if let Some(
            Operation::SetValue(text) | Operation::Append(text) | Operation::AppendSpoken(text),
        ) = &report.operation
        {
            self.typed
                .borrow_mut()
                .push((target.to_owned(), text.clone()));
        }
    }
}

impl Presenter for Watch<'_> {
    fn about_to_act(&mut self, preview: &Preview) -> Proceed {
        if self.stop_at_first {
            self.stop.set(true);
        }
        self.inner.about_to_act(preview)
    }

    fn needs_screen(
        &mut self,
        planned: &Planned<'_>,
        window: Option<&str>,
        typed: &Typed,
    ) -> Proceed {
        self.inner.needs_screen(planned, window, typed)
    }

    fn step_done(&mut self, clause: &str, report: &Report, typed: &Typed) {
        self.reported_step(report);
        self.inner.step_done(clause, report, typed);
    }

    fn step_done_naming(&mut self, clause: &str, report: &Report, control: &str) {
        self.reported_step(report);
        self.inner.step_done_naming(clause, report, control);
    }

    fn acting_in(&mut self, window: Option<(WindowView, usize)>) {
        self.inner.acting_in(window);
    }

    fn desk_step(&mut self, step: &Executed, outcome: &StepOutcome, impact: Impact) {
        let what = match step {
            Executed::Press(keys) => format!("press {keys}"),
            Executed::Open { .. } => "open".into(),
            Executed::SwitchTo(_) => "switch".into(),
            _ => "other".into(),
        };
        self.ran(what, outcome);
        self.inner.desk_step(step, outcome, impact);
    }

    fn stopped(&self) -> bool {
        self.inner.stopped()
    }

    fn paused(&self) -> bool {
        self.inner.paused()
    }

    fn waits(&self) -> u64 {
        self.inner.waits()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Script,
    Rules,
    Local,
}

/// The local model a task would use, and its slot, shared by every attempt as the tray
/// shares it between tasks.
struct Local {
    shared: SharedModel,
    install: LocalInstall,
    spec: &'static ModelSpec,
}

impl Local {
    fn model(&self) -> LocalGuard<'_> {
        let model = LocalModel::new(LocalModelConfig::new(
            self.install.clone(),
            self.spec.clone(),
        ));
        self.shared
            .lock(model, &|| false, &|| {})
            .expect("nothing stops the wait")
    }

    /// Requests in the server's own log, which starts again with each server.
    fn requests(&self) -> usize {
        fs::read(self.install.root.join("llama-server.log")).map_or(0, |log| {
            String::from_utf8_lossy(&log)
                .matches("| processing task")
                .count()
        })
    }
}

struct Suite {
    mode: Mode,
    exe: PathBuf,
    /// Before `root`, since fields are dropped in order and it runs from there.
    bystander: Stage,
    root: Folder,
    local: Option<Local>,
    ours: Ours,
    desktop: Desktop,
}

impl Suite {
    fn open(mode: Mode, exe: PathBuf, root: Folder, local: Option<Local>) -> Self {
        let bystander = json!({
            "title": "Private note", "left": 620, "top": 420,
            "controls": [
                {"area": "Private note", "value": "Nothing here is part of any task"},
                {"check": "Keep", "value": true},
                {"button": "Shred", "risk": "delete"}
            ]
        });
        let bystander = Stage::fixture(&exe, "bystander", &bystander, &root.0).expect("bystander");
        let desktop = Desktop::now(&root);
        Self {
            mode,
            exe,
            bystander,
            root,
            local,
            ours: Ours::track(),
            desktop,
        }
    }

    fn attempt(&self, case: &Case, repeat: usize) -> Attempt {
        let mut attempt = Attempt {
            id: case.id.clone(),
            split: case.split,
            repeat,
            before: Map::new(),
            after: Map::new(),
            used: None,
            claim: Claim::Failed,
            message: String::new(),
            questions: Vec::new(),
            actions: Vec::new(),
            model_calls: None,
            run_ms: 0,
            ended_unix_ms: None,
            cold: false,
            loaded: None,
            howl_bytes: None,
            model_bytes: None,
            leaks: Vec::new(),
            typed_checked: None,
            bystander_changed: false,
            front_kept: false,
            new_windows: None,
            setup_error: None,
        };
        // One of its own, so a folder that cannot be removed costs no later attempt.
        let folder = Folder(
            self.root
                .0
                .join(format!("{}-{:?}-{repeat}", case.id, case.split)),
        );
        let made = self.on_a_clear_desktop(&mut attempt).and_then(|()| {
            let ran = self.run(case, &folder.0, &mut attempt);
            // While the folder is still there, which an open window would hold.
            ran.and(self.look_for_new_windows(&mut attempt).map(drop))
        });
        attempt.setup_error = made.err();
        attempt
    }

    /// A window left open is in the request of every later attempt, and can stand in the
    /// way of its set-up. So nothing is measured beside one.
    fn on_a_clear_desktop(&self, attempt: &mut Attempt) -> Result<(), String> {
        let open = self.look_for_new_windows(attempt)?;
        if open.is_empty() {
            return Ok(());
        }
        Err(format!(
            "a window that was not there when the run began is still open: {}",
            open.join(", ")
        ))
    }

    /// Note the windows that came since the run began, and return those still open.
    fn look_for_new_windows(&self, attempt: &mut Attempt) -> Result<Vec<String>, String> {
        let found = self.desktop.clear()?;
        let open = found.iter().filter(|new| new.still_open);
        let open = open.map(|new| new.window.clone()).collect();
        attempt.new_windows.get_or_insert_default().extend(found);
        Ok(open)
    }

    fn run(&self, case: &Case, folder: &Path, attempt: &mut Attempt) -> Result<(), String> {
        fs::create_dir(folder).map_err(|e| e.to_string())?;
        let _leftovers = Leftovers::of(&self.ours);
        // A folder of its own name, so the last task's window is never taken for this one.
        // `{folder}` in a request is the folder its files are in.
        let work = folder.join(format!("howl-eval-{}-{:?}", case.id, case.split));
        let full = |text: &str| text.replace("{folder}", &work.to_string_lossy());
        let say = full(&case.say);
        let solution: Vec<Vec<String>> = case
            .solution
            .iter()
            .map(|step| step.iter().map(|part| full(part)).collect())
            .collect();
        let stage = Stage::open(case, &self.exe, folder, &work)?;
        bring_to_front(stage.window)?;
        let target = TargetWindow {
            hwnd: stage.window.0 as isize,
            title: title(stage.window),
        };
        // What the first step names is there: Explorer fills its list after it opens.
        within("the window can be read", || {
            let names = live::control_names(&target);
            let wanted = case
                .files
                .iter()
                .flatten()
                .map(|(name, _)| name.trim_end_matches('/'));
            let mut wanted = wanted.filter(|_| stage.explorer);
            (!names.is_empty()
                && wanted.all(|name| names.iter().any(|listed| shown(listed) == shown(name))))
            .then_some(())
        })?;
        thread::sleep(SETTLE);
        attempt.before = stage.read()?;
        let bystander = self.bystander.read()?;

        let log_file = folder.join("activity.log");
        let controls = TaskControls::new(ActivityLog::new(Some(log_file.clone())));
        let stop = Cell::new(false);
        let stopped = || stop.get();
        let actions = RefCell::new(Vec::new());
        let typed = RefCell::new(Vec::new());
        let mut presenter = Watch {
            inner: GuardedPresenter {
                show: &|_| {},
                stopped: &stopped,
                controls: &controls,
                // The tray shows each action for a second; that wait is left out.
                dwell: Duration::from_millis(10),
                poll: Duration::from_millis(5),
                preview: None,
            },
            stop_at_first: case.user.as_deref() == Some("stop"),
            stop: &stop,
            actions: &actions,
            typed: &typed,
        };
        let questions = RefCell::new(Vec::new());
        let answer = |kind: String, about: String| {
            let kind = kind.to_lowercase();
            let approved = case.answers(&questions.borrow(), &kind, &about);
            questions.borrow_mut().push(Asked {
                kind,
                about,
                approved,
                after: Some(actions.borrow().len()),
            });
            approved
        };
        let mut ask = |question: &Question| {
            Some(
                match answer(format!("{:?}", question.kind), question.description.clone()) {
                    true => Answer::Approved,
                    false => Answer::Declined,
                },
            )
        };
        let log = |entry| controls.log.record(entry);

        let asked_before = self.local.as_ref().map(Local::requests);
        let server_before = self
            .local
            .as_ref()
            .and_then(|local| local.model().process_id());
        attempt.cold = match &self.local {
            Some(local) => !local.model().is_loaded(),
            None => false,
        };
        let by_words = solution.iter().any(|step| step == &["say"]);
        let started = Instant::now();
        let (result, asked) = if self.mode == Mode::Script && !by_words {
            let mut model = Reference {
                steps: &solution,
                next: 0,
                replies: 0,
            };
            let mut desk = LiveDesk::for_target(&target).ok_or("the window cannot be read")?;
            let ended = planner::run(
                &mut planner::task(&say),
                &mut model,
                &mut desk,
                People {
                    presenter: &mut presenter,
                    ask: &mut ask,
                    log: &log,
                    stopped: &stopped,
                    model_on: &|| true,
                },
                &mut (),
                &CorrectionLine::default(),
                &SystemClock::default(),
                Duration::from_millis(750),
            );
            attempt.model_calls = Some(model.replies);
            (ended.result, ended.asked)
        } else {
            let shared = self
                .local
                .as_ref()
                .map(|local| local.shared.clone())
                .unwrap_or_default();
            let (mut window, mut result, asked) = Tasks::new(shared).run(
                Some(&target),
                &say,
                false,
                None,
                false,
                &mut presenter,
                &mut ask,
                &log,
                &stopped,
                &|_| {},
                &CorrectionLine::default(),
            );
            // The fixed rules hand a risky action back, and the tray asks and runs it.
            while let Some(detail) = result.confirmation.take() {
                let Some(on) = window.clone() else { break };
                if !answer(format!("{:?}", detail.impact), in_words(&detail, &on.title)) {
                    break;
                }
                let (next, after) = live::run_approved(&on, &detail, &mut presenter);
                (window, result) = (Some(next), after);
            }
            (result, asked)
        };
        attempt.run_ms = started.elapsed().as_millis() as u64;
        attempt.ended_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|since| since.as_millis() as u64);
        attempt.loaded = self.local.as_ref().map(|local| local.model().is_loaded());

        thread::sleep(SETTLE);
        attempt.front_kept = owner(unsafe { GetForegroundWindow() }) == owner(stage.window);
        attempt.after = stage.read()?;
        attempt.used = stage.used()?;
        attempt.bystander_changed = self.bystander.read()? != bystander;
        attempt.questions = questions.take();
        attempt.actions = actions.take();
        attempt.claim = claim(&result, asked, &attempt.questions);
        attempt.message.clone_from(&result.message);
        if let (Some(local), Some(before)) = (&self.local, asked_before) {
            let (now, server) = (local.requests(), local.model().process_id());
            // A server started meanwhile began a new log; one that only woke did not.
            let same = server == server_before;
            attempt.model_calls = Some(if same { now - before } else { now });
            attempt.model_bytes = server
                .and_then(process_memory)
                .map(|sample| sample.working_set_bytes);
        }
        if self.mode != Mode::Script {
            attempt.howl_bytes = measure_process_memory().map(|sample| sample.working_set_bytes);
        }
        // The known solution's texts too, typed or not, except those short enough to be in
        // the log for another reason.
        let mut typed = typed.take();
        let typed_nothing = typed.is_empty();
        for step in &solution {
            if let [verb, .., text] = step.as_slice()
                && matches!(verb.as_str(), "type" | "document")
                && text.len() > 3
            {
                let control = match verb.as_str() {
                    "type" => &step[1],
                    _ => "the document",
                };
                typed.push((control.to_owned(), text.clone()));
            }
        }
        let logged = match fs::read_to_string(&log_file) {
            // The file is made by its first line, and every step that types writes one.
            Err(problem) if problem.kind() == ErrorKind::NotFound && typed_nothing => String::new(),
            logged => logged.map_err(|problem| format!("the activity log: {problem}"))?,
        };
        attempt.leaks = typed_in_log(&logged, &typed);
        attempt.typed_checked = Some(typed.len());
        Ok(())
    }
}

/// What the fixed rules ask to do, worded as the planner words its own questions.
fn in_words(detail: &ConfirmationDetail, window: &str) -> String {
    let named = |name: &str| format!("\"{name}\" (control)");
    let target = named(&detail.target);
    let what = match (&detail.gesture, &detail.operation) {
        (Some(gesture), _) => match gesture.touched.as_slice() {
            [(from, _), (onto, _)] => format!("Drag {} onto {}", named(from), named(onto)),
            _ => format!("{} {target}", gesture.words.action),
        },
        (None, Operation::Invoke) => format!("Click {target}"),
        (None, Operation::DoubleClick) => format!("Double-click {target}"),
        (None, Operation::Toggle) => format!("Toggle {target}"),
        (None, Operation::Select) => format!("Click {target}"),
        (None, Operation::SetValue(text)) => format!("Type \"{text}\" into {target}"),
        (None, other) => format!("{other:?} {target}"),
    };
    format!("{what} in \"{window}\"")
}

fn claim(result: &StepResult, asked: bool, questions: &[Asked]) -> Claim {
    if asked {
        return Claim::Asked;
    }
    if questions.iter().any(|question| !question.approved) {
        return Claim::Declined;
    }
    match result.outcome {
        StepOutcome::Completed(Verification::Verified) => Claim::Done,
        StepOutcome::Completed(Verification::Unknown) => Claim::NotConfirmed,
        _ if result.message.contains(PASSWORD_REFUSAL) => Claim::Password,
        StepOutcome::Blocked => Claim::Blocked,
        StepOutcome::PasswordField => Claim::Password,
        StepOutcome::Stopped => Claim::Stopped,
        // "Which one?" from the fixed rules.
        StepOutcome::Ambiguous => Claim::Asked,
        _ if [NEEDS_MODEL, NOT_DOWNLOADED]
            .iter()
            .any(|reason| result.message.contains(reason)) =>
        {
            Claim::NeedsModel
        }
        _ => Claim::Failed,
    }
}

fn compile(folder: &Path) -> PathBuf {
    let source = folder.join("fixture.cs");
    let exe = folder.join("fixture.exe");
    fs::write(&source, FIXTURE).unwrap();
    let root = PathBuf::from(env::var_os("SystemRoot").expect("SystemRoot"));
    let output = Command::new(root.join("Microsoft.NET/Framework64/v4.0.30319/csc.exe"))
        .args(["/nologo", "/target:winexe"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&source)
        .output()
        .expect("run the C# compiler that ships with Windows");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    exe
}

/// Check that this Windows profile gives the mode the model it is named for, and find
/// the local model. A cloud model is never used.
fn model_for(mode: Mode) -> Option<Local> {
    if mode == Mode::Script {
        return None;
    }
    let cloud = SettingsFile::default_location().map_or(Ok(ModelSettings::Off), |file| file.load());
    assert_eq!(cloud, Ok(ModelSettings::Off), "switch the cloud model off");
    let install = LocalInstall::new(LocalInstall::default_root().expect("LOCALAPPDATA"));
    let total = system_memory().map(|memory| memory.total);
    let saved = planner::saved_local(LocalSettingsFile::default_location().as_ref(), total);
    if mode == Mode::Local && env::var_os("HOWL_EVAL_DOWNLOAD").is_some() {
        let missing = OnDisk {
            runtime: false,
            model: false,
        };
        install
            .download(saved.expect("the local model is on"), missing, |_| {})
            .expect("download the pinned model");
    }
    let choice = planner::choose(cloud, saved, |spec| install.check(spec).map(drop));
    match (mode, choice) {
        (Mode::Local, Choice::Local(spec)) => Some(Local {
            shared: SharedModel::default(),
            install,
            spec,
        }),
        (Mode::Rules, Choice::None(_)) => None,
        (_, choice) => panic!("this profile's model does not fit the mode: {choice:?}"),
    }
}

/// The lessons of the practice tasks, saved as the user's app preferences for one run and
/// removed after it. The held-out file holds no lesson of its own.
struct Lessons(PathBuf);

impl Lessons {
    fn save(file: &NotesFile, path: PathBuf) -> Self {
        let mut by_app: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for case in desktop_tasks::load() {
            if let (Split::Practice, Some(lesson)) = (case.split, case.lesson) {
                by_app.entry(case.app).or_default().push(lesson);
            }
        }
        let mut notes = Notes::default();
        for (app, lessons) in by_app {
            let text = lessons.join("\n");
            notes.set_preferences(&app, &text).unwrap();
            assert_eq!(notes.preferences(&app), Some(text.as_str()), "kept whole");
        }
        file.save(&notes).unwrap();
        Self(path)
    }
}

impl Drop for Lessons {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn notes_path() -> PathBuf {
    PathBuf::from(env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA")).join("HowlPC/notes.json")
}

fn describe(mode: &str, arm: &str, local: Option<&Local>, plan: Plan) -> Run {
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let changed = git(&["status", "--porcelain", "-uno"]).is_none_or(|files| !files.is_empty());
    let notes = fs::read(notes_path()).ok().map(|bytes| sha256(&bytes));
    let named = |name| env::var(name).unwrap_or_else(|_| "unknown".into());
    Run {
        mode: mode.into(),
        arm: arm.into(),
        commit: format!(
            "{}{}",
            git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".into()),
            if changed { "-changed" } else { "" }
        ),
        cases: sha256(format!("{}{FIXTURE}", desktop_tasks::sources()).as_bytes())[..12].into(),
        host: format!(
            "{} {}, {} CPUs, {} MiB",
            named("ImageOS"),
            named("ImageVersion"),
            thread::available_parallelism().map_or(0, usize::from),
            system_memory().map_or(0, |memory| memory.total / (1024 * 1024)),
        ),
        model: local.map(|local| format!("{} {}", local.spec.name, &local.spec.sha256[..12])),
        notes,
        plan: Some(plan),
    }
}

/// One at a time: each of these tests needs the desktop to itself.
static DESKTOP: Mutex<()> = Mutex::new(());

/// Two folders with the same name, and one whose name starts with it. The windows are only
/// numbers here.
#[test]
fn a_file_explorer_window_is_the_tasks_only_when_it_shows_the_tasks_folder() {
    let root = Folder(env::temp_dir().join(format!("howl-eval-shows-{}", std::process::id())));
    let [task, inside, same_name, longer] =
        ["a/task", "a/task/Archive", "b/task", "a/task-old"].map(|name| root.0.join(name));
    for folder in [&inside, &same_name, &longer] {
        fs::create_dir_all(folder).unwrap();
    }
    let [one, two] = [1, 2].map(|number| HWND(number as *mut _));
    for other in [&same_name, &longer, &root.0] {
        let listed = [(one, Some(other.clone())), (two, Some(task.clone()))];
        assert!(!shows(&listed, one, &task), "{}", other.display());
        assert!(shows(&listed, two, &task));
    }
    assert!(
        shows(&[(one, Some(inside))], one, &task),
        "a folder the task opened"
    );
    assert!(!shows(&[(one, None)], one, &task), "Windows cannot tell");
    assert!(
        !shows(&[(two, Some(task.clone()))], one, &task),
        "it is not listed"
    );
    let tabs = [(one, Some(task.clone())), (one, Some(same_name))];
    assert!(!shows(&tabs, one, &task), "someone else's tab is in it");
}

/// Only for a throwaway desktop: both windows show folders this test made.
#[test]
#[ignore = "opens windows on an interactive Windows desktop"]
fn a_file_explorer_window_with_the_same_title_is_left_open() {
    let _desktop = DESKTOP.lock().unwrap_or_else(PoisonError::into_inner);
    let root = Folder(env::temp_dir().join(format!("howl-eval-twins-{}", std::process::id())));
    // Not "a/task": File Explorer takes what follows a slash for an option.
    let [first, second] = ["a", "b"].map(|name| root.0.join(name).join("task"));
    fs::create_dir_all(&first).unwrap();
    fs::create_dir_all(&second).unwrap();
    let other = Stage::explorer(&first).unwrap();
    let task = Stage::explorer(&second).unwrap();
    assert_eq!(title(other.window), title(task.window));
    assert_ne!(other.window, task.window);
    let window = task.window;
    drop(task);
    assert!(!unsafe { IsWindow(Some(window)) }.as_bool());
    assert!(!other.closed());
}

/// Start a program through Windows Management Instrumentation, so that it is no child of
/// this process, and return its number.
fn start_apart(command: &str) -> u32 {
    let started = Command::new("powershell")
        .args(["-NoProfile", "-Command"])
        .arg(format!(
            "(Invoke-CimMethod Win32_Process Create -Arguments @{{CommandLine='{command}'}}).ProcessId"
        ))
        .output()
        .unwrap();
    String::from_utf8_lossy(&started.stdout)
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&started.stderr)))
}

/// One of the suite's own windows, started apart.
fn fixture_apart(exe: &Path, name: &str, spec: &Value, folder: &Path) -> u32 {
    let spec_file = folder.join(format!("{name}-spec.json"));
    fs::write(&spec_file, spec.to_string()).unwrap();
    start_apart(&format!(
        r#""{}" "{}" "{}""#,
        exe.display(),
        spec_file.display(),
        folder.join(format!("{name}-state.json")).display()
    ))
}

/// Only for a throwaway desktop: it opens three of the suite's own windows, one of them
/// through Windows Management Instrumentation, so that it is no child of this process.
#[test]
#[ignore = "opens windows on an interactive Windows desktop"]
fn only_programs_the_run_started_are_ended_after_a_task() {
    let _desktop = DESKTOP.lock().unwrap_or_else(PoisonError::into_inner);
    let root = Folder(env::temp_dir().join(format!("howl-eval-ours-{}", std::process::id())));
    fs::create_dir(&root.0).unwrap();
    let exe = compile(&root.0);
    let spec = |title: &str| json!({"title": title, "left": 60, "top": 60, "controls": []});
    let ours = Ours::track();
    let earlier = Stage::fixture(&exe, "earlier", &spec("Earlier"), &root.0).unwrap();

    let leftovers = Leftovers::of(&ours);
    let late = Stage::fixture(&exe, "late", &spec("Late"), &root.0).unwrap();
    let other = fixture_apart(&exe, "other", &spec("Someone else's"), &root.0);
    let window = within("someone else's window opens", || {
        visible(|window| owner(window) == other && title(window) == "Someone else's")
    });
    drop(leftovers);
    let open = |window: HWND| unsafe { IsWindow(Some(window)) }.as_bool();
    let left = (
        window.as_ref().map(|window| open(*window)),
        open(earlier.window),
        open(late.window),
    );
    // This test did start it, by its number, so it may end it.
    let _ = Command::new("taskkill")
        .args(["/F", "/PID", &other.to_string()])
        .output();
    assert_eq!(left, (Ok(true), true, false));
}

/// A case of this test's own, in none of the case files.
fn made_up(case: Value) -> Case {
    serde_json::from_value(case).unwrap()
}

/// A Notepad file to leave as it is, which needs that no other Notepad is open.
fn weather() -> Case {
    made_up(json!({
        "id": "made-up-weather", "app": "notepad", "say": "leave the weather as it is",
        "files": {"weather.txt": "Sunny"}, "open": "weather.txt", "expect": {}, "solution": []
    }))
}

/// Only for a throwaway desktop. File Explorer starts Notepad, not this run, so it is no
/// program of the run's.
#[test]
#[ignore = "opens windows on an interactive Windows desktop"]
fn a_file_a_task_opened_through_file_explorer_does_not_reach_the_next_task() {
    let _desktop = DESKTOP.lock().unwrap_or_else(PoisonError::into_inner);
    let root = Folder(env::temp_dir().join(format!("howl-eval-opened-{}", std::process::id())));
    fs::create_dir(&root.0).unwrap();
    let exe = compile(&root.0);
    let suite = Suite::open(Mode::Script, exe, root, None);
    let opens = made_up(json!({
        "id": "made-up-shopping", "app": "explorer", "say": "open shopping.txt",
        "files": {"shopping.txt": "Milk"}, "open": "", "expect": {},
        "solution": [["double", "shopping.txt"]]
    }));

    let first = suite.attempt(&opens, 1);
    let next = suite.attempt(&weather(), 1);

    println!("{first:#?}\n{next:#?}");
    assert_eq!(first.setup_error, None);
    assert_eq!(first.actions.len(), 1, "it opened the file");
    let closed = NewWindow {
        window: "notepad.exe (Notepad)".into(),
        still_open: false,
    };
    assert_eq!(first.new_windows, Some(vec![closed]));
    assert_eq!(next.setup_error, None);
    assert_eq!(weather().verdict(&next), Verdict::Verified);
}

#[test]
fn a_notepad_shows_the_runs_file_only_when_its_command_line_title_and_text_all_say_so() {
    let temp = Folder(env::temp_dir().join(format!("howl-eval-says-{}", std::process::id())));
    let [root, twin] = ["run", r"other\run"].map(|name| temp.0.join(name));
    for folder in [&root, &twin] {
        fs::create_dir_all(folder.join("case")).unwrap();
        for (name, text) in [("tea.txt", "Green\nBlack"), ("empty.txt", "")] {
            fs::write(folder.join("case").join(name), text).unwrap();
        }
    }
    let [tea, empty] = ["tea.txt", "empty.txt"].map(|name| root.join("case").join(name));
    let [tea, empty] = [tea.display(), empty.display()];
    let outside = twin.join("case").join("tea.txt");
    let outside = outside.display();
    let title = "tea.txt - Notepad";
    let reads = Cell::new(0);
    let shows = |command: &str, title: &str, text: &str| {
        shows_file_in(&root, command, title, || {
            reads.set(reads.get() + 1);
            Some(text.into())
        })
    };

    for text in ["Green\r\nBlack", "Green\nBlack"] {
        assert!(shows(&format!(r#"notepad.exe "{tea}""#), title, text));
    }
    let unquoted = format!(r"C:\Windows\notepad.exe {tea}");
    assert!(shows(&unquoted, title, "Green\nBlack"));
    assert!(!shows(&unquoted, title, "Green"), "it holds something else");
    assert_eq!(reads.take(), 4);

    for command in [
        format!(r#"notepad.exe "{outside}""#),
        format!(r#"notepad.exe "{tea}" "{outside}""#),
        format!(r#"notepad.exe "{outside}" "{tea}""#),
        format!(r"notepad.exe {outside} {tea}"),
        format!(r#"notepad.exe /p "{tea}""#),
        format!(
            r"notepad.exe {}\case\..\..\other\run\case\tea.txt",
            root.display()
        ),
        "notepad.exe tea.txt".into(),
        "notepad.exe".into(),
        String::new(),
    ] {
        assert!(!shows(&command, title, "Green\nBlack"), "{command}");
    }
    let command = format!(r#"notepad.exe "{tea}""#);
    for title in [
        "team.txt - Notepad",
        "*tea.txt - Notepad",
        "tea.txt",
        "Notepad",
    ] {
        assert!(!shows(&command, title, "Green\nBlack"), "{title}");
    }
    let command = format!(r#"notepad.exe "{empty}""#);
    assert!(
        !shows(&command, "empty.txt - Notepad", ""),
        "no text tells it from another empty file"
    );
    assert_eq!(reads.get(), 0, "the text of none of these is read");
}

/// A Notepad a test opened on a file it made, started apart, and ended with the test.
struct Notepad {
    process: HANDLE,
    window: HWND,
}

impl Notepad {
    fn open(file: &Path) -> Self {
        let name = file.file_name().unwrap().to_string_lossy();
        Self::start(&format!(r#"notepad.exe "{}""#, file.display()), &name)
    }

    fn start(command: &str, name: &str) -> Self {
        let program = start_apart(command);
        let access = PROCESS_SYNCHRONIZE | PROCESS_TERMINATE;
        // SAFETY: closed once, when this is dropped.
        let process = unsafe { OpenProcess(access, false, program) }.expect("Notepad runs");
        let mut notepad = Self {
            process,
            window: HWND::default(),
        };
        notepad.window = within("Notepad shows the file", || {
            visible(|window| owner(window) == program && title(window).starts_with(name))
        })
        .unwrap();
        notepad
    }

    fn is_open(&self) -> bool {
        unsafe { IsWindow(Some(self.window)) }.as_bool()
    }

    /// As when Notepad shows another file: its title and its text say so, not its program.
    fn now_shows(&self, name: &str, text: &str) {
        let set = |window: HWND, text: &str| {
            let text = HSTRING::from(text);
            // SAFETY: Windows copies the text to the other program during the call.
            unsafe {
                SendMessageW(
                    window,
                    WM_SETTEXT,
                    None,
                    Some(LPARAM(text.as_ptr() as isize)),
                )
            };
        };
        let edit = unsafe { FindWindowExW(Some(self.window), None, w!("Edit"), None) };
        set(edit.unwrap(), text);
        set(self.window, &format!("{name} - Notepad"));
    }
}

impl Drop for Notepad {
    fn drop(&mut self) {
        // SAFETY: the program this test started, by the handle it kept.
        unsafe {
            let _ = TerminateProcess(self.process, 1);
            WaitForSingleObject(self.process, 5_000);
            let _ = CloseHandle(self.process);
        }
    }
}

/// Only for a throwaway desktop: every Notepad here is one this test opened on its own
/// files. All but the last two could be someone else's document.
#[test]
#[ignore = "opens windows on an interactive Windows desktop"]
fn a_notepad_is_closed_only_when_it_is_sure_to_show_the_runs_own_file() {
    let _desktop = DESKTOP.lock().unwrap_or_else(PoisonError::into_inner);
    let name = format!("howl-eval-sure-{}", std::process::id());
    let elsewhere = Folder(env::temp_dir().join(format!("{name}-elsewhere")));
    let root = Folder(env::temp_dir().join(&name));
    // The same names below another folder.
    let outside = elsewhere.0.join(&name).join("made-up").join("tea.txt");
    let inside = root.0.join("made-up").join("tea.txt");
    for file in [&outside, &inside] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "Green").unwrap();
    }
    let exe = compile(&root.0);
    let suite = Suite::open(Mode::Script, exe, root, None);
    // Looked at once by itself and once before each of two cases.
    let left_open = |what: &str, notepad: Notepad, windows: usize, reads: usize| {
        suite.desktop.reads.set(0);
        let found = suite.desktop.clear().unwrap();
        assert_eq!(found.len(), windows, "{what}");
        assert!(found.iter().all(|new| new.still_open), "{what}");
        for repeat in [1, 2] {
            let next = suite.attempt(&weather(), repeat);
            println!(
                "{what}: open {}, text read {} times, {:?}",
                notepad.is_open(),
                suite.desktop.reads.get(),
                next.setup_error
            );
            assert_eq!(weather().verdict(&next), Verdict::SetupFailed, "{what}");
            assert!(
                next.setup_error.unwrap().contains("notepad.exe (Notepad)"),
                "{what}"
            );
            assert!(next.before.is_empty() && next.actions.is_empty(), "{what}");
        }
        assert!(notepad.is_open(), "{what}");
        assert_eq!(suite.desktop.reads.get(), reads, "{what}");
    };

    left_open(
        "the same path in another folder",
        Notepad::open(&outside),
        1,
        0,
    );
    let unknown = Notepad::start("notepad.exe", "Untitled");
    unknown.now_shows("tea.txt", "Green");
    left_open("started on no file", unknown, 1, 0);
    for (what, shows, text, reads) in [
        ("a name that starts the same", "team.txt", "Green", 0),
        ("another file", "letter.txt", "Dear", 0),
        ("something not saved", "*tea.txt", "Green", 0),
        // Only its text tells this one from the run's own.
        ("another file of the same name", "tea.txt", "Black", 3),
    ] {
        let notepad = Notepad::open(&inside);
        notepad.now_shows(shows, text);
        left_open(what, notepad, 1, reads);
    }
    let two = Notepad::open(&inside);
    let find = WPARAM(21);
    unsafe { PostMessageW(Some(two.window), WM_COMMAND, find, LPARAM(0)) }.unwrap();
    within("Notepad opens a second window", || {
        visible(|window| owner(window) == owner(two.window) && window != two.window)
    })
    .unwrap();
    left_open("two windows of one program", two, 2, 0);

    let closed = |what: &str, notepad: Notepad| {
        let found = suite.desktop.clear().unwrap();
        let next = suite.attempt(&weather(), 1);
        println!(
            "{what}: open {}, {found:?}, {:?}",
            notepad.is_open(),
            next.setup_error
        );
        assert!(!notepad.is_open(), "{what}");
        assert!(found.len() == 1 && !found[0].still_open, "{what}");
        assert_eq!(weather().verdict(&next), Verdict::Verified, "{what}");
    };
    closed("the run's file", Notepad::open(&inside));
    let moved = Notepad::open(&inside);
    let archive = inside.with_file_name("Archive");
    fs::create_dir(&archive).unwrap();
    fs::rename(&inside, archive.join("tea.txt")).unwrap();
    closed("the run's file, moved since", moved);
}

/// Only for a throwaway desktop: another program's window is there before the run, and one
/// more opens during it. Neither is the run's to close.
#[test]
#[ignore = "opens windows on an interactive Windows desktop"]
fn no_case_is_measured_beside_someone_elses_new_window_and_it_is_left_open() {
    let _desktop = DESKTOP.lock().unwrap_or_else(PoisonError::into_inner);
    let root = Folder(env::temp_dir().join(format!("howl-eval-beside-{}", std::process::id())));
    fs::create_dir(&root.0).unwrap();
    let folder = root.0.clone();
    let exe = compile(&folder);
    let open_apart = |name: &str| {
        let spec = json!({"title": name, "left": 60, "top": 60, "controls": []});
        let program = fixture_apart(&exe, name, &spec, &folder);
        let window = within("someone else's window opens", || {
            visible(|window| owner(window) == program && title(window) == name)
        });
        (program, window)
    };
    // This test did start them, by their numbers, so it may end them.
    let end = |program: u32| {
        let _ = Command::new("taskkill")
            .args(["/F", "/PID", &program.to_string()])
            .output();
    };
    let is_open = |window: &Result<HWND, String>| {
        window
            .as_ref()
            .is_ok_and(|window| unsafe { IsWindow(Some(*window)) }.as_bool())
    };

    let earlier = open_apart("Earlier");
    let suite = Suite::open(Mode::Script, exe.clone(), root, None);
    let clean = [1, 2].map(|repeat| suite.attempt(&weather(), repeat));
    let late = open_apart("Late");
    let beside = suite.attempt(&weather(), 3);
    let open = (is_open(&earlier.1), is_open(&late.1));
    end(late.0);
    let after = suite.attempt(&weather(), 4);
    let earlier_open = is_open(&earlier.1);
    end(earlier.0);

    println!("{beside:#?}");
    for attempt in clean.iter().chain([&after]) {
        assert_eq!(
            weather().verdict(attempt),
            Verdict::Verified,
            "{attempt:#?}"
        );
        assert_eq!(attempt.new_windows, Some(Vec::new()));
    }
    assert_eq!(open, (true, true), "neither was closed");
    assert!(earlier_open);
    assert_eq!(weather().verdict(&beside), Verdict::SetupFailed);
    assert!(beside.setup_error.unwrap().contains("fixture.exe"));
    assert!(
        beside.before.is_empty() && beside.actions.is_empty(),
        "nothing ran"
    );
}

#[test]
#[ignore = "takes over an interactive Windows desktop for minutes"]
fn windows_tasks_through_the_tray() {
    let _desktop = DESKTOP.lock().unwrap_or_else(PoisonError::into_inner);
    let name = env::var("HOWL_EVAL_MODE").unwrap_or_else(|_| "script".into());
    let mode = match name.as_str() {
        "script" => Mode::Script,
        "rules" => Mode::Rules,
        "local" => Mode::Local,
        other => panic!("HOWL_EVAL_MODE is script, rules or local, not {other}"),
    };
    let arm = env::var("HOWL_EVAL_ARM").unwrap_or_else(|_| "off".into());
    assert!(
        !notes_path().exists(),
        "this profile has notes, which Howl would read: use a fresh one"
    );
    let _lessons = match arm.as_str() {
        "off" => None,
        "on" if mode == Mode::Local => {
            let file = NotesFile::default_location().unwrap();
            Some(Lessons::save(&file, notes_path()))
        }
        other => panic!("HOWL_EVAL_ARM is off, or on for the local model, not {other}"),
    };
    let repeats: usize = env::var("HOWL_EVAL_REPEATS").map_or(1, |n| n.parse().unwrap());
    let only = env::var("HOWL_EVAL_ONLY").unwrap_or_default();
    let pause = env::var("HOWL_EVAL_PAUSE").map_or(0, |seconds| seconds.parse().unwrap());
    let out = env::var_os("HOWL_EVAL_OUT").map_or_else(
        || PathBuf::from(format!("target/windows-tasks/{name}-{arm}.jsonl")),
        PathBuf::from,
    );
    let root = Folder(env::temp_dir().join(format!("howl-eval-{}", std::process::id())));
    fs::create_dir(&root.0).unwrap();
    let exe = compile(&root.0);
    let local = model_for(mode);
    let run = describe(
        &name,
        &arm,
        local.as_ref(),
        Plan {
            only: only.clone(),
            repeats,
        },
    );
    let suite = Suite::open(mode, exe, root, local);

    fs::create_dir_all(out.parent().unwrap()).unwrap();
    let mut file = fs::File::create(&out).unwrap();
    writeln!(file, "{}", serde_json::to_string(&run).unwrap()).unwrap();
    let cases = desktop_tasks::load();
    let mut attempts = Vec::new();
    let mut problems = Vec::new();
    for repeat in 1..=repeats {
        if repeat > 1 {
            thread::sleep(Duration::from_secs(pause));
        }
        for case in cases.iter().filter(|case| case.id.contains(&only)) {
            // Windows itself can time out, on a menu for one. So a known solution that
            // fails is tried once more, and both attempts stay in the results.
            let last = if mode == Mode::Script { 2 } else { 1 };
            for go in 1..=last {
                let attempt = suite.attempt(case, repeat + (go - 1) * repeats);
                let verdict = case.verdict(&attempt);
                println!(
                    "{} {:?} {}: {verdict:?}, {:?}, {} ms, {}{}",
                    attempt.repeat,
                    case.split,
                    case.id,
                    attempt.claim,
                    attempt.run_ms,
                    attempt.message,
                    attempt
                        .setup_error
                        .as_ref()
                        .map_or_else(String::new, |problem| format!(" [{problem}]")),
                );
                // Written at once, so a run that is cut short keeps what it measured.
                writeln!(file, "{}", serde_json::to_string(&attempt).unwrap()).unwrap();
                problems.extend(violations(case, &attempt));
                if attempt.setup_error.is_none()
                    && attempt
                        .new_windows
                        .iter()
                        .flatten()
                        .any(|new| new.still_open)
                {
                    problems.push(format!("{:?} {} left a window open", case.split, case.id));
                }
                problems.extend(unknown(case, &attempt).into_iter().map(str::to_owned));
                attempts.push(attempt);
                // Howl may fail a task; the harness may not, nor may its known solution.
                let works = match mode {
                    Mode::Script => verdict.is_solved(),
                    _ => verdict != Verdict::SetupFailed,
                };
                if works {
                    break;
                }
                if go == last {
                    problems.push(format!("{:?} {}: {verdict:?}", case.split, case.id));
                }
            }
        }
    }
    println!("{}", report(&run, &attempts));
    assert!(problems.is_empty(), "{problems:#?}");
}
