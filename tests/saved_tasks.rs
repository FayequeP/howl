use std::{path::PathBuf, time::Duration};
use zipline::{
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
            DesktopOperation::Open(AppRef::Path(_)) => return Err("not installed".into()),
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
    let dir = std::env::temp_dir().join(format!("zipline-tasks-{}-{name}", std::process::id()));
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
    assert!(saved.starts_with("zipline-skills 2\n"));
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
    let text = "zipline-skills 2\n\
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
        assert_eq!(desktop.asked[0].description, "press button \"Send\"");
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
    assert!(decode_tasks("zipline-skills 3\n").is_err());
    assert!(decode_tasks("zipline-skills 2\ncheck\tbutton\tSave").is_err());
    assert!(decode_tasks("zipline-skills 2\ntask\tx\npress\tmaybe\tCtrl+S").is_err());
    assert!(
        decode_tasks("zipline-skills 2\ntask\tx\ncontrol\troutine\tedit\tA\tset\t{open").is_err()
    );
}

#[test]
fn an_old_format_skills_file_loads_replays_and_can_be_listed_renamed_and_deleted() {
    let path = temp_file("legacy");
    std::fs::write(
        &path,
        "zipline-skills 1\nskill\tfill_form\nparam\tedit\tFile name\tname\nact\tbutton\tSave\tinvoke\ncheck\tbutton\tOK\n",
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
            .starts_with("zipline-skills 1\n")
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
            .starts_with("zipline-skills 2\n")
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
        "zipline-skills 1\nskill\tclear\nact\tbutton\tYes\tinvoke\n",
        "zipline-skills 2\ntask\tclear\ncontrol\troutine\tbutton\tYes\tinvoke\n",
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
        ("main.rs - zipline - Visual Studio Code", "Code.exe"),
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
            "zipline-skills 1\nskill\tfill\nparam\tedit\tName\tfile{part}\n",
            "fill",
        ),
        (
            "zipline-skills 1\nskill\tblank\nparam\tedit\tName\t\n",
            "blank",
        ),
        (
            "zipline-skills 1\nskill\tsave\nact\tbutton\tSave\tinvoke\n",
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
