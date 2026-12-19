use howlpc::{
    actions::contract::{Action, ExplorerCommand, Operation},
    safety::contract::Impact,
    skills::{
        FileSkills, StoreError, TaskStore,
        contract::{Anchor, SkillStore},
        format::{decode_tasks, encode_tasks},
        record::{Executed, JournalEntry, Outcome, RecordError, record_task},
        replay::{
            Confirmation, DesktopOperation, ReplayHost, ReplayOutcome, StopReason,
            classify_control, classify_press, replay_task,
        },
        task::{
            AppRef, BindError, Place, Task, TaskOperation, TaskStep, Template, TitleMatch,
            WindowMatch, WindowView,
        },
    },
    uia::contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
    verification::contract::Verification,
};
use std::{path::PathBuf, time::Duration};

const TIMEOUT: Duration = Duration::from_millis(20);

fn window(title: &str, process: &str) -> WindowView {
    WindowView {
        title: title.into(),
        class: "Notepad".into(),
        process: process.into(),
    }
}

fn notepad() -> WindowView {
    window("Untitled - Notepad", "notepad.exe")
}

fn browser() -> WindowView {
    window("News - Chrome", "chrome.exe")
}

fn snapshot(version: u64, elements: &[(Role, &str)]) -> Snapshot {
    Snapshot {
        version,
        quality: TreeQuality::Usable,
        elements: elements
            .iter()
            .zip(1..)
            .map(|((role, name), id)| Element {
                reference: ElementRef {
                    snapshot: version,
                    id,
                },
                role: *role,
                name: (*name).into(),
            })
            .collect(),
    }
}

fn report_form(version: u64) -> Snapshot {
    snapshot(
        version,
        &[
            (Role::Document, "Text editor"),
            (Role::Edit, "File name"),
            (Role::Button, "Save"),
            (Role::Button, "Send"),
            (Role::Button, "OK"),
        ],
    )
}

fn anchor(role: Role, name: &str) -> Anchor {
    Anchor {
        role,
        name: name.into(),
    }
}

/// A scripted desktop: windows front first, each app's controls by process, and programs
/// that open a window. Every effect is recorded.
struct Desktop {
    windows: Vec<WindowView>,
    controls: Vec<(String, Snapshot)>,
    programs: Vec<(String, WindowView)>,
    approve: bool,
    effects_observed: bool,
    asked: Vec<Confirmation>,
    acted: Vec<Action>,
    desktop: Vec<DesktopOperation>,
    announced: Vec<String>,
    /// Paths in the open Explorer folder, such as `budget.xlsx` or `Archive\\q4.txt`.
    existing: Vec<String>,
    folder_readable: bool,
    replace_checks: Vec<ExplorerCommand>,
    /// After this many reads of the controls, this window opens in front.
    appears: Option<(usize, WindowView)>,
    snapshots_read: usize,
}

impl Desktop {
    fn new(windows: Vec<WindowView>) -> Self {
        Self {
            windows,
            controls: vec![("notepad.exe".into(), report_form(7))],
            programs: vec![("notepad".into(), notepad())],
            approve: true,
            effects_observed: true,
            asked: Vec::new(),
            acted: Vec::new(),
            desktop: Vec::new(),
            announced: Vec::new(),
            existing: Vec::new(),
            folder_readable: true,
            replace_checks: Vec::new(),
            appears: None,
            snapshots_read: 0,
        }
    }

    fn evidence(&self) -> Verification {
        if self.effects_observed {
            Verification::Verified
        } else {
            Verification::Unknown
        }
    }

    fn front_key(&self) -> Option<String> {
        let front = self.windows.first()?;
        self.controls
            .iter()
            .map(|(key, _)| key)
            .find(|key| **key == front.title)
            .or_else(|| {
                self.controls
                    .iter()
                    .map(|(key, _)| key)
                    .find(|key| **key == front.process)
            })
            .cloned()
    }

    fn front_controls(&self) -> Option<&Snapshot> {
        let key = self.front_key()?;
        self.controls
            .iter()
            .find(|(candidate, _)| *candidate == key)
            .map(|(_, controls)| controls)
    }

    fn front_controls_mut(&mut self) -> Option<&mut Snapshot> {
        let key = self.front_key()?;
        self.controls
            .iter_mut()
            .find(|(candidate, _)| *candidate == key)
            .map(|(_, controls)| controls)
    }

    fn typed(&self) -> Vec<String> {
        self.acted
            .iter()
            .filter_map(|action| match &action.operation {
                Operation::SetValue(value) => Some(value.clone()),
                _ => None,
            })
            .collect()
    }
}

impl ReplayHost for Desktop {
    fn windows(&mut self) -> Vec<WindowView> {
        self.windows.clone()
    }

    fn snapshot(&mut self) -> Snapshot {
        self.snapshots_read += 1;
        if let Some((after, window)) = self.appears.clone()
            && self.snapshots_read > after
        {
            self.windows.insert(0, window);
            self.appears = None;
        }
        self.front_controls()
            .map_or_else(|| snapshot(99, &[]), |controls| controls.clone())
    }

    /// Invoking Save shows the last typed value, and creating a folder shows the folder.
    fn act(&mut self, action: &Action) -> Result<Verification, String> {
        self.acted.push(action.clone());
        let shown = match &action.operation {
            Operation::Explorer(ExplorerCommand::CreateFolder(name)) => Some(name.clone()),
            Operation::Invoke => {
                let save = self.front_controls().is_some_and(|controls| {
                    controls
                        .elements
                        .iter()
                        .any(|element| element.reference == action.target && element.name == "Save")
                });
                self.typed().last().cloned().filter(|_| save)
            }
            _ => None,
        };
        if let (Some(name), Some(controls)) = (shown, self.front_controls_mut()) {
            let id = controls.elements.len() as u64 + 100;
            controls.elements.push(Element {
                reference: ElementRef {
                    snapshot: controls.version,
                    id,
                },
                role: Role::Other,
                name,
            });
        }
        Ok(self.evidence())
    }

    fn desktop(&mut self, operation: &DesktopOperation) -> Result<Verification, String> {
        self.desktop.push(operation.clone());
        match operation {
            DesktopOperation::Open(AppRef::Name(name)) => {
                let (_, opened) = self
                    .programs
                    .iter()
                    .find(|(program, _)| program == name)
                    .ok_or("not installed")?;
                self.windows.insert(0, opened.clone());
            }
            DesktopOperation::Open(_) => return Err("not installed".into()),
            DesktopOperation::SwitchTo(target) => {
                let index = self
                    .windows
                    .iter()
                    .position(|open| open == target)
                    .ok_or("window closed")?;
                let target = self.windows.remove(index);
                self.windows.insert(0, target);
            }
            DesktopOperation::Press { .. } => {}
            DesktopOperation::WaitFor { window, .. } => {
                let met = self.windows.iter().any(|open| window.matches(open));
                return Ok(if met {
                    Verification::Verified
                } else {
                    Verification::Unknown
                });
            }
        }
        Ok(self.evidence())
    }

    fn replaces_existing(&mut self, command: &ExplorerCommand) -> Result<bool, String> {
        self.replace_checks.push(command.clone());
        if !self.folder_readable {
            return Err("folder unavailable".into());
        }
        let destination = match command {
            ExplorerCommand::CreateFolder(name) | ExplorerCommand::Rename { name, .. } => {
                name.clone()
            }
            ExplorerCommand::Move { item, folder } => format!("{folder}\\{item}"),
        };
        Ok(self.existing.contains(&destination))
    }

    fn confirm(&mut self, request: &Confirmation) -> bool {
        self.asked.push(request.clone());
        self.approve
    }

    fn announce(&mut self, message: &str) {
        self.announced.push(message.into());
    }
}

fn control(
    window: WindowView,
    before: &Snapshot,
    name: &str,
    operation: Operation,
) -> JournalEntry {
    let target = before
        .elements
        .iter()
        .find(|element| element.name == name)
        .unwrap()
        .reference;
    JournalEntry {
        window,
        step: Executed::Control {
            action: Action { target, operation },
            before: before.clone(),
            after: before.clone(),
        },
        outcome: Outcome::Verified,
        impact: Impact::Routine,
    }
}

fn showing(mut entry: JournalEntry, name: &str) -> JournalEntry {
    if let Executed::Control { after, .. } = &mut entry.step {
        let id = after.elements.len() as u64 + 100;
        after.elements.push(Element {
            reference: ElementRef {
                snapshot: after.version,
                id,
            },
            role: Role::Other,
            name: name.into(),
        });
    }
    entry
}

fn failed(mut entry: JournalEntry, outcome: Outcome) -> JournalEntry {
    entry.outcome = outcome;
    entry
}

fn press(window: WindowView, chord: &str) -> JournalEntry {
    JournalEntry {
        window,
        step: Executed::Press(chord.into()),
        outcome: Outcome::Verified,
        impact: Impact::Routine,
    }
}

fn temp_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("howlpc-tasks-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("skills.txt");
    let _ = std::fs::remove_file(&path);
    path
}

fn notepad_task(steps: Vec<TaskStep>) -> Task {
    Task {
        name: "file a report".into(),
        home: Some(Place {
            app: Some(AppRef::Name("notepad".into())),
            window: WindowMatch::process("notepad"),
        }),
        steps,
    }
}

fn routine(anchor: Anchor, operation: TaskOperation) -> TaskStep {
    TaskStep::Control {
        anchor,
        operation,
        impact: Impact::Routine,
    }
}

#[test]
fn a_recorded_three_step_task_replays_with_a_different_parameter() {
    let form = report_form(3);
    let date = "2026-12-15";
    let journal = vec![
        control(
            notepad(),
            &form,
            "Text editor",
            Operation::SetValue(format!("Weekly report for {date}")),
        ),
        failed(
            control(notepad(), &form, "Send", Operation::Invoke),
            Outcome::Failed,
        ),
        control(
            notepad(),
            &form,
            "File name",
            Operation::SetValue("repot.txt".into()),
        ),
        control(
            notepad(),
            &form,
            "File name",
            Operation::SetValue(format!("report-{date}.txt")),
        ),
        failed(
            control(notepad(), &form, "OK", Operation::Invoke),
            Outcome::Unconfirmed,
        ),
        showing(
            control(notepad(), &form, "Save", Operation::Invoke),
            &format!("report-{date}.txt"),
        ),
    ];

    let recording = record_task(" file a report ", &journal, &[("date", date)]).unwrap();
    let task = recording.task;
    assert_eq!(
        task,
        notepad_task(vec![
            routine(
                anchor(Role::Document, "Text editor"),
                TaskOperation::Set(Template::parse("Weekly report for {date}").unwrap()),
            ),
            routine(
                anchor(Role::Edit, "File name"),
                TaskOperation::Set(Template::parse("report-{date}.txt").unwrap()),
            ),
            routine(anchor(Role::Button, "Save"), TaskOperation::Invoke),
            TaskStep::Check {
                role: Role::Other,
                name: Template::parse("report-{date}.txt").unwrap(),
            },
        ])
    );
    assert_eq!(recording.skipped.len(), 3, "{:?}", recording.skipped);
    assert_eq!(task.parameters(), ["date"]);

    let path = temp_file("record");
    FileSkills::open(&path).unwrap().save_task(task).unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.starts_with("howlpc-skills 3\n"));
    assert!(!saved.contains(date));

    let store = FileSkills::open(&path).unwrap();
    let task = store.task("File A Report").unwrap();
    let mut desktop = Desktop::new(vec![notepad()]);
    let outcome = replay_task(task, &[("Date", "2026-12-16")], &mut desktop, TIMEOUT);
    assert_eq!(outcome, ReplayOutcome::Completed);
    assert_eq!(
        desktop.typed(),
        ["Weekly report for 2026-12-16", "report-2026-12-16.txt"]
    );
    assert_eq!(desktop.acted.len(), 3);
    assert!(desktop.asked.is_empty());
    assert!(desktop.desktop.is_empty());
}

#[test]
fn a_missing_parameter_stops_before_any_step_with_a_clear_message() {
    let task = notepad_task(vec![routine(
        anchor(Role::Edit, "File name"),
        TaskOperation::Set(Template::parse("{name}-{date}.txt").unwrap()),
    )]);
    let mut desktop = Desktop::new(vec![notepad()]);
    let outcome = replay_task(&task, &[("name", "report")], &mut desktop, TIMEOUT);
    assert_eq!(
        outcome,
        ReplayOutcome::NotStarted {
            task: "file a report".into(),
            error: BindError::Missing(vec!["date".into()]),
        }
    );
    assert_eq!(
        outcome.to_string(),
        "'file a report' needs a value for 'date'."
    );
    let outcome = replay_task(
        &task,
        &[("name", "a"), ("date", "1"), ("Date", "2")],
        &mut desktop,
        TIMEOUT,
    );
    assert_eq!(
        outcome.to_string(),
        "'file a report' was given two values for 'date'."
    );
    assert!(desktop.acted.is_empty());
}

#[test]
fn replay_on_the_wrong_app_switches_or_opens_first() {
    let task = notepad_task(vec![
        routine(
            anchor(Role::Edit, "File name"),
            TaskOperation::Set(Template::literal("notes.txt")),
        ),
        TaskStep::Press {
            chord: "Ctrl+S".into(),
            impact: Impact::Routine,
        },
    ]);

    let mut behind = Desktop::new(vec![browser(), notepad()]);
    assert_eq!(
        replay_task(&task, &[], &mut behind, TIMEOUT),
        ReplayOutcome::Completed
    );
    assert_eq!(behind.announced, ["Switching to notepad first."]);
    assert_eq!(
        behind.desktop,
        [
            DesktopOperation::SwitchTo(notepad()),
            DesktopOperation::Press {
                window: notepad(),
                chord: "Ctrl+S".into()
            },
        ]
    );
    assert_eq!(behind.typed(), ["notes.txt"]);

    let mut closed = Desktop::new(vec![browser()]);
    assert_eq!(
        replay_task(&task, &[], &mut closed, TIMEOUT),
        ReplayOutcome::Completed
    );
    assert_eq!(closed.announced, ["Opening notepad first."]);
    assert_eq!(
        closed.desktop[0],
        DesktopOperation::Open(AppRef::Name("notepad".into()))
    );
    assert_eq!(closed.windows[0], notepad());
    assert!(closed.asked.is_empty());

    let mut unknown = task.clone();
    unknown.home.as_mut().unwrap().app = None;
    let mut nowhere = Desktop::new(vec![browser()]);
    let outcome = replay_task(&unknown, &[], &mut nowhere, TIMEOUT);
    assert_eq!(
        outcome.to_string(),
        "Stopped at step 1 (type \"notes.txt\" into field \"File name\"): no notepad window is open."
    );
    assert!(nowhere.acted.is_empty());
}

#[test]
fn routine_steps_do_not_ask_and_sensitive_steps_ask_every_time_whatever_the_file_says() {
    let text = "howlpc-skills 2\n\
        task\tsend report\n\
        home\tname\tnotepad\tnotepad\tnone\t\n\
        control\troutine\tbutton\tSave\tinvoke\n\
        control\troutine\tbutton\tSend\tinvoke\n";
    let task = &decode_tasks(text).unwrap()[0];
    assert_eq!(task.steps[1].recorded_impact(), Impact::Routine);

    for replay in 0..2 {
        let mut desktop = Desktop::new(vec![notepad()]);
        assert_eq!(
            replay_task(task, &[], &mut desktop, TIMEOUT),
            ReplayOutcome::Completed,
            "replay {replay}"
        );
        assert_eq!(desktop.asked.len(), 1, "replay {replay}");
        assert_eq!(desktop.asked[0].impact, Impact::Send);
        assert_eq!(desktop.asked[0].step, 1);
        assert_eq!(
            desktop.asked[0].description.to_string(),
            "press button \"Send\""
        );
        assert_eq!(desktop.acted.len(), 2);
    }

    let mut declined = Desktop::new(vec![notepad()]);
    declined.approve = false;
    let outcome = replay_task(task, &[], &mut declined, TIMEOUT);
    assert!(matches!(
        &outcome,
        ReplayOutcome::Stopped(stop) if stop.step == 1 && stop.reason == StopReason::Declined(Impact::Send)
    ));
    assert_eq!(declined.acted.len(), 1);

    let recorded_delete = notepad_task(vec![TaskStep::Control {
        anchor: anchor(Role::Button, "OK"),
        operation: TaskOperation::Invoke,
        impact: Impact::Delete,
    }]);
    let mut desktop = Desktop::new(vec![notepad()]);
    replay_task(&recorded_delete, &[], &mut desktop, TIMEOUT);
    assert_eq!(desktop.asked.len(), 1);
    assert_eq!(desktop.asked[0].impact, Impact::Delete);

    let sends_mail = notepad_task(vec![TaskStep::Press {
        chord: "Ctrl+Enter".into(),
        impact: Impact::Routine,
    }]);
    let mut desktop = Desktop::new(vec![notepad()]);
    replay_task(&sends_mail, &[], &mut desktop, TIMEOUT);
    assert_eq!(desktop.asked[0].impact, Impact::Send);

    let admin = notepad_task(vec![TaskStep::Control {
        anchor: anchor(Role::Button, "Save"),
        operation: TaskOperation::Invoke,
        impact: Impact::AdminOrUac,
    }]);
    let mut desktop = Desktop::new(vec![notepad()]);
    let outcome = replay_task(&admin, &[], &mut desktop, TIMEOUT);
    assert!(matches!(
        outcome,
        ReplayOutcome::Stopped(stop) if stop.reason == StopReason::Blocked(Impact::AdminOrUac)
    ));
    assert!(desktop.asked.is_empty() && desktop.acted.is_empty());
}

#[test]
fn an_ok_button_on_a_delete_dialog_asks_and_records_its_class() {
    let dialog = WindowView {
        title: "Delete File".into(),
        class: "#32770".into(),
        process: "explorer.exe".into(),
    };
    let buttons = snapshot(4, &[(Role::Button, "Yes"), (Role::Button, "No")]);
    let recording = record_task(
        "clear downloads",
        &vec![control(dialog.clone(), &buttons, "Yes", Operation::Invoke)],
        &[],
    )
    .unwrap();
    assert_eq!(recording.task.steps[0].recorded_impact(), Impact::Delete);

    let mut unrecorded = recording.task.clone();
    unrecorded.steps[0] = routine(anchor(Role::Button, "Yes"), TaskOperation::Invoke);
    let mut desktop = Desktop::new(vec![dialog.clone()]);
    desktop.controls = vec![("explorer.exe".into(), buttons)];
    replay_task(&unrecorded, &[], &mut desktop, TIMEOUT);
    assert_eq!(desktop.asked.len(), 1);
    assert_eq!(desktop.asked[0].impact, Impact::Delete);

    assert_eq!(classify_press("Enter", &dialog), Impact::Delete);
    assert_eq!(classify_press("Tab", &dialog), Impact::Routine);
    assert_eq!(classify_press("Delete", &notepad()), Impact::Delete);
    assert_eq!(classify_press("Alt+F4", &notepad()), Impact::Unknown);
    assert_eq!(classify_press("Ctrl+S", &notepad()), Impact::Routine);
    assert_eq!(
        classify_press("Ctrl+S", &window("PowerShell", "pwsh.exe")),
        Impact::Unknown
    );
}

#[test]
fn a_missing_control_or_unconfirmed_effect_stops_the_replay_at_that_step_by_name() {
    let task = notepad_task(vec![
        routine(
            anchor(Role::Edit, "File name"),
            TaskOperation::Set(Template::literal("a.txt")),
        ),
        routine(anchor(Role::Button, "Submit report"), TaskOperation::Invoke),
        routine(anchor(Role::Button, "Save"), TaskOperation::Invoke),
    ]);
    let mut desktop = Desktop::new(vec![notepad()]);
    let outcome = replay_task(&task, &[], &mut desktop, TIMEOUT);
    assert_eq!(
        outcome.to_string(),
        "Stopped at step 2 (press button \"Submit report\"): that control is not on screen."
    );
    assert_eq!(desktop.acted.len(), 1);

    let mut unobserved = Desktop::new(vec![notepad()]);
    unobserved.effects_observed = false;
    let outcome = replay_task(&task, &[], &mut unobserved, TIMEOUT);
    assert!(matches!(
        &outcome,
        ReplayOutcome::Stopped(stop) if stop.step == 0 && stop.reason == StopReason::NotConfirmed
    ));
    assert!(outcome.to_string().contains("could not be confirmed"));
    assert_eq!(unobserved.acted.len(), 1);

    let check = notepad_task(vec![TaskStep::Check {
        role: Role::Other,
        name: Template::literal("Saved"),
    }]);
    let outcome = replay_task(&check, &[], &mut Desktop::new(vec![notepad()]), TIMEOUT);
    assert_eq!(
        outcome.to_string(),
        "Stopped at step 1 (check that item \"Saved\" appears): it did not appear."
    );

    let wait = notepad_task(vec![TaskStep::WaitFor {
        window: WindowMatch {
            process: None,
            title: Some(TitleMatch::Exact(Template::literal("Save As"))),
        },
        timeout: Duration::from_secs(5),
    }]);
    let outcome = replay_task(&wait, &[], &mut Desktop::new(vec![notepad()]), TIMEOUT);
    assert!(
        outcome
            .to_string()
            .starts_with("Stopped at step 1 (wait for window \"Save As\")")
    );
}

#[test]
fn the_recorder_drops_undone_steps_and_saves_app_switches() {
    let form = report_form(1);
    let explorer = window("Downloads", "explorer.exe");
    let files = snapshot(
        2,
        &[
            (Role::Other, "Items View"),
            (Role::Checkbox, "Hidden items"),
        ],
    );
    let journal = vec![
        JournalEntry {
            window: browser(),
            step: Executed::Open {
                app: AppRef::Name("notepad".into()),
                window: Some(notepad()),
            },
            outcome: Outcome::Verified,
            impact: Impact::Routine,
        },
        control(
            notepad(),
            &form,
            "Text editor",
            Operation::SetValue("oops".into()),
        ),
        press(notepad(), "Ctrl+Z"),
        control(
            notepad(),
            &form,
            "File name",
            Operation::SetValue("q4.txt".into()),
        ),
        press(notepad(), "Ctrl+S"),
        control(explorer.clone(), &files, "Hidden items", Operation::Toggle),
        control(explorer.clone(), &files, "Hidden items", Operation::Toggle),
        control(
            explorer.clone(),
            &files,
            "Items View",
            Operation::Explorer(ExplorerCommand::Rename {
                item: "q4.txt".into(),
                name: "Q4 final.txt".into(),
            }),
        ),
    ];
    let recording = record_task("archive q4", &journal, &[("file", "q4.txt")]).unwrap();
    assert_eq!(recording.task.home, None);
    assert_eq!(
        recording.task.steps,
        [
            TaskStep::Open {
                app: AppRef::Name("notepad".into()),
                window: WindowMatch::process("notepad"),
                impact: Impact::Routine,
            },
            routine(
                anchor(Role::Edit, "File name"),
                TaskOperation::Set(Template::parameter("file")),
            ),
            TaskStep::Press {
                chord: "Ctrl+S".into(),
                impact: Impact::Routine,
            },
            TaskStep::SwitchTo(WindowMatch::process("explorer")),
            routine(
                anchor(Role::Other, "Items View"),
                TaskOperation::Rename {
                    item: Template::parameter("file"),
                    name: Template::literal("Q4 final.txt"),
                },
            ),
        ]
    );
    assert_eq!(recording.skipped.len(), 3, "{:?}", recording.skipped);

    assert_eq!(
        record_task("x", &journal, &[("folder", "Archive")]),
        Err(RecordError::UnusedParameter("folder".into()))
    );
    assert_eq!(
        record_task(
            "x",
            &vec![failed(press(notepad(), "Tab"), Outcome::Unconfirmed)],
            &[]
        ),
        Err(RecordError::NothingToSave)
    );
    assert_eq!(record_task(" ", &journal, &[]), Err(RecordError::EmptyName));
}

#[test]
fn every_step_kind_round_trips_through_the_versioned_format() {
    let task = Task {
        name: "tab\tand {braces}".into(),
        home: Some(Place {
            app: Some(AppRef::Path(PathBuf::from(r"C:\Tools\report tool.exe"))),
            window: WindowMatch {
                process: Some("report tool".into()),
                title: Some(TitleMatch::Contains(
                    Template::parse("{client} – {{draft}}").unwrap(),
                )),
            },
        }),
        steps: vec![
            TaskStep::Open {
                app: AppRef::Name("notepad".into()),
                window: WindowMatch::process("notepad"),
                impact: Impact::Routine,
            },
            TaskStep::SwitchTo(WindowMatch::process("explorer")),
            TaskStep::Press {
                chord: "Ctrl++".into(),
                impact: Impact::Unknown,
            },
            TaskStep::WaitFor {
                window: WindowMatch {
                    process: None,
                    title: Some(TitleMatch::Exact(
                        Template::parse("{file} - Notepad").unwrap(),
                    )),
                },
                timeout: Duration::from_millis(2500),
            },
            TaskStep::Control {
                anchor: anchor(Role::Edit, "Body\tline"),
                operation: TaskOperation::Append(Template::parse("\n{note}\\").unwrap()),
                impact: Impact::Send,
            },
            routine(
                anchor(Role::Other, "List"),
                TaskOperation::Scroll { lines: -3 },
            ),
            routine(
                anchor(Role::Other, "Items View"),
                TaskOperation::CreateFolder(Template::parameter("folder")),
            ),
            routine(
                anchor(Role::Other, "Items View"),
                TaskOperation::Move {
                    item: Template::parameter("file"),
                    folder: Template::literal("Archive"),
                },
            ),
            TaskStep::Check {
                role: Role::Other,
                name: Template::parse("{file} {{saved}}").unwrap(),
            },
        ],
    };
    let tasks = vec![task.clone(), notepad_task(vec![])];
    assert_eq!(decode_tasks(&encode_tasks(&tasks)), Ok(tasks));
    assert_eq!(task.parameters(), ["client", "file", "note", "folder"]);
    assert_eq!(
        task.steps.last().unwrap().to_string(),
        "check that item \"{file} {{saved}}\" appears"
    );
    assert!(decode_tasks("howlpc-skills 4\n").is_err());
    assert!(decode_tasks("howlpc-skills 2\ncheck\tbutton\tSave").is_err());
    assert!(decode_tasks("howlpc-skills 2\ntask\tx\npress\tmaybe\tCtrl+S").is_err());
    assert!(
        decode_tasks("howlpc-skills 2\ntask\tx\ncontrol\troutine\tedit\tA\tset\t{open").is_err()
    );
}

#[test]
fn a_tasks_file_saved_by_zipline_loads_and_is_saved_with_the_howl_header() {
    let v2 = encode_tasks([&notepad_task(vec![TaskStep::Press {
        chord: "Ctrl+S".into(),
        impact: Impact::Routine,
    }])]);
    let zipline_v2 = v2.replacen("howlpc-skills 2", "zipline-skills 2", 1);
    assert_eq!(
        decode_tasks(&zipline_v2).unwrap(),
        decode_tasks(&v2).unwrap()
    );
    let zipline_v1 = "zipline-skills 1\nskill\tsave\nact\tbutton\tSave\tinvoke\n";
    let howl_v1 = zipline_v1.replacen("zipline-skills 1", "howlpc-skills 1", 1);
    assert_eq!(
        decode_tasks(zipline_v1).unwrap(),
        decode_tasks(&howl_v1).unwrap()
    );

    let path = temp_file("zipline");
    std::fs::write(&path, &zipline_v2).unwrap();
    let mut store = FileSkills::open(&path).unwrap();
    store.rename("file a report", "File the report").unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.starts_with("howlpc-skills 2\n"), "{saved}");
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_new_save_marks_user_given_writes() {
    let path = temp_file("marks");
    let task = notepad_task(vec![routine(
        anchor(Role::Edit, "File name"),
        TaskOperation::Set(Template::literal("notes.txt")),
    )]);
    FileSkills::open(&path).unwrap().save_task(task).unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.starts_with("howlpc-skills 3\n"), "{saved}");
    assert!(
        saved.contains("write\troutine\tgiven\tedit\tFile name\tset\tnotes.txt"),
        "{saved}"
    );
}

#[test]
fn a_current_format_saved_task_still_replays() {
    let path = temp_file("current");
    let task = notepad_task(vec![routine(
        anchor(Role::Edit, "File name"),
        TaskOperation::Set(Template::literal("notes.txt")),
    )]);
    FileSkills::open(&path).unwrap().save_task(task).unwrap();
    let store = FileSkills::open(&path).unwrap();
    assert!(!store.needs_saving_again("file a report"));
    let task = store.task("file a report").unwrap().clone();
    let mut desktop = Desktop::new(vec![notepad()]);
    assert_eq!(
        replay_task(&task, &[], &mut desktop, TIMEOUT),
        ReplayOutcome::Completed
    );
    assert_eq!(desktop.typed(), ["notes.txt"]);
}

#[test]
fn a_saved_unrequested_write_still_asks_at_replay() {
    let path = temp_file("unrequested");
    let task = notepad_task(vec![TaskStep::Control {
        anchor: anchor(Role::Edit, "File name"),
        operation: TaskOperation::Set(Template::literal("Ada")),
        impact: Impact::Unknown,
    }]);
    FileSkills::open(&path).unwrap().save_task(task).unwrap();
    let store = FileSkills::open(&path).unwrap();
    assert!(!store.needs_saving_again("file a report"));
    let task = store.task("file a report").unwrap().clone();
    let mut desktop = Desktop::new(vec![notepad()]);
    desktop.approve = false;
    let outcome = replay_task(&task, &[], &mut desktop, TIMEOUT);
    assert_eq!(desktop.asked.len(), 1);
    assert_eq!(desktop.asked[0].impact, Impact::Unknown);
    assert!(desktop.typed().is_empty());
    assert!(matches!(
        outcome,
        ReplayOutcome::Stopped(stop) if stop.reason == StopReason::Declined(Impact::Unknown)
    ));
}

#[test]
fn a_newer_format_file_is_refused_cleanly_by_the_loader() {
    let newer = "howlpc-skills 4\ntask\tx\ncontrol\troutine\tbutton\tSave\tinvoke\n";
    let error = decode_tasks(newer).unwrap_err();
    assert!(
        error.to_string().contains("newer version of Howl"),
        "{error}"
    );
    let path = temp_file("newer");
    std::fs::write(&path, newer).unwrap();
    let error = FileSkills::open(&path)
        .err()
        .expect("the newer file is refused");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(
        error.to_string().contains("newer version of Howl"),
        "{error}"
    );
}

#[test]
fn a_task_saved_before_write_marks_is_refused_until_saved_again() {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/skills-before-write-marks.txt");
    let path = temp_file("before-marks");
    std::fs::copy(&fixture, &path).unwrap();
    let store = FileSkills::open(&path).unwrap();
    assert_eq!(store.list().len(), 1, "an old task is still listed");
    assert!(store.needs_saving_again("my saved task"));
    let reply = howlpc::skills::session::needs_saving_again_reply(&store, "my saved task")
        .expect("an old task is refused");
    assert_eq!(reply.message, howlpc::skills::session::SAVE_IT_AGAIN);
    assert!(!reply.done);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        std::fs::read(&fixture).unwrap()
    );
}

#[test]
fn an_old_format_skills_file_loads_replays_and_can_be_listed_renamed_and_deleted() {
    let path = temp_file("legacy");
    std::fs::write(
        &path,
        "howlpc-skills 1\nskill\tfill_form\nparam\tedit\tFile name\tname\nact\tbutton\tSave\tinvoke\ncheck\tbutton\tOK\n",
    )
    .unwrap();
    let mut store = FileSkills::open(&path).unwrap();
    let task = store.task("fill form").unwrap().clone();
    assert_eq!(task.home, None);
    assert_eq!(
        task.steps[0],
        routine(
            anchor(Role::Edit, "File name"),
            TaskOperation::Set(Template::parameter("name"))
        )
    );
    assert!(store.find("fill_form").is_some());

    let mut desktop = Desktop::new(vec![notepad(), browser()]);
    assert_eq!(
        replay_task(&task, &[("name", "x.txt")], &mut desktop, TIMEOUT),
        ReplayOutcome::Completed
    );
    assert_eq!(desktop.typed(), ["x.txt"]);
    assert!(desktop.announced.is_empty());

    store.rename("fill form", "Fill the form").unwrap();
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .starts_with("howlpc-skills 1\n")
    );
    store
        .save_task(notepad_task(vec![TaskStep::Press {
            chord: "Ctrl+S".into(),
            impact: Impact::Routine,
        }]))
        .unwrap();
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .starts_with("howlpc-skills 2\n")
    );
    let names: Vec<_> = store.list().iter().map(|task| task.name.as_str()).collect();
    assert_eq!(names, ["Fill the form", "file a report"]);
    assert_eq!(store.names(), ["Fill the form"]);
    assert!(matches!(
        store.rename("fill the form", "File a Report"),
        Err(StoreError::NameTaken(_))
    ));
    assert!(matches!(
        store.delete("missing"),
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        store.rename("fill the form", " "),
        Err(StoreError::EmptyName)
    ));

    let reopened = FileSkills::open(&path).unwrap();
    assert_eq!(reopened.list(), store.list());
    store.delete("FILE A REPORT").unwrap();
    let reopened = FileSkills::open(&path).unwrap();
    assert_eq!(reopened.list().len(), 1);
    assert!(reopened.task("file a report").is_none());

    std::fs::write(&path, "corrupt").unwrap();
    assert!(matches!(
        store.delete("Fill the form"),
        Err(StoreError::Io(_))
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "corrupt");
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn a_task_without_a_saved_window_still_checks_the_live_dialog() {
    let dialog = WindowView {
        title: "Delete File".into(),
        class: "#32770".into(),
        process: "explorer.exe".into(),
    };
    for text in [
        "howlpc-skills 1\nskill\tclear\nact\tbutton\tYes\tinvoke\n",
        "howlpc-skills 2\ntask\tclear\ncontrol\troutine\tbutton\tYes\tinvoke\n",
    ] {
        let task = &decode_tasks(text).unwrap()[0];
        assert_eq!(task.home, None);
        let mut desktop = Desktop::new(vec![dialog.clone()]);
        desktop.controls = vec![(
            "explorer.exe".into(),
            snapshot(4, &[(Role::Button, "Yes"), (Role::Button, "No")]),
        )];
        desktop.approve = false;
        let outcome = replay_task(task, &[], &mut desktop, TIMEOUT);
        assert_eq!(desktop.asked.len(), 1, "{text}");
        assert_eq!(desktop.asked[0].impact, Impact::Delete);
        assert!(matches!(
            outcome,
            ReplayOutcome::Stopped(stop) if stop.step == 0 && stop.reason == StopReason::Declined(Impact::Delete)
        ));
        assert!(desktop.acted.is_empty());
    }
}

#[test]
fn an_explorer_rename_or_move_onto_an_existing_file_asks_as_a_delete() {
    let explorer = window("Documents", "explorer.exe");
    let files = snapshot(5, &[(Role::Other, "Items View")]);
    let task = Task {
        name: "file the budget".into(),
        home: Some(Place {
            app: Some(AppRef::Name("explorer".into())),
            window: WindowMatch::process("explorer"),
        }),
        steps: vec![
            routine(
                anchor(Role::Other, "Items View"),
                TaskOperation::Rename {
                    item: Template::literal("report.txt"),
                    name: Template::parameter("name"),
                },
            ),
            routine(
                anchor(Role::Other, "Items View"),
                TaskOperation::Move {
                    item: Template::parameter("name"),
                    folder: Template::literal("Archive"),
                },
            ),
        ],
    };
    let desktop_with = |existing: &[&str]| {
        let mut desktop = Desktop::new(vec![explorer.clone()]);
        desktop.controls = vec![("explorer.exe".into(), files.clone())];
        desktop.existing = existing.iter().map(|name| (*name).to_owned()).collect();
        desktop
    };

    let mut clear = desktop_with(&["notes.txt"]);
    assert_eq!(
        replay_task(&task, &[("name", "budget.xlsx")], &mut clear, TIMEOUT),
        ReplayOutcome::Completed
    );
    assert!(clear.asked.is_empty());
    assert_eq!(
        clear.replace_checks[0],
        ExplorerCommand::Rename {
            item: "report.txt".into(),
            name: "budget.xlsx".into()
        }
    );

    let mut renamed_onto = desktop_with(&["budget.xlsx"]);
    renamed_onto.approve = false;
    let outcome = replay_task(
        &task,
        &[("name", "budget.xlsx")],
        &mut renamed_onto,
        TIMEOUT,
    );
    assert_eq!(renamed_onto.asked.len(), 1);
    assert_eq!(renamed_onto.asked[0].impact, Impact::Delete);
    assert!(matches!(
        outcome,
        ReplayOutcome::Stopped(stop) if stop.step == 0 && stop.reason == StopReason::Declined(Impact::Delete)
    ));
    assert!(renamed_onto.acted.is_empty());

    let mut moved_onto = desktop_with(&["Archive\\budget.xlsx"]);
    assert_eq!(
        replay_task(&task, &[("name", "budget.xlsx")], &mut moved_onto, TIMEOUT),
        ReplayOutcome::Completed
    );
    assert_eq!(moved_onto.asked.len(), 1);
    assert_eq!(moved_onto.asked[0].step, 1);
    assert_eq!(moved_onto.asked[0].impact, Impact::Delete);

    let mut unreadable = desktop_with(&[]);
    unreadable.folder_readable = false;
    replay_task(&task, &[("name", "budget.xlsx")], &mut unreadable, TIMEOUT);
    assert_eq!(unreadable.asked[0].impact, Impact::Unknown);
}

fn dialog(title: &str) -> WindowView {
    WindowView {
        title: title.into(),
        class: "#32770".into(),
        process: "explorer.exe".into(),
    }
}

fn slack() -> WindowView {
    window("general - Slack", "slack.exe")
}

#[test]
fn a_plain_confirmation_on_a_standard_dialog_asks_like_enter_does() {
    let run = dialog("Run");
    let controls = snapshot(
        6,
        &[
            (Role::Edit, "Open:"),
            (Role::Button, "OK"),
            (Role::Button, "Cancel"),
        ],
    );
    let recording = record_task(
        "run a command",
        &vec![
            control(
                run.clone(),
                &controls,
                "Open:",
                Operation::SetValue("notepad".into()),
            ),
            control(run.clone(), &controls, "OK", Operation::Invoke),
        ],
        &[("command", "notepad")],
    )
    .unwrap();
    assert_eq!(recording.task.steps[1].recorded_impact(), Impact::Unknown);

    let task = Task {
        name: "run a command".into(),
        home: None,
        steps: vec![
            routine(
                anchor(Role::Edit, "Open:"),
                TaskOperation::Set(Template::parameter("command")),
            ),
            routine(anchor(Role::Button, "OK"), TaskOperation::Invoke),
        ],
    };
    let mut desktop = Desktop::new(vec![run.clone()]);
    desktop.controls = vec![("explorer.exe".into(), controls)];
    desktop.approve = false;
    let outcome = replay_task(&task, &[("command", "cmd /c del *")], &mut desktop, TIMEOUT);
    assert_eq!(desktop.asked.len(), 1);
    assert_eq!(desktop.asked[0].step, 1);
    assert_eq!(desktop.asked[0].impact, Impact::Unknown);
    assert!(matches!(
        outcome,
        ReplayOutcome::Stopped(stop) if stop.reason == StopReason::Declined(Impact::Unknown)
    ));
    assert_eq!(desktop.typed(), ["cmd /c del *"]);
    assert_eq!(desktop.acted.len(), 1);

    let confirm = dialog("Confirm Save As");
    for (button, impact) in [
        ("&Yes", Impact::Unknown),
        ("OK", Impact::Unknown),
        ("No", Impact::Routine),
        ("Cancel", Impact::Routine),
    ] {
        assert_eq!(
            classify_control(button, &Operation::Invoke, Some(&confirm)),
            impact,
            "{button}"
        );
    }
    assert_eq!(
        classify_control("OK", &Operation::Invoke, Some(&notepad())),
        Impact::Routine
    );
    assert_eq!(
        classify_control("Yes", &Operation::Invoke, Some(&dialog("Delete File"))),
        Impact::Delete
    );
}

#[test]
fn a_replayed_click_that_leaves_unsaved_work_behind_asks_like_a_delete() {
    let prompt = window("Notepad", "notepad.exe");
    for name in [
        "Don't Save",
        "Don\u{2BC}t Save",
        "Close w/o saving",
        "Close w/o Saving Changes",
        "Close and lose changes",
    ] {
        for window in [Some(&prompt), Some(&notepad()), None] {
            assert_eq!(
                classify_control(name, &Operation::Invoke, window),
                Impact::Delete,
                "{name}"
            );
        }
    }
    for name in ["Save", "Save as", "Save all", "Cancel", "Close"] {
        assert_eq!(
            classify_control(name, &Operation::Invoke, Some(&notepad())),
            Impact::Routine,
            "{name}"
        );
    }
}

#[test]
fn a_replayed_no_in_a_save_prompt_asks_like_a_delete_and_a_no_answer_leaves_it_unclicked() {
    let prompt = window("Notepad", "notepad.exe");
    let save_prompt = |question: &str| {
        snapshot(
            8,
            &[
                (Role::Other, "Notepad"),
                (Role::Other, question),
                (Role::Button, "Yes"),
                (Role::Button, "No"),
                (Role::Button, "Cancel"),
            ],
        )
    };
    let task = |button: &str| Task {
        name: "close without saving".into(),
        home: None,
        steps: vec![routine(anchor(Role::Button, button), TaskOperation::Invoke)],
    };
    let run = |question: &str, button: &str, approve: bool| {
        let mut desktop = Desktop::new(vec![prompt.clone()]);
        desktop.controls = vec![("notepad.exe".into(), save_prompt(question))];
        desktop.approve = approve;
        let outcome = replay_task(&task(button), &[], &mut desktop, TIMEOUT);
        (outcome, desktop)
    };

    let (outcome, declined) = run("Do you want to save changes to Untitled?", "No", false);
    assert_eq!(declined.asked.len(), 1);
    assert_eq!(declined.asked[0].impact, Impact::Delete);
    assert!(matches!(
        outcome,
        ReplayOutcome::Stopped(stop) if stop.reason == StopReason::Declined(Impact::Delete)
    ));
    assert!(
        declined.acted.is_empty(),
        "a no answer leaves the prompt unclicked"
    );

    let (outcome, approved) = run("Do you want to save changes to Untitled?", "No", true);
    assert_eq!(outcome, ReplayOutcome::Completed);
    assert_eq!(approved.asked[0].impact, Impact::Delete);
    assert_eq!(approved.acted.len(), 1);

    let (outcome, saved) = run("Do you want to save changes to Untitled?", "Yes", true);
    assert_eq!(outcome, ReplayOutcome::Completed);
    assert!(saved.asked.is_empty(), "Yes saves, so it stays routine");

    let (outcome, other) = run("Do you want to continue?", "No", true);
    assert_eq!(outcome, ReplayOutcome::Completed);
    assert!(other.asked.is_empty(), "No elsewhere stays routine");
}

#[test]
fn a_replayed_format_menu_runs_but_formatting_a_disk_asks_like_a_delete() {
    for name in ["Format", "Format Painter", "Format Cells..."] {
        assert_eq!(
            classify_control(name, &Operation::Invoke, Some(&notepad())),
            Impact::Routine,
            "{name}"
        );
    }
    assert_eq!(
        classify_control("OK", &Operation::Invoke, Some(&dialog("Format"))),
        Impact::Delete,
        "OK in a dialog titled Format formats a disk"
    );
    let explorer = window("This PC", "explorer.exe");
    for name in ["Format...", "Format USB Drive (E:)", "Format SD card"] {
        assert_eq!(
            classify_control(name, &Operation::Invoke, Some(&explorer)),
            Impact::Delete,
            "{name}"
        );
    }
}

#[test]
fn keys_are_classed_the_same_whatever_their_spelling() {
    for (same, window) in [
        (["Shift+Delete", "Delete+Shift", "del+SHIFT"], notepad()),
        (["Ctrl+Enter", "Enter+Ctrl", "control+return"], notepad()),
        (["Space", "Spacebar", "SPACEBAR"], dialog("Confirm")),
        (
            ["Ctrl+D", "d+ctrl", "Control+D"],
            window("Downloads", "explorer.exe"),
        ),
    ] {
        let classes: Vec<_> = same
            .iter()
            .map(|chord| classify_press(chord, &window))
            .collect();
        assert!(
            classes.iter().all(|class| *class == classes[0]),
            "{same:?}: {classes:?}"
        );
        assert_ne!(classes[0], Impact::Routine, "{same:?}");
    }
    assert_eq!(classify_press("Enter+Ctrl", &notepad()), Impact::Send);
    for chord in ["Alt+F04", "f04+alt", "Ctrl+F04"] {
        assert_eq!(
            classify_press(chord, &notepad()),
            Impact::Unknown,
            "{chord}"
        );
    }
    assert_eq!(classify_press("F01", &notepad()), Impact::Routine);
    let delete_file = dialog("Delete File");
    for chord in [
        "Space",
        "Ctrl+Space",
        "Shift+Enter",
        "Ctrl+Shift+Space",
        "Alt+Y",
    ] {
        assert_eq!(
            classify_press(chord, &delete_file),
            Impact::Delete,
            "{chord}"
        );
    }
    assert_eq!(classify_press("Win+R", &notepad()), Impact::Unknown);
    assert_eq!(classify_press("Ctrl+Ctrl+S", &notepad()), Impact::Unknown);
    assert_eq!(classify_press("S+Ctrl", &notepad()), Impact::Routine);

    let task = notepad_task(vec![TaskStep::Press {
        chord: "Enter+Ctrl".into(),
        impact: Impact::Routine,
    }]);
    let mut desktop = Desktop::new(vec![notepad()]);
    replay_task(&task, &[], &mut desktop, TIMEOUT);
    assert_eq!(desktop.asked.len(), 1);
    assert_eq!(desktop.asked[0].impact, Impact::Send);

    let confirm_delete = Task {
        name: "confirm delete".into(),
        home: None,
        steps: vec![TaskStep::Press {
            chord: "Ctrl+Space".into(),
            impact: Impact::Routine,
        }],
    };
    let mut desktop = Desktop::new(vec![delete_file]);
    desktop.approve = false;
    let outcome = replay_task(&confirm_delete, &[], &mut desktop, TIMEOUT);
    assert!(matches!(
        outcome,
        ReplayOutcome::Stopped(stop) if stop.reason == StopReason::Declined(Impact::Delete)
    ));
    assert!(desktop.desktop.is_empty());
}

#[test]
fn enter_or_space_asks_unless_the_window_is_a_known_editor() {
    assert_eq!(classify_press("Enter", &slack()), Impact::Unknown);
    assert_eq!(
        classify_press("Space", &window("Inbox - Outlook", "outlook.exe")),
        Impact::Unknown
    );
    assert_eq!(
        classify_press("Enter", &window("Checkout - Shop", "msedge.exe")),
        Impact::Unknown
    );
    assert_eq!(
        classify_press("Enter", &window("Downloads", "explorer.exe")),
        Impact::Unknown
    );
    for (title, process) in [
        ("main.rs - howl - Visual Studio Code", "Code.exe"),
        ("Report.docx - Word", "WINWORD.EXE"),
        ("Budget.xlsx - Excel", "EXCEL.EXE"),
    ] {
        assert_eq!(
            classify_press("Enter", &window(title, process)),
            Impact::Unknown,
            "{process}"
        );
    }
    assert_eq!(classify_press("Enter", &notepad()), Impact::Routine);
    assert_eq!(
        classify_press("Enter", &window("Calculator", "CalculatorApp.exe")),
        Impact::Routine
    );
    assert_eq!(classify_press("Shift+Enter", &notepad()), Impact::Routine);
    assert_eq!(classify_press("Tab", &slack()), Impact::Routine);

    let send_message = Task {
        name: "post standup".into(),
        home: Some(Place {
            app: Some(AppRef::Name("slack".into())),
            window: WindowMatch::process("slack"),
        }),
        steps: vec![
            routine(
                anchor(Role::Edit, "Message"),
                TaskOperation::Set(Template::parameter("text")),
            ),
            TaskStep::Press {
                chord: "Enter".into(),
                impact: Impact::Routine,
            },
        ],
    };
    for replay in 0..2 {
        let mut desktop = Desktop::new(vec![slack()]);
        desktop.controls = vec![("slack.exe".into(), snapshot(8, &[(Role::Edit, "Message")]))];
        assert_eq!(
            replay_task(&send_message, &[("text", "done")], &mut desktop, TIMEOUT),
            ReplayOutcome::Completed
        );
        assert_eq!(desktop.asked.len(), 1, "replay {replay}");
        assert_eq!(desktop.asked[0].step, 1);
    }

    let recording = record_task("post standup", &vec![press(slack(), "Enter")], &[]).unwrap();
    assert_eq!(recording.task.steps[0].recorded_impact(), Impact::Unknown);
}

#[test]
fn ctrl_d_in_explorer_deletes() {
    assert_eq!(
        classify_press("Ctrl+D", &window("Downloads", "explorer.exe")),
        Impact::Delete
    );
    assert_eq!(classify_press("Ctrl+D", &notepad()), Impact::Routine);
}

#[test]
fn a_dialog_that_opens_while_waiting_is_judged_as_itself_and_checks_need_the_expected_window() {
    let main = window("Downloads", "explorer.exe");
    let task = Task {
        name: "confirm".into(),
        home: Some(Place {
            app: Some(AppRef::Name("explorer".into())),
            window: WindowMatch::process("explorer"),
        }),
        steps: vec![routine(anchor(Role::Button, "Yes"), TaskOperation::Invoke)],
    };
    let mut desktop = Desktop::new(vec![main.clone()]);
    desktop.controls = vec![
        (
            "Delete File".into(),
            snapshot(9, &[(Role::Button, "Yes"), (Role::Button, "No")]),
        ),
        (
            "explorer.exe".into(),
            snapshot(10, &[(Role::Other, "Items View")]),
        ),
    ];
    desktop.appears = Some((1, dialog("Delete File")));
    desktop.approve = false;
    let outcome = replay_task(&task, &[], &mut desktop, Duration::from_millis(500));
    assert_eq!(desktop.asked.len(), 1);
    assert_eq!(desktop.asked[0].impact, Impact::Delete);
    assert!(matches!(outcome, ReplayOutcome::Stopped(_)));
    assert!(desktop.acted.is_empty());

    let check = notepad_task(vec![TaskStep::Check {
        role: Role::Other,
        name: Template::literal("Saved"),
    }]);
    let mut desktop = Desktop::new(vec![browser(), notepad()]);
    desktop
        .controls
        .push(("chrome.exe".into(), snapshot(11, &[(Role::Other, "Saved")])));
    let outcome = replay_task(&check, &[], &mut desktop, TIMEOUT);
    assert!(matches!(
        outcome,
        ReplayOutcome::Stopped(stop) if stop.reason == StopReason::CheckFailed
    ));
    assert_eq!(desktop.windows[0], notepad());
}

#[test]
fn corrections_and_undo_only_drop_the_step_they_correct() {
    let form = report_form(12);
    let chrome_form = snapshot(13, &[(Role::Edit, "File name")]);
    let set = |window: WindowView, snapshot: &Snapshot, value: &str| {
        control(
            window,
            snapshot,
            "File name",
            Operation::SetValue(value.into()),
        )
    };

    let two_apps = record_task(
        "two forms",
        &vec![
            set(notepad(), &form, "a.txt"),
            set(browser(), &chrome_form, "b.txt"),
        ],
        &[],
    )
    .unwrap();
    assert_eq!(two_apps.task.steps.len(), 3, "{:?}", two_apps.task.steps);
    assert!(two_apps.skipped.is_empty());

    let undo_after_save = record_task(
        "save then undo",
        &vec![
            control(notepad(), &form, "Save", Operation::Invoke),
            press(notepad(), "Ctrl+Z"),
        ],
        &[],
    )
    .unwrap();
    assert_eq!(
        undo_after_save.task.steps,
        [
            routine(anchor(Role::Button, "Save"), TaskOperation::Invoke),
            TaskStep::Press {
                chord: "Ctrl+Z".into(),
                impact: Impact::Routine
            },
        ]
    );

    let undo_elsewhere = record_task(
        "undo elsewhere",
        &vec![set(notepad(), &form, "a.txt"), press(browser(), "Ctrl+Z")],
        &[],
    )
    .unwrap();
    assert_eq!(undo_elsewhere.task.steps.len(), 3);
    assert!(undo_elsewhere.skipped.is_empty());

    let undo_last_value = record_task(
        "undo last value",
        &vec![
            set(notepad(), &form, "abc"),
            set(notepad(), &form, "oops"),
            press(notepad(), "z+CTRL"),
        ],
        &[],
    )
    .unwrap();
    assert_eq!(
        undo_last_value.task.steps,
        [routine(
            anchor(Role::Edit, "File name"),
            TaskOperation::Set(Template::literal("abc"))
        )]
    );
}

#[test]
fn a_check_for_what_appeared_follows_the_parameter() {
    let explorer = window("Documents", "explorer.exe");
    let files = snapshot(14, &[(Role::Other, "Items View")]);
    let recording = record_task(
        "new month",
        &vec![showing(
            control(
                explorer.clone(),
                &files,
                "Items View",
                Operation::Explorer(ExplorerCommand::CreateFolder("March".into())),
            ),
            "March",
        )],
        &[("month", "March")],
    )
    .unwrap();
    assert_eq!(
        recording.task.steps[1],
        TaskStep::Check {
            role: Role::Other,
            name: Template::parameter("month")
        }
    );

    let mut desktop = Desktop::new(vec![explorer]);
    desktop.controls = vec![("explorer.exe".into(), files)];
    assert_eq!(
        replay_task(
            &recording.task,
            &[("month", "April")],
            &mut desktop,
            TIMEOUT
        ),
        ReplayOutcome::Completed
    );
    assert_eq!(
        desktop.acted[0].operation,
        Operation::Explorer(ExplorerCommand::CreateFolder("April".into()))
    );
}

#[test]
fn a_save_that_would_not_read_back_is_refused_and_the_file_is_kept() {
    let switch_to_anything = notepad_task(vec![TaskStep::SwitchTo(WindowMatch::default())]);
    for (legacy, name) in [
        (
            "howlpc-skills 1\nskill\tfill\nparam\tedit\tName\tfile{part}\n",
            "fill",
        ),
        (
            "howlpc-skills 1\nskill\tblank\nparam\tedit\tName\t\n",
            "blank",
        ),
        (
            "howlpc-skills 1\nskill\tsave\nact\tbutton\tSave\tinvoke\n",
            "file a report",
        ),
    ] {
        let path = temp_file(name);
        std::fs::write(&path, legacy).unwrap();
        let mut store = FileSkills::open(&path).unwrap();
        let new_task = if name == "file a report" {
            switch_to_anything.clone()
        } else {
            notepad_task(vec![TaskStep::Press {
                chord: "Ctrl+S".into(),
                impact: Impact::Routine,
            }])
        };
        match store.save_task(new_task) {
            Err(StoreError::Unreadable(unreadable)) => assert_eq!(unreadable, name),
            other => panic!("{name}: {other:?}"),
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), legacy);
        assert_eq!(FileSkills::open(&path).unwrap().list().len(), 1);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}

/// Save, list, replay and delete as the tray does them, against fake windows.
mod tray_skills {
    use super::temp_file;
    use howlpc::{
        actions::{
            contract::{Action, ActionError, Operation, Receipt, Route},
            desktop::{
                DesktopAction, DesktopError, DesktopExecutor, DesktopReport, FixtureDesktop,
                WindowInfo, WindowRef,
            },
        },
        core::contract::{
            InstructionLoop, Operator, Planned, Proceed, Resolved, Scope, Settings, Step,
            StepOutcome,
        },
        overlay::contract::WolfState,
        safety::{
            FixedPolicy,
            contract::{Impact, Proposal},
        },
        skills::{
            FileSkills, TaskStore,
            record::Executed,
            replay::{Confirmation, ReplayOutcome},
            session::{
                FieldReading, Journal, REPLAY_TIMEOUT, ReplayDesktop, ReplayEvent, ReplayUi,
                SkillCommand, delete, is_saved, list, parse_command, password_evidence, preview,
                replay, save,
            },
            task::{AppRef, TaskOperation, TaskStep, WindowMatch, WindowView},
        },
        uia::contract::{
            Bounds, ChangeKind, Element, ElementRef, Role, Snapshot, TreeQuality, UiEvent,
            UiEvents, UiReader,
        },
        verification::{EventVerifier, contract::Verification},
    };
    use std::{
        cell::{Cell, RefCell},
        collections::{HashMap, VecDeque},
        rc::Rc,
        time::{Duration, Instant},
    };

    const NOTEPAD: usize = 0x10;
    const TIMEOUT: Duration = Duration::from_millis(50);

    type Log = Rc<RefCell<Vec<String>>>;

    /// A window's controls. A control named in `silent` shows no effect when used.
    struct Win {
        version: u64,
        elements: Vec<(Role, String)>,
        silent: Vec<String>,
        /// How long after an action its effect shows.
        delay: Duration,
        /// Text a control already holds, by name; every other control is empty.
        held: Vec<(String, String)>,
    }

    type Windows = Rc<RefCell<HashMap<usize, Win>>>;

    fn snapshot_of(win: &Win) -> Snapshot {
        Snapshot {
            version: win.version,
            quality: TreeQuality::Usable,
            elements: win
                .elements
                .iter()
                .zip(1..)
                .map(|((role, name), id)| Element {
                    reference: ElementRef {
                        snapshot: win.version,
                        id,
                    },
                    role: *role,
                    name: name.clone(),
                })
                .collect(),
        }
    }

    /// One fake window's controls, read and used the way the tray's window scope is.
    struct FakeScope {
        handle: usize,
        windows: Windows,
        events: VecDeque<UiEvent>,
        log: Log,
        /// Set when an action runs, as a stop key pressed while it runs would be.
        stop_on_action: Option<Rc<Cell<bool>>>,
    }

    impl UiReader for FakeScope {
        fn snapshot(&mut self) -> Snapshot {
            self.windows
                .borrow()
                .get(&self.handle)
                .map(snapshot_of)
                .unwrap_or(Snapshot {
                    version: 0,
                    quality: TreeQuality::Unavailable,
                    elements: Vec::new(),
                })
        }

        fn value(&mut self, element: ElementRef) -> Option<String> {
            let windows = self.windows.borrow();
            let win = windows.get(&self.handle)?;
            let (_, name) = win
                .elements
                .get(usize::try_from(element.id).ok()?.checked_sub(1)?)
                .filter(|_| element.snapshot == win.version)?;
            Some(
                win.held
                    .iter()
                    .find(|(holder, _)| holder == name)
                    .map(|(_, text)| text.clone())
                    .unwrap_or_default(),
            )
        }
    }

    impl UiEvents for FakeScope {
        fn discard_pending(&mut self) {
            self.events.clear();
        }

        fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
            let event = self.events.pop_front()?;
            let delay = self.windows.borrow().get(&self.handle)?.delay;
            if delay > timeout {
                std::thread::sleep(timeout);
                return None;
            }
            std::thread::sleep(delay);
            Some(event)
        }
    }

    impl Scope for FakeScope {
        fn execute(&mut self, action: &Action, _route: Route) -> Result<Receipt, ActionError> {
            let windows = self.windows.borrow();
            let win = windows.get(&self.handle).ok_or(ActionError::Unavailable)?;
            if action.target.snapshot != win.version {
                return Err(ActionError::StaleTarget);
            }
            let (_, name) = win
                .elements
                .get(action.target.id as usize - 1)
                .ok_or(ActionError::StaleTarget)?;
            self.log
                .borrow_mut()
                .push(format!("{:?} {name}", action.operation));
            let kind = match action.operation {
                Operation::SetValue(_) | Operation::Append(_) => ChangeKind::ValueChanged,
                _ => ChangeKind::Invoked,
            };
            let expected = UiEvent {
                source: action.target,
                kind,
            };
            if !win.silent.contains(name) {
                self.events.push_back(expected);
            }
            if let Some(stop) = &self.stop_on_action {
                stop.set(true);
            }
            Ok(Receipt { expected })
        }
    }

    struct Desk {
        desktop: FixtureDesktop,
        windows: Windows,
        log: Log,
        stop_on_action: Option<Rc<Cell<bool>>>,
    }

    impl ReplayDesktop for Desk {
        fn windows(&mut self) -> Vec<WindowInfo> {
            self.desktop.windows.clone()
        }

        fn execute(&mut self, action: &DesktopAction) -> Result<DesktopReport, DesktopError> {
            self.log.borrow_mut().push(format!("{action:?}"));
            self.desktop.execute(action)
        }

        fn attach(&mut self, window: &WindowInfo) -> Option<Box<dyn Scope>> {
            Some(Box::new(FakeScope {
                handle: window.window.handle,
                windows: self.windows.clone(),
                events: VecDeque::new(),
                log: self.log.clone(),
                stop_on_action: self.stop_on_action.clone(),
            }))
        }
    }

    fn notepad_info() -> WindowInfo {
        WindowInfo {
            window: WindowRef {
                handle: NOTEPAD,
                process_id: 0x10,
                thread_id: 0x11,
            },
            title: "Untitled - Notepad".into(),
            class: "Notepad".into(),
            process: "notepad.exe".into(),
            owner: None,
        }
    }

    fn desk(silent: &[&str]) -> Desk {
        let mut desktop = FixtureDesktop::new([]);
        desktop.windows.push(notepad_info());
        let win = Win {
            version: 7,
            elements: [
                (Role::Edit, "Text editor"),
                (Role::Button, "Save"),
                (Role::Button, "Export"),
                (Role::Button, "Delete draft"),
                (Role::Edit, "Password"),
            ]
            .into_iter()
            .map(|(role, name)| (role, name.to_owned()))
            .collect(),
            silent: silent.iter().map(|name| (*name).to_owned()).collect(),
            delay: Duration::ZERO,
            held: Vec::new(),
        };
        Desk {
            desktop,
            windows: Rc::new(RefCell::new(HashMap::from([(NOTEPAD, win)]))),
            log: Log::default(),
            stop_on_action: None,
        }
    }

    /// The person: answers questions in order, and can press the stop key while the
    /// `stop_at`-th outline is shown.
    #[derive(Default)]
    struct Person {
        answers: VecDeque<bool>,
        asked: Vec<Confirmation>,
        outlined: Vec<String>,
        progress: Vec<String>,
        stop_at: Option<usize>,
        stop: Rc<Cell<bool>>,
        /// The person presses the stop key while a step question is open.
        stop_when_asked: bool,
        /// What the person picks for each action shown, in order; then each one acts.
        picks: VecDeque<Proceed>,
        /// The steps a preview showed, with where it outlined them.
        shown: Vec<(String, Option<Bounds>)>,
        /// Whether each step a preview showed was recorded as on screen now.
        found: Vec<bool>,
    }

    impl ReplayUi for Person {
        fn stopped(&self) -> bool {
            self.stop.get()
        }

        fn progress(&mut self, text: &str) {
            self.progress.push(text.into());
        }

        fn outline(&mut self, planned: &Planned<'_>) -> Proceed {
            self.outlined.push(planned.target.name.clone());
            if self.stop_at == Some(self.outlined.len()) {
                self.stop.set(true);
                return Proceed::Stop;
            }
            self.picks.pop_front().unwrap_or(Proceed::Act)
        }

        fn announce_action(&mut self, text: &str) -> Proceed {
            self.outlined.push(text.into());
            self.picks.pop_front().unwrap_or(Proceed::Act)
        }

        fn show_step(&mut self, text: &str, bounds: Option<Bounds>) -> bool {
            self.shown.push((text.into(), bounds));
            !self.stop.get()
        }

        fn ask(&mut self, request: &Confirmation) -> bool {
            self.asked.push(request.clone());
            if self.stop_when_asked {
                self.stop.set(true);
            }
            self.answers.pop_front().unwrap_or(false)
        }

        fn record(&mut self, event: ReplayEvent<'_>) {
            if let ReplayEvent::Shown { found, .. } = event {
                self.found.push(found);
            }
        }
    }

    /// Approves what the person approved in the tray's confirmation box.
    struct Approving;

    impl Operator for Approving {
        fn confirm(&mut self, _planned: &Planned<'_>) -> bool {
            true
        }
    }

    /// Run instructions on the desk's Notepad through the instruction loop, noting each
    /// step in the journal the way the tray does.
    fn run_instructions(desk: &mut Desk, journal: &mut Journal, steps: &[(&str, Operation)]) {
        let mut scope = desk.attach(&notepad_info()).unwrap();
        for (name, operation) in steps {
            let snapshot = scope.snapshot();
            let target = snapshot
                .elements
                .iter()
                .find(|element| element.name == *name)
                .unwrap()
                .reference;
            let impact = if name.starts_with("Delete") {
                Impact::Delete
            } else {
                Impact::Routine
            };
            journal.begin(Instant::now());
            let report = InstructionLoop {
                scope: &mut *scope,
                safety: &FixedPolicy,
                verifier: &mut EventVerifier,
                operator: &mut Approving,
                settings: Settings {
                    route: Route::ForegroundAllowed,
                    confirm_live: false,
                    timeout: TIMEOUT,
                },
            }
            .run_on(
                snapshot,
                Step::new(|_: &Snapshot| {
                    Resolved::Proposal(Proposal {
                        action: Action {
                            target,
                            operation: operation.clone(),
                        },
                        impact,
                    })
                }),
            );
            let after = scope.snapshot();
            journal.note(
                notepad_view(),
                &report,
                after,
                Some(*name == "Password"),
                Instant::now(),
            );
        }
        desk.log.borrow_mut().clear();
    }

    fn notepad_view() -> WindowView {
        WindowView {
            title: "Untitled - Notepad".into(),
            class: "Notepad".into(),
            process: "notepad.exe".into(),
        }
    }

    fn typed(text: &str) -> Operation {
        Operation::SetValue(text.into())
    }

    fn saved_store(name: &str, desk: &mut Desk, steps: &[(&str, Operation)]) -> FileSkills {
        let mut store = FileSkills::open(temp_file(name)).unwrap();
        let mut journal = Journal::default();
        run_instructions(desk, &mut journal, steps);
        let reply = save(&mut store, &mut journal, "weekly note");
        assert!(reply.done, "{}", reply.message);
        store
    }

    #[test]
    fn reads_save_list_replay_and_delete_without_taking_ordinary_instructions() {
        let saved = |name: &str| name.eq_ignore_ascii_case("weekly note");
        assert_eq!(
            parse_command("Remember this as \"weekly note\".", saved),
            Some(SkillCommand::Save("weekly note".into()))
        );
        assert_eq!(
            parse_command("what have I saved?", saved),
            Some(SkillCommand::List)
        );
        assert_eq!(
            parse_command("Weekly Note", saved),
            Some(SkillCommand::Replay("Weekly Note".into()))
        );
        assert_eq!(
            parse_command("run weekly note", saved),
            Some(SkillCommand::Replay("weekly note".into()))
        );
        assert_eq!(
            parse_command("forget weekly note", saved),
            Some(SkillCommand::Delete("weekly note".into()))
        );
        for instruction in ["run", "click Run", "run tests", "delete draft", "save"] {
            assert_eq!(parse_command(instruction, saved), None, "{instruction}");
        }
    }

    #[test]
    fn a_replay_that_would_type_over_text_asks_as_delete_and_a_no_keeps_the_text() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-type-over",
            &mut desk,
            &[("Text editor", typed("Monday notes"))],
        );
        let task = store.task("weekly note").unwrap().clone();
        desk.windows
            .borrow_mut()
            .get_mut(&NOTEPAD)
            .unwrap()
            .held
            .push(("Text editor".into(), "Notes I want to keep".into()));
        desk.log.borrow_mut().clear();

        let mut person = Person::default();
        let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
        assert_ne!(result.outcome, ReplayOutcome::Completed);
        assert_eq!(person.asked.len(), 1);
        assert_eq!(person.asked[0].impact, Impact::Delete);
        assert!(desk.log.borrow().is_empty(), "the text is kept");

        let mut person = Person {
            answers: VecDeque::from([true]),
            ..Person::default()
        };
        let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
        assert_eq!(
            result.outcome,
            ReplayOutcome::Completed,
            "{}",
            result.reply.message
        );
        assert_eq!(person.asked.len(), 1, "one yes covers the step");
        assert_eq!(
            *desk.log.borrow(),
            ["SetValue(\"Monday notes\") Text editor"]
        );
    }

    #[test]
    fn a_preview_shows_every_step_in_turn_marks_the_missing_one_and_runs_nothing() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-preview",
            &mut desk,
            &[
                ("Text editor", typed("Monday notes")),
                ("Save", Operation::Invoke),
            ],
        );
        let mut task = store.task("weekly note").unwrap().clone();
        task.steps.push(TaskStep::Control {
            anchor: howlpc::skills::contract::Anchor {
                role: Role::Button,
                name: "Publish".into(),
            },
            operation: TaskOperation::Invoke,
            impact: Impact::Routine,
        });
        desk.log.borrow_mut().clear();

        let mut person = Person::default();
        let previewed = preview(&task, &mut desk, &mut person);
        assert!(desk.log.borrow().is_empty(), "{:?}", desk.log.borrow());
        let shown: Vec<&str> = person.shown.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(
            shown,
            [
                "Step 1 of 3: type \"Monday notes\" into field \"Text editor\"",
                "Step 2 of 3: press button \"Save\"",
                "Step 3 of 3: press button \"Publish\" (not on screen now)",
            ]
        );
        assert!(person.outlined.is_empty() && person.asked.is_empty());
        assert!(!previewed.ended);
        assert_eq!(
            previewed.reply.message,
            "Previewed \"weekly note\" (3 steps). Nothing was run. Not on screen now: step 3."
        );
    }

    #[test]
    fn a_preview_marks_a_wait_for_a_window_that_is_not_open_as_not_on_screen() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-preview-wait",
            &mut desk,
            &[("Save", Operation::Invoke)],
        );
        let mut task = store.task("weekly note").unwrap().clone();
        task.steps.push(TaskStep::WaitFor {
            window: WindowMatch::process("notepad"),
            timeout: TIMEOUT,
        });
        task.steps.push(TaskStep::WaitFor {
            window: WindowMatch::process("absent"),
            timeout: TIMEOUT,
        });
        desk.log.borrow_mut().clear();

        let mut person = Person::default();
        let previewed = preview(&task, &mut desk, &mut person);
        let shown: Vec<&str> = person.shown.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(
            shown,
            [
                "Step 1 of 3: press button \"Save\"",
                "Step 2 of 3: wait for window notepad",
                "Step 3 of 3: wait for window absent (not on screen now)",
            ]
        );
        assert_eq!(person.found, [true, true, false], "the log marks it too");
        assert!(desk.log.borrow().is_empty());
        assert_eq!(
            previewed.reply.message,
            "Previewed \"weekly note\" (3 steps). Nothing was run. Not on screen now: step 3."
        );
    }

    #[test]
    fn a_stopped_preview_shows_no_more_steps_and_runs_nothing() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-preview-stop",
            &mut desk,
            &[
                ("Text editor", typed("Monday notes")),
                ("Save", Operation::Invoke),
            ],
        );
        let task = store.task("weekly note").unwrap().clone();
        desk.log.borrow_mut().clear();
        let mut person = Person::default();
        person.stop.set(true);
        let previewed = preview(&task, &mut desk, &mut person);
        assert!(previewed.ended);
        assert_eq!(previewed.reply.wolf, WolfState::Stopped);
        assert!(person.shown.len() <= 1);
        assert!(desk.log.borrow().is_empty());
    }

    #[test]
    fn skip_in_a_replay_leaves_that_step_out_and_runs_the_rest() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-skip",
            &mut desk,
            &[
                ("Text editor", typed("Monday notes")),
                ("Save", Operation::Invoke),
            ],
        );
        let task = store.task("weekly note").unwrap().clone();
        desk.log.borrow_mut().clear();
        let mut person = Person {
            picks: VecDeque::from([Proceed::Skip]),
            ..Person::default()
        };
        let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
        assert_eq!(
            result.outcome,
            ReplayOutcome::Completed,
            "{}",
            result.reply.message
        );
        assert_eq!(
            *desk.log.borrow(),
            ["Invoke Save"],
            "the skipped step never ran"
        );
        assert_eq!(person.outlined, ["Text editor", "Save"]);
        assert_eq!(
            result.reply.message,
            "Replayed \"weekly note\" (2 steps, 1 skipped)."
        );
    }

    #[test]
    fn stop_on_a_replay_step_shown_in_preview_runs_nothing() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-preview-replay-stop",
            &mut desk,
            &[
                ("Text editor", typed("Monday notes")),
                ("Save", Operation::Invoke),
            ],
        );
        let task = store.task("weekly note").unwrap().clone();
        desk.log.borrow_mut().clear();
        let mut person = Person {
            picks: VecDeque::from([Proceed::Stop]),
            ..Person::default()
        };
        let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
        assert_ne!(result.outcome, ReplayOutcome::Completed);
        assert!(desk.log.borrow().is_empty(), "{:?}", desk.log.borrow());
        assert_eq!(person.outlined, ["Text editor"]);
    }

    #[test]
    fn saves_the_steps_just_run_lists_them_replays_them_and_deletes_them() {
        let mut desk = desk(&[]);
        let mut store = saved_store(
            "tray-roundtrip",
            &mut desk,
            &[
                ("Text editor", typed("Monday notes")),
                ("Save", Operation::Invoke),
            ],
        );
        let path = store.path().to_owned();
        assert!(is_saved(&store, "Weekly  note"));

        let reloaded = FileSkills::open(&path).unwrap();
        let listed = list(&reloaded);
        assert!(
            listed.message.contains("weekly note (2 steps)"),
            "{}",
            listed.message
        );

        let task = reloaded.task("weekly note").unwrap().clone();
        let mut person = Person::default();
        let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
        assert_eq!(
            result.outcome,
            ReplayOutcome::Completed,
            "{}",
            result.reply.message
        );
        assert_eq!(result.reply.wolf, WolfState::Done);
        assert_eq!(
            *desk.log.borrow(),
            ["SetValue(\"Monday notes\") Text editor", "Invoke Save"]
        );
        assert_eq!(person.outlined, ["Text editor", "Save"]);
        assert!(person.asked.is_empty());
        assert_eq!(person.progress, ["Replaying \"weekly note\""]);

        let deleted = delete(&mut store, "WEEKLY NOTE");
        assert!(deleted.done, "{}", deleted.message);
        assert!(FileSkills::open(&path).unwrap().list().is_empty());
        assert!(!delete(&mut store, "weekly note").done);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn nothing_is_saved_from_steps_that_did_not_run_or_were_not_confirmed() {
        let mut desk = desk(&["Export"]);
        let mut store = FileSkills::open(temp_file("tray-unconfirmed")).unwrap();
        let mut journal = Journal::default();
        let empty = save(&mut store, &mut journal, "empty task");
        assert!(!empty.done);
        assert_eq!(empty.wolf, WolfState::Error);
        run_instructions(&mut desk, &mut journal, &[("Export", Operation::Invoke)]);
        assert_eq!(journal.entries().len(), 1);
        assert!(!save(&mut store, &mut journal, "export report").done);
        assert!(store.list().is_empty());
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn keys_pressed_between_control_steps_are_saved_and_replayed_in_order() {
        let mut desk = desk(&[]);
        let mut store = FileSkills::open(temp_file("tray-pressed")).unwrap();
        let mut journal = Journal::default();
        run_instructions(&mut desk, &mut journal, &[("Text editor", typed("x"))]);
        journal.note_step(
            Some(notepad_view()),
            Executed::Press("Ctrl+S".into()),
            &StepOutcome::Completed(Verification::Verified),
            Impact::Routine,
            Instant::now(),
        );
        journal.note_step(
            Some(notepad_view()),
            Executed::Press("Ctrl+P".into()),
            &StepOutcome::Completed(Verification::Unknown),
            Impact::Routine,
            Instant::now(),
        );
        journal.note_step(
            Some(notepad_view()),
            Executed::Press("Ctrl+Q".into()),
            &StepOutcome::Skipped,
            Impact::Routine,
            Instant::now(),
        );
        run_instructions(&mut desk, &mut journal, &[("Save", Operation::Invoke)]);
        let reply = save(&mut store, &mut journal, "weekly note");
        assert!(reply.done, "{}", reply.message);
        assert!(
            reply
                .message
                .starts_with("Saved \"weekly note\" (3 steps)."),
            "{}",
            reply.message
        );
        assert!(
            reply
                .message
                .contains("Left out 1 step: press Ctrl+P: its effect was not confirmed."),
            "{}",
            reply.message
        );
        let steps = &store.task("weekly note").unwrap().steps;
        assert!(
            matches!(&steps[0], TaskStep::Control { .. })
                && matches!(&steps[1], TaskStep::Press { chord, .. } if chord == "Ctrl+S")
                && matches!(&steps[2], TaskStep::Control { .. }),
            "{steps:?}"
        );
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn an_app_opened_with_no_window_in_front_is_saved_and_reopens_that_app() {
        let mut store = FileSkills::open(temp_file("tray-open-from-nothing")).unwrap();
        let mut journal = Journal::default();
        journal.note_step(
            None,
            Executed::Open {
                app: AppRef::Name("Notepad".into()),
                window: Some(notepad_view()),
            },
            &StepOutcome::Completed(Verification::Verified),
            Impact::Routine,
            Instant::now(),
        );
        let reply = save(&mut store, &mut journal, "notepad starter");
        assert!(reply.done, "{}", reply.message);
        assert_eq!(
            store.task("notepad starter").unwrap().steps,
            [TaskStep::Open {
                app: AppRef::Name("Notepad".into()),
                window: WindowMatch::process("notepad"),
                impact: Impact::Routine,
            }]
        );

        journal.note_step(
            None,
            Executed::Press("Ctrl+S".into()),
            &StepOutcome::Completed(Verification::Verified),
            Impact::Routine,
            Instant::now(),
        );
        assert!(
            journal.entries().is_empty(),
            "a key press with no window to go to is never saved"
        );
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn a_replay_that_cannot_find_a_moved_control_hands_the_rest_to_the_planner() {
        for moved in ["renamed", "doubled"] {
            let mut desk = desk(&[]);
            let store = saved_store(
                &format!("tray-handoff-{moved}"),
                &mut desk,
                &[
                    ("Text editor", typed("Monday notes")),
                    ("Save", Operation::Invoke),
                    ("Export", Operation::Invoke),
                ],
            );
            let task = store.task("weekly note").unwrap().clone();
            {
                let mut windows = desk.windows.borrow_mut();
                let elements = &mut windows.get_mut(&NOTEPAD).unwrap().elements;
                match moved {
                    "renamed" => elements
                        .iter_mut()
                        .filter(|(_, name)| name == "Export")
                        .for_each(|(_, name)| *name = "Export as".into()),
                    _ => elements.push((Role::Button, "Export".into())),
                }
            }
            let result = replay(
                &task,
                &mut desk,
                &mut Person::default(),
                &FixedPolicy,
                TIMEOUT,
            );
            assert!(
                matches!(result.outcome, ReplayOutcome::Stopped(ref stop) if stop.step == 2),
                "{moved}: {:?}",
                result.outcome
            );
            assert_eq!(
                *desk.log.borrow(),
                ["SetValue(\"Monday notes\") Text editor", "Invoke Save"],
                "{moved}: nothing was sent for the step"
            );
            let rest = result.rest.expect(moved);
            assert_eq!(
                rest.floor,
                Impact::Routine,
                "{moved}: nothing risky is left"
            );
            assert_eq!(
                Some(rest.instruction.as_str()),
                Some(
                    "Finish the saved task \"weekly note\". Its steps: 1. type \"Monday notes\" into field \"Text editor\"; 2. press button \"Save\"; 3. press button \"Export\". 2 of 3 steps done; do not repeat them. Step 3 no longer matches the screen."
                ),
                "{moved}"
            );
            std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
        }
    }

    #[test]
    fn the_planner_gets_a_pending_link_or_draft_exactly_while_the_log_stays_masked() {
        let link = "https://example.test/search?q=SyntheticQuery";
        let draft = "mailto:review@example.test?body=SyntheticDraftBody";
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-handoff-operands",
            &mut desk,
            &[("Save", Operation::Invoke)],
        );
        let mut task = store.task("weekly note").unwrap().clone();
        for target in [link, draft] {
            task.steps.push(TaskStep::Open {
                app: AppRef::Shell {
                    target: target.into(),
                    program: None,
                },
                window: WindowMatch::default(),
                impact: Impact::Routine,
            });
        }
        desk.windows
            .borrow_mut()
            .get_mut(&NOTEPAD)
            .unwrap()
            .elements
            .iter_mut()
            .filter(|(_, name)| name == "Save")
            .for_each(|(_, name)| *name = "Save as".into());
        let result = replay(
            &task,
            &mut desk,
            &mut Person::default(),
            &FixedPolicy,
            TIMEOUT,
        );
        let rest = result.rest.expect("handed over");
        assert!(
            rest.instruction.contains(&format!("open {link}"))
                && rest.instruction.contains(&format!("open {draft}")),
            "{}",
            rest.instruction
        );
        for step in &task.steps[1..] {
            let shown = step.to_string();
            assert!(
                shown.contains("hidden]") && !shown.contains("Synthetic"),
                "{shown}"
            );
        }
        assert!(
            !result.reply.message.contains("Synthetic"),
            "{}",
            result.reply.message
        );
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    /// Replays "weekly note" (type into the editor, press Save) with `targets` opened
    /// after it, once Save has moved, and returns what was handed to the planner and
    /// the reply.
    fn handed_over_with(name: &str, targets: &[String]) -> (Option<String>, String) {
        let mut desk = desk(&[]);
        let store = saved_store(
            name,
            &mut desk,
            &[
                ("Text editor", typed("Monday notes")),
                ("Save", Operation::Invoke),
            ],
        );
        let mut task = store.task("weekly note").unwrap().clone();
        for target in targets {
            task.steps.push(TaskStep::Open {
                app: AppRef::Shell {
                    target: target.clone(),
                    program: None,
                },
                window: WindowMatch::default(),
                impact: Impact::Routine,
            });
        }
        task.steps.push(TaskStep::Open {
            app: AppRef::Name("notepad".into()),
            window: WindowMatch::process("notepad"),
            impact: Impact::Routine,
        });
        desk.windows
            .borrow_mut()
            .get_mut(&NOTEPAD)
            .unwrap()
            .elements
            .iter_mut()
            .filter(|(_, name)| name == "Save")
            .for_each(|(_, name)| *name = "Save as".into());
        let result = replay(
            &task,
            &mut desk,
            &mut Person::default(),
            &FixedPolicy,
            TIMEOUT,
        );
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
        (
            result.rest.map(|rest| rest.instruction),
            result.reply.message,
        )
    }

    #[test]
    fn a_long_handoff_keeps_its_progress_its_mismatch_and_every_step_left() {
        let long = format!(
            "https://example.test/documents/{}",
            "quarterly-report-".repeat(12)
        );
        let draft = "mailto:review@example.test?subject=Q4&body=Please%20review".to_owned();
        let short: Vec<String> = (1..=5)
            .map(|n| format!("https://example.test/reports/2026/q{n}/summary-final"))
            .collect();
        for targets in [vec![long, draft], short] {
            let (instruction, reply) = handed_over_with("tray-handoff-long", &targets);
            let instruction = instruction.unwrap_or_else(|| panic!("handed over: {reply}"));
            assert!(
                instruction.chars().count() <= howlpc::planner::prompt::INSTRUCTION_CHARS,
                "the prompt keeps it whole: {} characters",
                instruction.chars().count()
            );
            for kept in [
                "Step 2 no longer matches the screen",
                "1 of",
                "do not repeat them",
                "press button \"Save\"",
                "open notepad",
            ] {
                assert!(instruction.contains(kept), "{kept}: {instruction}");
            }
            for target in &targets {
                assert!(
                    instruction.contains(&format!("open {target}")),
                    "{target}: {instruction}"
                );
            }
        }
    }

    #[test]
    fn a_handoff_too_long_for_the_planner_stops_and_says_why() {
        let huge = format!("https://example.test/{}", "x".repeat(600));
        let (instruction, reply) = handed_over_with("tray-handoff-huge", &[huge]);
        assert_eq!(instruction, None, "nothing goes on with part of the plan");
        assert!(reply.contains("too long to hand to the planner"), "{reply}");
    }

    #[test]
    fn a_risky_step_left_to_the_planner_carries_its_recorded_class() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-handoff-risky",
            &mut desk,
            &[
                ("Save", Operation::Invoke),
                ("Delete draft", Operation::Invoke),
                ("Export", Operation::Invoke),
            ],
        );
        let task = store.task("weekly note").unwrap().clone();
        desk.windows
            .borrow_mut()
            .get_mut(&NOTEPAD)
            .unwrap()
            .elements
            .iter_mut()
            .filter(|(_, name)| name == "Delete draft")
            .for_each(|(_, name)| *name = "Go".into());
        let result = replay(
            &task,
            &mut desk,
            &mut Person::default(),
            &FixedPolicy,
            TIMEOUT,
        );
        assert_eq!(result.rest.expect("handed over").floor, Impact::Delete);
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn a_replay_that_sent_input_was_declined_or_stopped_is_never_handed_over() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-no-handoff",
            &mut desk,
            &[
                ("Save", Operation::Invoke),
                ("Delete draft", Operation::Invoke),
            ],
        );
        let task = store.task("weekly note").unwrap().clone();

        let declined = replay(
            &task,
            &mut desk,
            &mut Person::default(),
            &FixedPolicy,
            TIMEOUT,
        );
        assert!(matches!(declined.outcome, ReplayOutcome::Stopped(_)));
        assert_eq!(declined.rest, None, "a no is never routed around");

        let mut person = Person {
            stop_at: Some(1),
            ..Person::default()
        };
        let stopped = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
        assert!(matches!(stopped.outcome, ReplayOutcome::Stopped(_)));
        assert_eq!(stopped.rest, None);

        desk.windows
            .borrow_mut()
            .get_mut(&NOTEPAD)
            .unwrap()
            .silent
            .push("Save".into());
        let unconfirmed = replay(
            &task,
            &mut desk,
            &mut Person::default(),
            &FixedPolicy,
            TIMEOUT,
        );
        assert!(matches!(unconfirmed.outcome, ReplayOutcome::Stopped(ref stop) if stop.step == 0));
        assert_eq!(unconfirmed.rest, None, "input went out for the step");
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn a_long_pause_starts_a_new_task() {
        let mut desk = desk(&[]);
        let mut journal = Journal::default();
        run_instructions(&mut desk, &mut journal, &[("Save", Operation::Invoke)]);
        journal.begin(Instant::now() + Journal::GAP / 2);
        assert_eq!(journal.entries().len(), 1);
        journal.begin(Instant::now() + Journal::GAP * 2);
        assert!(journal.entries().is_empty());
    }

    #[test]
    fn replay_stops_at_the_first_unconfirmed_step_and_says_which() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-unverified",
            &mut desk,
            &[("Export", Operation::Invoke), ("Save", Operation::Invoke)],
        );
        let task = store.task("weekly note").unwrap().clone();
        desk.windows
            .borrow_mut()
            .get_mut(&NOTEPAD)
            .unwrap()
            .silent
            .push("Export".into());
        let mut person = Person::default();
        let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
        assert!(matches!(result.outcome, ReplayOutcome::Stopped(ref stop) if stop.step == 0));
        assert_eq!(
            result.reply.message,
            "\"weekly note\": Stopped at step 1 (press button \"Export\"): its effect could not be confirmed."
        );
        assert_eq!(result.reply.wolf, WolfState::Error);
        assert_eq!(*desk.log.borrow(), ["Invoke Export"]);
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn replay_stops_when_a_control_is_gone_and_runs_nothing_after_it() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-missing",
            &mut desk,
            &[("Save", Operation::Invoke), ("Export", Operation::Invoke)],
        );
        let task = store.task("weekly note").unwrap().clone();
        desk.windows
            .borrow_mut()
            .get_mut(&NOTEPAD)
            .unwrap()
            .elements
            .retain(|(_, name)| name != "Save");
        let result = replay(
            &task,
            &mut desk,
            &mut Person::default(),
            &FixedPolicy,
            TIMEOUT,
        );
        assert!(
            result
                .reply
                .message
                .contains("step 1 (press button \"Save\")"),
            "{}",
            result.reply.message
        );
        assert!(desk.log.borrow().is_empty());
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn a_risky_step_asks_once_on_every_replay_and_a_no_runs_nothing() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-risky",
            &mut desk,
            &[
                ("Save", Operation::Invoke),
                ("Delete draft", Operation::Invoke),
            ],
        );
        let task = store.task("weekly note").unwrap().clone();

        for _ in 0..2 {
            let mut person = Person {
                answers: VecDeque::from([true]),
                ..Person::default()
            };
            let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
            assert_eq!(
                result.outcome,
                ReplayOutcome::Completed,
                "{}",
                result.reply.message
            );
            assert_eq!(person.asked.len(), 1, "one question per replay");
            assert_eq!(person.asked[0].impact, Impact::Delete);
            assert_eq!(person.outlined, ["Save", "Delete draft"]);
            assert_eq!(
                desk.log.borrow_mut().drain(..).collect::<Vec<_>>(),
                ["Invoke Save", "Invoke Delete draft"]
            );
        }

        let mut person = Person::default();
        let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
        assert_eq!(person.asked.len(), 1);
        assert_eq!(result.reply.wolf, WolfState::NotConfirmed);
        assert!(
            result
                .reply
                .message
                .contains("step 2 (press button \"Delete draft\")"),
            "{}",
            result.reply.message
        );
        assert_eq!(*desk.log.borrow(), ["Invoke Save"]);
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn the_stop_key_during_an_outline_ends_the_replay_before_that_step_runs() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-stop",
            &mut desk,
            &[
                ("Text editor", typed("Monday notes")),
                ("Save", Operation::Invoke),
                ("Export", Operation::Invoke),
            ],
        );
        let task = store.task("weekly note").unwrap().clone();
        let mut person = Person {
            stop_at: Some(2),
            ..Person::default()
        };
        let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
        assert_eq!(result.reply.wolf, WolfState::Stopped);
        assert_eq!(
            result.reply.message,
            "\"weekly note\": Stopped at step 2 (press button \"Save\"): you stopped the replay."
        );
        assert_eq!(
            *desk.log.borrow(),
            ["SetValue(\"Monday notes\") Text editor"]
        );
        assert_eq!(person.outlined, ["Text editor", "Save"]);
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn replay_switches_back_to_the_saved_app_first() {
        let mut desk = desk(&[]);
        let store = saved_store("tray-switch", &mut desk, &[("Save", Operation::Invoke)]);
        let task = store.task("weekly note").unwrap().clone();
        let other = WindowInfo {
            window: WindowRef {
                handle: 0x20,
                process_id: 0x20,
                thread_id: 0x21,
            },
            title: "News - Chrome".into(),
            class: "Chrome_WidgetWin_1".into(),
            process: "chrome.exe".into(),
            owner: None,
        };
        desk.desktop.windows.insert(0, other);
        let mut person = Person::default();
        let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
        assert_eq!(
            result.outcome,
            ReplayOutcome::Completed,
            "{}",
            result.reply.message
        );
        let log = desk.log.borrow();
        assert!(log[0].starts_with("SwitchTo"), "{log:?}");
        assert_eq!(log[1], "Invoke Save");
        assert!(
            person
                .progress
                .iter()
                .any(|text| text.starts_with("Switching to"))
        );
        drop(log);
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    /// A person whose task is paused while the switch to its window is shown: the
    /// desktop's actions so far are noted at each preview, and `refuse` stops there.
    struct PausedAtSwitch {
        log: Log,
        refuse: bool,
        previews: Vec<(String, Vec<String>)>,
    }

    impl ReplayUi for PausedAtSwitch {
        fn stopped(&self) -> bool {
            false
        }

        fn progress(&mut self, _text: &str) {}

        fn outline(&mut self, _planned: &Planned<'_>) -> Proceed {
            Proceed::Act
        }

        fn announce_action(&mut self, text: &str) -> Proceed {
            self.previews.push((text.into(), self.log.borrow().clone()));
            (!self.refuse).into()
        }

        fn show_step(&mut self, _text: &str, _bounds: Option<Bounds>) -> bool {
            true
        }

        fn ask(&mut self, _request: &Confirmation) -> bool {
            false
        }
    }

    #[test]
    fn switching_to_the_tasks_window_is_previewed_and_held_like_opening_an_app() {
        let chrome = WindowInfo {
            window: WindowRef {
                handle: 0x20,
                process_id: 0x20,
                thread_id: 0x21,
            },
            title: "News - Chrome".into(),
            class: "Chrome_WidgetWin_1".into(),
            process: "chrome.exe".into(),
            owner: None,
        };
        for refuse in [true, false] {
            let mut desk = desk(&[]);
            let store = saved_store(
                "tray-switch-held",
                &mut desk,
                &[("Save", Operation::Invoke)],
            );
            let task = store.task("weekly note").unwrap().clone();
            desk.desktop.windows.insert(0, chrome.clone());
            desk.log.borrow_mut().clear();
            let mut person = PausedAtSwitch {
                log: desk.log.clone(),
                refuse,
                previews: Vec::new(),
            };
            let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
            assert_eq!(
                person.previews,
                [("Switching to Untitled - Notepad".to_owned(), Vec::new())],
                "the window is named, and nothing has switched while the preview waits"
            );
            let log = desk.log.borrow().clone();
            if refuse {
                assert!(
                    log.is_empty(),
                    "a refused preview switches nothing: {log:?}"
                );
                assert_eq!(result.reply.wolf, WolfState::Stopped);
                assert_ne!(result.outcome, ReplayOutcome::Completed);
            } else {
                assert!(log[0].starts_with("SwitchTo"), "{log:?}");
                assert_eq!(log[1], "Invoke Save");
                assert_eq!(result.outcome, ReplayOutcome::Completed);
            }
            std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
        }
    }

    #[test]
    fn text_typed_into_a_password_field_never_reaches_the_file() {
        let secret = "hunter2-secret";
        let mut desk = desk(&[]);
        let mut store = FileSkills::open(temp_file("tray-password")).unwrap();
        let path = store.path().to_owned();
        let mut journal = Journal::default();
        run_instructions(
            &mut desk,
            &mut journal,
            &[("Password", typed(secret)), ("Save", Operation::Invoke)],
        );
        let reply = save(&mut store, &mut journal, "log in");
        assert!(reply.done, "{}", reply.message);
        assert!(
            reply.message.contains("may be a password field"),
            "{}",
            reply.message
        );
        assert!(!reply.message.contains(secret));
        let file = std::fs::read_to_string(&path).unwrap();
        assert!(!file.contains(secret), "{file}");
        assert_eq!(store.task("log in").unwrap().steps.len(), 1);

        run_instructions(&mut desk, &mut journal, &[("Password", typed(secret))]);
        let only_secret = save(&mut store, &mut journal, "just the password");
        assert!(!only_secret.done);
        assert!(only_secret.message.contains("may be a password field"));
        assert!(!std::fs::read_to_string(&path).unwrap().contains(secret));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_field_that_cannot_be_shown_safe_keeps_its_text_out_of_the_journal() {
        let mut desk = desk(&[]);
        let mut scope = desk.attach(&notepad_info()).unwrap();
        let snapshot = scope.snapshot();
        let report = InstructionLoop {
            scope: &mut *scope,
            safety: &FixedPolicy,
            verifier: &mut EventVerifier,
            operator: &mut Approving,
            settings: Settings {
                route: Route::ForegroundAllowed,
                confirm_live: false,
                timeout: TIMEOUT,
            },
        }
        .run_on(
            snapshot.clone(),
            Step::new(|_: &Snapshot| {
                Resolved::Proposal(Proposal {
                    action: Action {
                        target: snapshot.elements[0].reference,
                        operation: typed("token 1234"),
                    },
                    impact: Impact::Routine,
                })
            }),
        );
        let mut journal = Journal::default();
        let window = WindowView {
            title: "Untitled - Notepad".into(),
            class: "Notepad".into(),
            process: "notepad.exe".into(),
        };
        journal.note(
            window.clone(),
            &report,
            snapshot.clone(),
            None,
            Instant::now(),
        );
        assert!(journal.entries().is_empty());
        journal.note(window, &report, snapshot, Some(false), Instant::now());
        assert_eq!(journal.entries().len(), 1);
    }

    #[test]
    fn a_name_that_reads_as_an_instruction_or_a_button_word_is_refused() {
        let mut desk = desk(&[]);
        let mut store = FileSkills::open(temp_file("tray-names")).unwrap();
        for name in [
            "send",
            "Save",
            "ok",
            "click Save",
            "Delete draft",
            "run report",
        ] {
            let mut journal = Journal::default();
            run_instructions(&mut desk, &mut journal, &[("Save", Operation::Invoke)]);
            let reply = save(&mut store, &mut journal, name);
            assert!(!reply.done, "{name}: {}", reply.message);
            assert!(
                reply.message.contains("two or more words"),
                "{}",
                reply.message
            );
        }
        assert!(store.list().is_empty());

        let saved =
            |name: &str| ["save", "ok", "click save"].contains(&name.to_lowercase().as_str());
        for instruction in ["save", "Save.", "OK", "click save"] {
            assert_eq!(parse_command(instruction, saved), None, "{instruction}");
        }
        assert_eq!(
            parse_command("run click save", saved),
            Some(SkillCommand::Replay("click save".into()))
        );
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn a_name_the_resolvers_read_as_an_instruction_is_refused_and_says_why() {
        let mut desk = desk(&[]);
        let mut store = FileSkills::open(temp_file("tray-resolver-names")).unwrap();
        let mut save_as = |name: &str| {
            let mut journal = Journal::default();
            run_instructions(&mut desk, &mut journal, &[("Save", Operation::Invoke)]);
            save(&mut store, &mut journal, name)
        };
        for name in [
            "please click Save",
            "can you click Save",
            "hey Howl, press Save",
            "invoke Save",
            "input hello into Notes",
            "where is Save",
            "point to Save",
            "where can I find Save",
            "right-click Notes",
            "double-click Notes",
            "drag Notes to Save",
            "start Notepad",
            "launch Notepad",
            "google weather",
            "look up weather",
            "saved tasks",
            "please click +",
            "right-click +",
            "drag \"+\" to Save",
            "drag '+' to Save",
        ] {
            let reply = save_as(name);
            assert!(!reply.done, "{name}: {}", reply.message);
            assert_eq!(
                reply.message,
                format!(
                    "Nothing saved: use two or more words that are not an instruction, as \"{name}\" is one."
                )
            );
        }
        for name in ["morning report", "weekly expenses"] {
            let reply = save_as(name);
            assert!(reply.done, "{name}: {}", reply.message);
        }
        let saved = |name: &str| is_saved(&store, name);
        for name in ["morning report", "Weekly Expenses"] {
            assert_eq!(
                parse_command(name, saved),
                Some(SkillCommand::Replay(name.into()))
            );
        }
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    /// The guard asks the resolvers rather than keeping their words: every phrase that
    /// the guide parser, the gesture parser or the grammar (typed or spoken) acts on in
    /// a window is refused as a name, whatever its words.
    #[test]
    fn no_phrase_the_resolvers_act_on_can_be_a_saved_name() {
        use howlpc::commands::{
            Grammar, contract::CommandResolver, gestures, guide, speech::SpeechResolver, vocabulary,
        };
        use howlpc::skills::session::name_problem;

        let controls = ["Save", "Notes", "File menu", "Notepad"];
        let window = Snapshot {
            version: 1,
            quality: TreeQuality::Usable,
            elements: [
                (Role::Button, "Save"),
                (Role::Edit, "Notes"),
                (Role::Button, "File menu"),
                (Role::Other, "Notepad"),
                (Role::Edit, "Search"),
            ]
            .into_iter()
            .zip(1..)
            .map(|((role, name), id)| Element {
                reference: ElementRef { snapshot: 1, id },
                role,
                name: name.into(),
            })
            .collect(),
        };
        let acts = |phrase: &str| {
            guide::parse(phrase).is_some()
                || gestures::resolve_gesture(phrase, &window)
                    != gestures::GestureResolution::Unmatched
                || Grammar.resolve(phrase, &window)
                    != howlpc::commands::contract::Resolution::Unmatched
                || SpeechResolver::default().resolve(phrase, &window)
                    != howlpc::commands::contract::Resolution::Unmatched
        };
        let words = vocabulary(&window);
        let mut phrases = Vec::new();
        for first in &words {
            for control in controls {
                phrases.push(format!("{first} {control}"));
                for second in &words {
                    phrases.push(format!("{first} {second} {control}"));
                }
            }
        }
        for first in ["drag", "move", "please drag"] {
            for (from, to) in [("Notes", "Save"), ("Save", "Notepad")] {
                for between in ["to", "onto", "over"] {
                    phrases.push(format!("{first} {from} {between} {to}"));
                }
            }
        }
        let mut acted = 0;
        for phrase in &phrases {
            if acts(phrase) {
                acted += 1;
                assert!(
                    name_problem(phrase).is_some(),
                    "\"{phrase}\" could be saved"
                );
            }
        }
        assert!(acted > 1000, "only {acted} phrases acted");
    }

    #[test]
    fn a_refused_name_says_what_to_do_before_why() {
        let mut store = FileSkills::open(temp_file("tray-refusal")).unwrap();
        let mut refusal = |name: &str| {
            let mut journal = Journal::default();
            let reply = save(&mut store, &mut journal, name);
            assert!(!reply.done, "{name}: {}", reply.message);
            assert_eq!(reply.wolf, WolfState::Error);
            reply.message
        };
        assert_eq!(
            refusal("test"),
            "Nothing saved: use two or more words, as \"test\" could be a button's name."
        );
        assert_eq!(
            refusal("remember the milk"),
            "Nothing saved: use two or more words, not starting with \"remember\" (an instruction)."
        );
        let long = refusal("Supercalifragilisticexpialidocious");
        assert!(
            long.starts_with("Nothing saved: use two or more words,"),
            "{long}"
        );
        assert!(store.list().is_empty());
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn the_stop_key_before_a_risky_step_reports_stopped_without_asking() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-stop-risky",
            &mut desk,
            &[
                ("Save", Operation::Invoke),
                ("Delete draft", Operation::Invoke),
            ],
        );
        let task = store.task("weekly note").unwrap().clone();
        let mut person = Person::default();
        desk.stop_on_action = Some(person.stop.clone());
        let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
        assert!(person.asked.is_empty());
        assert_eq!(result.reply.wolf, WolfState::Stopped);
        assert_eq!(
            result.reply.message,
            "\"weekly note\": Stopped at step 2 (press button \"Delete draft\"): you stopped the replay."
        );
        assert_eq!(*desk.log.borrow(), ["Invoke Save"]);
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn the_stop_key_while_a_step_question_is_open_ends_the_replay_as_stopped() {
        let mut desk = desk(&[]);
        let store = saved_store(
            "tray-stop-asked",
            &mut desk,
            &[
                ("Save", Operation::Invoke),
                ("Delete draft", Operation::Invoke),
            ],
        );
        let task = store.task("weekly note").unwrap().clone();
        // Stop closes the box as a no; an OK that still gets through is no as well.
        for answer in [false, true] {
            desk.log.borrow_mut().clear();
            let mut person = Person {
                answers: VecDeque::from([answer]),
                stop_when_asked: true,
                ..Person::default()
            };
            let result = replay(&task, &mut desk, &mut person, &FixedPolicy, TIMEOUT);
            assert_eq!(person.asked.len(), 1);
            assert_eq!(result.reply.wolf, WolfState::Stopped);
            assert_eq!(
                result.reply.message,
                "\"weekly note\": Stopped at step 2 (press button \"Delete draft\"): you stopped the replay."
            );
            assert_eq!(*desk.log.borrow(), ["Invoke Save"], "the step never ran");
        }
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }

    #[test]
    fn only_a_fully_read_text_control_shows_a_field_is_not_a_password_field() {
        let reading = |name: Option<&str>, takes_text: Option<bool>, is_password: Option<bool>| {
            FieldReading {
                name: name.map(str::to_owned),
                takes_text,
                is_password,
            }
        };
        let label = reading(Some("Password"), Some(false), Some(false));
        let edit = |is_password| reading(Some("Password"), Some(true), is_password);
        assert_eq!(password_evidence("Password", [label.clone()]), None);
        assert_eq!(
            password_evidence("Password", [label.clone(), edit(None)]),
            None
        );
        assert_eq!(
            password_evidence(
                "Password",
                [label.clone(), reading(None, Some(true), Some(false))]
            ),
            None
        );
        assert_eq!(
            password_evidence("Password", [reading(Some("Password"), None, Some(false))]),
            None
        );
        assert_eq!(
            password_evidence("Password", [label.clone(), edit(Some(true))]),
            Some(true)
        );
        assert_eq!(
            password_evidence("Password", [label, edit(Some(false))]),
            Some(false)
        );
    }

    #[test]
    fn replay_waits_as_long_as_a_live_instruction_for_a_slow_effect() {
        let mut desk = desk(&[]);
        let store = saved_store("tray-slow", &mut desk, &[("Save", Operation::Invoke)]);
        let task = store.task("weekly note").unwrap().clone();
        desk.windows.borrow_mut().get_mut(&NOTEPAD).unwrap().delay = Duration::from_millis(1_200);
        let result = replay(
            &task,
            &mut desk,
            &mut Person::default(),
            &FixedPolicy,
            REPLAY_TIMEOUT,
        );
        assert_eq!(
            result.outcome,
            ReplayOutcome::Completed,
            "{}",
            result.reply.message
        );
        assert_eq!(*desk.log.borrow(), ["Invoke Save"]);
        std::fs::remove_dir_all(store.path().parent().unwrap()).unwrap();
    }
}

#[test]
fn a_saved_start_menu_open_keeps_its_route_and_class_and_says_why_it_cannot_open() {
    let paint = AppRef::Shell {
        target: r"shell:AppsFolder\Microsoft.Paint_8wekyb3d8bbwe!App".into(),
        program: None,
    };
    let task = Task {
        name: "draw".into(),
        home: None,
        steps: vec![TaskStep::Open {
            app: paint,
            window: WindowMatch::process("mspaint"),
            impact: Impact::Install,
        }],
    };
    let tasks = vec![task.clone()];
    assert_eq!(decode_tasks(&encode_tasks(&tasks)), Ok(tasks));

    let mut desktop = Desktop::new(vec![browser()]);
    let outcome = replay_task(&task, &[], &mut desktop, TIMEOUT);
    assert_eq!(desktop.asked.len(), 1, "a saved installer asks again");
    assert_eq!(desktop.asked[0].impact, Impact::Install);
    assert_eq!(
        desktop.desktop,
        [DesktopOperation::Open(AppRef::Shell {
            target: r"shell:AppsFolder\Microsoft.Paint_8wekyb3d8bbwe!App".into(),
            program: Some("mspaint".into()),
        })]
    );
    let said = outcome.to_string();
    assert!(
        said.contains("Stopped at step 1") && said.contains("not installed"),
        "{said}"
    );
}

#[test]
fn a_saved_start_menu_open_finds_its_window_by_the_program_the_recording_saw() {
    use howlpc::actions::desktop::{AppSpec, WindowInfo, WindowRef, attribute_opened};
    let task = Task {
        name: "write".into(),
        home: None,
        steps: vec![TaskStep::Open {
            app: AppRef::Shell {
                target: r"shell:AppsFolder\Microsoft.Office.WINWORD.EXE.15".into(),
                program: None,
            },
            window: WindowMatch::process("winword"),
            impact: Impact::Routine,
        }],
    };
    let mut desktop = Desktop::new(vec![browser()]);
    replay_task(&task, &[], &mut desktop, TIMEOUT);
    let [DesktopOperation::Open(app)] = desktop.desktop.as_slice() else {
        panic!("{:?}", desktop.desktop);
    };
    let AppSpec::Shell { window, .. } = howlpc::skills::session::open_spec(app) else {
        panic!("{app:?}");
    };
    let word = WindowInfo {
        window: WindowRef {
            handle: 7,
            process_id: 70,
            thread_id: 71,
        },
        title: "Document1 - Word".into(),
        class: "OpusApp".into(),
        process: "WINWORD.EXE".into(),
        owner: None,
    };
    assert!(
        attribute_opened(&[], std::slice::from_ref(&word), 0, &window, &|_| None).is_some(),
        "with no process handle or app id, Word's window is still found: {window:?}"
    );
}
