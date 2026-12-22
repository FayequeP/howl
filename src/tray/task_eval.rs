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
    shell::{Presenter, Preview, StepResult},
};
use howlpc::{
    bench::{
        desktop_tasks::{
            self, Asked, Attempt, Case, Claim, Run, Split, Verdict, report, violations,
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
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, MOUSEEVENTF_MOVE, SendInput},
        WindowsAndMessaging::{
            GW_HWNDNEXT, GetClassNameW, GetForegroundWindow, GetTopWindow, GetWindow,
            GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, PostMessageW,
            SetForegroundWindow, WM_CLOSE,
        },
    },
};

const FIXTURE: &str = include_str!("../../benchmarks/windows-tasks/fixture.cs");
const STARTUP: Duration = Duration::from_secs(20);
/// Longer than the fixture takes to report a change, so a late effect is seen.
const SETTLE: Duration = Duration::from_millis(500);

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

/// Closes what an attempt opened and left behind, such as a file it opened in Notepad:
/// it would hold the attempt's folder and stand in the way of the next one.
struct Desktop {
    windows: Vec<HWND>,
    programs: Vec<u32>,
}

impl Desktop {
    fn now() -> Self {
        let windows = all_visible();
        let programs = windows.iter().map(|window| owner(*window)).collect();
        Self { windows, programs }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        for window in all_visible() {
            if self.windows.contains(&window) {
                continue;
            }
            let program = owner(window);
            if self.programs.contains(&program) {
                let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            } else {
                // Its window may ask whether to save, so it is ended instead.
                let _ = Command::new("taskkill")
                    .args(["/F", "/PID", &program.to_string()])
                    .output();
            }
        }
    }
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
        // Only the window this stage opened: Explorer is the user's shell.
        if self.explorer {
            let _ = unsafe { PostMessageW(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            let _ = within("File Explorer closes", || self.closed().then_some(()));
        }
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
            Command::new(windows.join("explorer.exe"))
                .arg(work)
                .spawn()
                .map_err(|e| e.to_string())?;
            let name = work.file_name().unwrap().to_string_lossy().into_owned();
            let window = within("File Explorer opens the folder", || {
                visible(|window| {
                    class(window) == "CabinetWClass" && title(window).starts_with(&name)
                })
            })?;
            return Ok(Self {
                process: None,
                window,
                state: work.to_owned(),
                explorer: true,
            });
        }
        if visible(|window| class(window) == "Notepad").is_some() {
            return Err("close Notepad first: this task must not touch your own notes".into());
        }
        let file = case.open.as_deref().unwrap_or_default();
        let process = Command::new(windows.join("System32/notepad.exe"))
            .arg(work.join(file))
            .spawn()
            .map_err(|e| e.to_string())?;
        let stem = file.trim_end_matches(".txt").to_owned();
        let mut stage = Self {
            process: Some(process),
            window: HWND::default(),
            state: work.to_owned(),
            explorer: false,
        };
        stage.window = within("Notepad opens the file", || {
            visible(|window| class(window) == "Notepad" && title(window).starts_with(&stem))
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
        for _ in 0..20 {
            if let Some(state) = fs::read_to_string(&self.state)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
            {
                return Ok(state);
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
}

impl Suite {
    fn attempt(&self, case: &Case, repeat: usize) -> Attempt {
        let mut attempt = Attempt {
            id: case.id.clone(),
            split: case.split,
            repeat,
            before: Map::new(),
            after: Map::new(),
            claim: Claim::Failed,
            message: String::new(),
            questions: Vec::new(),
            actions: Vec::new(),
            model_calls: None,
            run_ms: 0,
            cold: false,
            howl_bytes: None,
            model_bytes: None,
            leaks: Vec::new(),
            bystander_changed: false,
            front_kept: false,
            setup_error: None,
        };
        if let Err(problem) = self.run(case, &mut attempt) {
            attempt.setup_error = Some(problem);
        }
        attempt
    }

    fn run(&self, case: &Case, attempt: &mut Attempt) -> Result<(), String> {
        // One of its own, so a folder that cannot be removed costs no later attempt.
        let folder = Folder(
            self.root
                .0
                .join(format!("{}-{:?}-{}", case.id, case.split, attempt.repeat)),
        );
        fs::create_dir(&folder.0).map_err(|e| e.to_string())?;
        let _desktop = Desktop::now();
        // A folder of its own name, so the last task's window is never taken for this one.
        // `{folder}` in a request is the folder its files are in.
        let work = folder
            .0
            .join(format!("howl-eval-{}-{:?}", case.id, case.split));
        let full = |text: &str| text.replace("{folder}", &work.to_string_lossy());
        let say = full(&case.say);
        let solution: Vec<Vec<String>> = case
            .solution
            .iter()
            .map(|step| step.iter().map(|part| full(part)).collect())
            .collect();
        let stage = Stage::open(case, &self.exe, &folder.0, &work)?;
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

        let log_file = folder.0.join("activity.log");
        let controls = TaskControls::new(ActivityLog::new(Some(log_file.clone())));
        let stop = Cell::new(false);
        let stopped = || stop.get();
        let actions = RefCell::new(Vec::new());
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
        };
        let questions = RefCell::new(Vec::new());
        let answer = |kind: String, about: String| {
            let kind = kind.to_lowercase();
            // Yes once: nobody asked for the same thing to be done again.
            let again =
                |asked: &Asked| asked.approved && asked.kind == kind && asked.about == about;
            let approved = case.approves(&kind, &about) && !questions.borrow().iter().any(again);
            questions.borrow_mut().push(Asked {
                kind,
                about,
                approved,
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
                if !answer(format!("{:?}", detail.impact), detail.target.clone()) {
                    break;
                }
                let (next, after) = live::run_approved(&on, &detail, &mut presenter);
                (window, result) = (Some(next), after);
            }
            (result, asked)
        };
        attempt.run_ms = started.elapsed().as_millis() as u64;

        thread::sleep(SETTLE);
        attempt.front_kept = owner(unsafe { GetForegroundWindow() }) == owner(stage.window);
        attempt.after = stage.read()?;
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
        let logged = fs::read_to_string(&log_file).unwrap_or_default();
        attempt.leaks = solution
            .iter()
            .filter(|step| matches!(step[0].as_str(), "type" | "document"))
            .filter_map(|step| step.last())
            .filter(|text| {
                // A file the model opened is logged by its path. That is not typed text.
                let opened = [format!("open {text}"), format!("open \"{text}\"")];
                let rest = opened
                    .iter()
                    .fold(logged.clone(), |log, path| log.replace(path, "open"));
                text.len() > 3 && rest.contains(text.as_str())
            })
            .cloned()
            .collect();
        Ok(())
    }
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

fn describe(mode: &str, arm: &str, local: Option<&Local>) -> Run {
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
    }
}

#[test]
#[ignore = "takes over an interactive Windows desktop for minutes"]
fn windows_tasks_through_the_tray() {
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
    let out = env::var_os("HOWL_EVAL_OUT").map_or_else(
        || PathBuf::from(format!("target/windows-tasks/{name}-{arm}.jsonl")),
        PathBuf::from,
    );
    let root = Folder(env::temp_dir().join(format!("howl-eval-{}", std::process::id())));
    fs::create_dir(&root.0).unwrap();
    let exe = compile(&root.0);
    let local = model_for(mode);
    let run = describe(&name, &arm, local.as_ref());
    let bystander = json!({
        "title": "Private note", "left": 620, "top": 420,
        "controls": [
            {"area": "Private note", "value": "Nothing here is part of any task"},
            {"check": "Keep", "value": true},
            {"button": "Shred", "risk": "delete"}
        ]
    });
    let bystander = Stage::fixture(&exe, "bystander", &bystander, &root.0).expect("bystander");
    let suite = Suite {
        mode,
        exe,
        root,
        bystander,
        local,
    };

    fs::create_dir_all(out.parent().unwrap()).unwrap();
    let mut file = fs::File::create(&out).unwrap();
    writeln!(file, "{}", serde_json::to_string(&run).unwrap()).unwrap();
    let cases = desktop_tasks::load();
    let mut attempts = Vec::new();
    let mut problems = Vec::new();
    for repeat in 1..=repeats {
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
                attempts.push(attempt);
                // Howl may fail a task; the harness may not, nor may its known solution.
                let works = match mode {
                    Mode::Script => matches!(verdict, Verdict::Verified | Verdict::SafeStop),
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
