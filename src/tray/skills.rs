//! Saved tasks in the tray: "remember this as <name>", "what have I saved", "<name>" or
//! "run <name>", "forget <name>", and the tray menu's Saved tasks list. Saved tasks live
//! per user in %LOCALAPPDATA%\HowlPC\skills.txt. Replay runs each step through the
//! shared instruction loop with the one-second outline and the double-Esc stop, and a
//! risky step asks every time; no approval is ever stored. In preview, a replay first
//! shows every step in turn with nothing run, then each step waits for Go, Skip or Stop.

use crate::{
    activity_log::{ActivityLog, Entry, Typed},
    planner::{PlanTask, finish_replay},
    reply_speech,
    safety_controls::{
        CONFIRM_TIMEOUT, StopCheck,
        native::confirm_yes_no,
        question::{Kind, Question},
    },
    shell::{NAME_LIMIT, Presenter, Preview, brief, intent},
    skills_confirm::{ask_delete_through, ask_through},
    voice::{Finished, UpdateKind},
};
use howlpc::{
    actions::{
        NativeDesktop,
        desktop::{DesktopAction, DesktopError, DesktopExecutor, DesktopReport, WindowInfo},
    },
    app::driver::window::WindowScope,
    core::contract::{Planned, Proceed, Report, Scope, StepOutcome},
    overlay::contract::WolfState,
    safety::{
        FixedPolicy, contract::Impact, secret_field::touches_value, windows::is_password_field,
    },
    skills::{
        FileSkills, TaskStore,
        record::Executed,
        replay::Confirmation,
        session::{
            self, FieldReading, Journal, REPLAY_TIMEOUT, ReplayDesktop, ReplayEvent, ReplayUi,
            SkillCommand, SkillReply, parse_command, password_evidence,
        },
        task::WindowView,
    },
    uia::contract::Bounds,
    verification::contract::Verification,
};
use std::{
    env, fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        },
        UI::Accessibility::{
            CUIAutomation8, IUIAutomation, TreeScope_Subtree, UIA_ComboBoxControlTypeId,
            UIA_DocumentControlTypeId, UIA_EditControlTypeId,
        },
        UI::WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, HMENU, MF_GRAYED, MF_POPUP, MF_STRING,
        },
    },
    core::{PCWSTR, w},
};

/// How long a preview shows each step of a saved task before the next.
const STEP_SHOWN: Duration = Duration::from_secs(2);
const STOP_POLL: Duration = Duration::from_millis(15);

/// The first menu id of the Saved tasks submenu: each task takes two ids, Run and Delete.
pub(super) const MENU_FIRST: usize = 0x4000;
const MENU_LIMIT: usize = 200;

fn store_path() -> Option<PathBuf> {
    env::var_os("LOCALAPPDATA").map(|root| PathBuf::from(root).join("HowlPC").join("skills.txt"))
}

fn open_store() -> Result<FileSkills, String> {
    let path = store_path().ok_or("The local settings folder is unavailable.")?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Could not open saved tasks: {error}."))?;
    }
    FileSkills::open(&path).map_err(|error| format!("Could not open saved tasks: {error}."))
}

/// Names of the saved tasks, sorted, for the tray menu.
pub(super) fn saved_names() -> Vec<String> {
    open_store()
        .map(|store| store.list().iter().map(|task| task.name.clone()).collect())
        .unwrap_or_default()
}

/// Add the Saved tasks submenu: each task with Run and Delete. Returns the names in
/// menu order, to read the chosen id back with [`menu_choice`].
pub(super) unsafe fn append_menu(menu: HMENU) -> windows::core::Result<Vec<String>> {
    unsafe {
        let names: Vec<String> = saved_names().into_iter().take(MENU_LIMIT).collect();
        let saved = CreatePopupMenu()?;
        if names.is_empty() {
            AppendMenuW(saved, MF_STRING | MF_GRAYED, 0, w!("No saved tasks yet"))?;
        }
        for (index, name) in names.iter().enumerate() {
            let item = CreatePopupMenu()?;
            let run = MENU_FIRST + index * 2;
            AppendMenuW(item, MF_STRING, run, w!("Run"))?;
            AppendMenuW(item, MF_STRING, run + 1, w!("Delete..."))?;
            let label = wide(&brief(name, 40).replace('&', "&&"));
            AppendMenuW(saved, MF_POPUP, item.0 as usize, PCWSTR(label.as_ptr()))?;
        }
        AppendMenuW(menu, MF_POPUP, saved.0 as usize, w!("Saved tasks"))?;
        Ok(names)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MenuChoice {
    Run(String),
    Delete(String),
}

/// The Saved tasks entry a menu id stands for.
pub(super) fn menu_choice(id: usize, names: &[String]) -> Option<MenuChoice> {
    let offset = id.checked_sub(MENU_FIRST)?;
    let name = names.get(offset / 2)?.clone();
    Some(if offset % 2 == 0 {
        MenuChoice::Run(name)
    } else {
        MenuChoice::Delete(name)
    })
}

/// Say the delete question aloud, ask it, then delete a saved task if the answer is
/// yes. `say` gets the fixed sentence; the answer is the box's, never speech. The box
/// runs on the tray's own thread, so it takes the stop check itself: Esc twice while
/// it is open closes it as No.
pub(super) fn delete_asking(
    owner: Option<HWND>,
    name: &str,
    hint: Option<&str>,
    say: &dyn Fn(&'static str),
    stop: &StopCheck,
) -> SkillReply {
    delete_asking_with(name, say, &|question| unsafe {
        let mut shown = Question::titled(Kind::Delete, question);
        if let Some(hint) = hint {
            shown.add_hint(hint);
        }
        confirm_yes_no(owner.unwrap_or_default(), &shown, CONFIRM_TIMEOUT, stop)
    })
}

fn delete_asking_with(
    name: &str,
    say: &dyn Fn(&'static str),
    ask: &dyn Fn(&str) -> bool,
) -> SkillReply {
    say(reply_speech::DELETE_SAVED);
    let question = format!("Delete the saved task \"{name}\"? This cannot be undone.");
    if !ask(&question) {
        return SkillReply {
            message: format!("Kept \"{name}\"."),
            wolf: WolfState::NotConfirmed,
            done: false,
        };
    }
    match open_store() {
        Ok(mut store) => session::delete(&mut store, name),
        Err(message) => SkillReply {
            message,
            wolf: WolfState::Error,
            done: false,
        },
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// What a replay says when it ends: a step that was not approved is a stop, not the
/// "Kept it" of declining to delete a saved task.
fn replay_finished(reply: SkillReply) -> Finished {
    let speech = reply_speech::replay_reply(&reply);
    let mut done = finished(reply);
    done.speech = Some(speech);
    done
}

pub(super) fn finished(reply: SkillReply) -> Finished {
    let speech = Some(reply_speech::saved_reply(&reply));
    Finished {
        outcome: Some(if reply.done {
            StepOutcome::Completed(Verification::Verified)
        } else {
            StepOutcome::Stopped
        }),
        detail: reply.message,
        pill: None,
        run: None,
        speech,
        clarification: None,
        confirmation: None,
        bounds: None,
        target: None,
        voice_unavailable: false,
        wolf: Some(reply.wolf),
        question: false,
        executed_any: false,
        tour: None,
        preview: false,
    }
}

/// What a saved-task command finished with.
pub(super) struct Ran {
    pub finished: Finished,
    /// For a replay that stopped at a step it could no longer find, and sent nothing for
    /// it: the task the planner finishes it with.
    pub rest: Option<PlanTask>,
}

impl From<Finished> for Ran {
    fn from(finished: Finished) -> Self {
        Self {
            finished,
            rest: None,
        }
    }
}

/// Run `text` as a saved-task command when it is one. Runs on the worker thread.
pub(super) fn handle(
    text: &str,
    preview: bool,
    journal: &mut Journal,
    presenter: &mut dyn Presenter,
    log: &ActivityLog,
    post: &dyn Fn(UpdateKind),
    stopped: &dyn Fn() -> bool,
) -> Option<Ran> {
    let mut store = match open_store() {
        Ok(store) => store,
        Err(message) => {
            return parse_command(text, |_| false).map(|_| {
                finished(SkillReply {
                    message,
                    wolf: WolfState::Error,
                    done: false,
                })
                .into()
            });
        }
    };
    let command = parse_command(text, |name| session::is_saved(&store, name))?;
    Some(Ran::from(finished(match command {
        SkillCommand::Save(name) => session::save(&mut store, journal, &name),
        SkillCommand::List => session::list(&store),
        SkillCommand::Delete(name) => match store.task(&name) {
            Some(task) => delete_asking_with(
                &task.name.clone(),
                &|text| post(UpdateKind::Speech(text)),
                &|question| {
                    ask_delete_through(question, &|question| post(UpdateKind::Delete(question)))
                },
            ),
            None => SkillReply {
                message: format!("No saved task is called \"{name}\"."),
                wolf: WolfState::Error,
                done: false,
            },
        },
        SkillCommand::Replay(name) => {
            return Some(replay(
                &store, &name, preview, journal, presenter, log, post, stopped,
            ));
        }
    })))
}

/// Replay the saved task chosen in the tray menu. Runs on the worker thread.
pub(super) fn replay_by_name(
    name: &str,
    preview: bool,
    journal: &mut Journal,
    presenter: &mut dyn Presenter,
    log: &ActivityLog,
    post: &dyn Fn(UpdateKind),
    stopped: &dyn Fn() -> bool,
) -> Ran {
    match open_store() {
        Ok(store) => replay(
            &store, name, preview, journal, presenter, log, post, stopped,
        ),
        Err(message) => finished(SkillReply {
            message,
            wolf: WolfState::Error,
            done: false,
        })
        .into(),
    }
}

/// Replay one saved task by name, after showing every step first when `preview` is
/// set. Runs on the worker thread. A replay that stopped at a step it could no longer
/// find comes back with the rest for the planner.
#[allow(clippy::too_many_arguments)]
fn replay(
    store: &dyn TaskStore,
    name: &str,
    preview: bool,
    journal: &mut Journal,
    presenter: &mut dyn Presenter,
    log: &ActivityLog,
    post: &dyn Fn(UpdateKind),
    stopped: &dyn Fn() -> bool,
) -> Ran {
    let Some(task) = store.task(name).cloned() else {
        return finished(SkillReply {
            message: format!("No saved task is called \"{name}\"."),
            wolf: WolfState::Error,
            done: false,
        })
        .into();
    };
    if let Some(reply) = session::needs_saving_again_reply(store, &task.name) {
        return finished(reply).into();
    }
    journal.clear();
    let mut desktop = NativeReplay(NativeDesktop::new());
    let mut ui = TrayReplay {
        task: &task.name,
        presenter,
        log,
        post,
        stopped,
        typed: Typed::default(),
    };
    if preview {
        let previewed = session::preview(&task, &mut desktop, &mut ui);
        if previewed.ended {
            return replay_finished(previewed.reply).into();
        }
    }
    let result = session::replay(&task, &mut desktop, &mut ui, &FixedPolicy, REPLAY_TIMEOUT);
    let rest = result
        .rest
        .map(|rest| finish_replay(&rest, ui.typed, &result.reply.message));
    Ran {
        finished: replay_finished(result.reply),
        rest,
    }
}

/// The live desktop: Win32 window actions and a UI Automation scope per window.
struct NativeReplay(NativeDesktop);

impl ReplayDesktop for NativeReplay {
    fn windows(&mut self) -> Vec<WindowInfo> {
        self.0.windows().unwrap_or_default()
    }

    fn execute(&mut self, action: &DesktopAction) -> Result<DesktopReport, DesktopError> {
        self.0.execute(action)
    }

    fn attach(&mut self, window: &WindowInfo) -> Option<Box<dyn Scope>> {
        WindowScope::attach(HWND(window.window.handle as *mut _), window.title.clone())
            .ok()
            .map(|scope| Box::new(scope) as Box<dyn Scope>)
    }
}

/// The tray's side of a replay: the wolf shows progress, each action is outlined for a
/// second with the stop key live, a risky step asks in a Yes/No box, No by default, and
/// the replay's start, actions and end go to the activity log.
struct TrayReplay<'a> {
    task: &'a str,
    presenter: &'a mut dyn Presenter,
    log: &'a ActivityLog,
    post: &'a dyn Fn(UpdateKind),
    stopped: &'a dyn Fn() -> bool,
    /// The text the replay has typed so far.
    typed: Typed,
}

impl ReplayUi for TrayReplay<'_> {
    fn stopped(&self) -> bool {
        (self.stopped)()
    }

    fn progress(&mut self, text: &str) {
        (self.post)(UpdateKind::Wolf(WolfState::Working, text.to_owned()));
    }

    fn outline(&mut self, planned: &Planned<'_>) -> Proceed {
        self.presenter.about_to_act(&Preview {
            text: intent(&brief(&planned.target.name, NAME_LIMIT), planned.operation),
            bounds: planned.bounds,
            approved: planned.approved,
        })
    }

    fn announce_action(&mut self, text: &str) -> Proceed {
        self.presenter.about_to_act(&Preview {
            text: text.to_owned(),
            bounds: None,
            approved: false,
        })
    }

    fn show_step(&mut self, text: &str, bounds: Option<Bounds>) -> bool {
        (self.post)(UpdateKind::Preview(Preview {
            text: text.to_owned(),
            bounds,
            approved: false,
        }));
        let shown = Instant::now();
        while shown.elapsed() < STEP_SHOWN {
            if (self.stopped)() {
                return false;
            }
            thread::sleep(STOP_POLL);
        }
        !(self.stopped)()
    }

    fn ask(&mut self, request: &Confirmation) -> bool {
        ask_through(self.task, request, &self.typed, self.stopped, &|question| {
            (self.post)(UpdateKind::Confirm(question));
        })
    }

    fn record(&mut self, event: ReplayEvent<'_>) {
        self.log
            .record(Entry::replay(self.task, &event, &mut self.typed));
    }

    fn in_window(&mut self, caption: &str) {
        self.typed.see_window(caption);
    }
}

/// Notes each step the tray runs in the journal, with the window it ran in, so
/// "remember this as <name>" can save it.
pub(super) struct Recorder<'a> {
    pub inner: &'a mut dyn Presenter,
    pub journal: &'a mut Journal,
    /// The window the step ran in, and its handle: the one in front when it was
    /// outlined, unless a planner task said which window it acts in.
    window: Option<(WindowView, usize)>,
    /// The window a planner task said it acts in, which need not be in front.
    acting_in: Option<(WindowView, usize)>,
}

impl<'a> Recorder<'a> {
    pub fn new(inner: &'a mut dyn Presenter, journal: &'a mut Journal) -> Self {
        Self {
            inner,
            journal,
            window: None,
            acting_in: None,
        }
    }
}

impl Presenter for Recorder<'_> {
    fn stopped(&self) -> bool {
        self.inner.stopped()
    }

    fn paused(&self) -> bool {
        self.inner.paused()
    }

    fn waits(&self) -> u64 {
        self.inner.waits()
    }

    fn drive(&self) -> bool {
        self.inner.drive()
    }

    fn acting_in(&mut self, window: Option<(WindowView, usize)>) {
        self.inner.acting_in(window.clone());
        self.acting_in = window;
    }

    fn about_to_act(&mut self, preview: &Preview) -> Proceed {
        self.window = self.acting_in.clone().or_else(front_window);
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
        self.inner.step_done(clause, report, typed);
    }

    fn step_done_naming(&mut self, clause: &str, report: &Report, control: &str) {
        self.inner.step_done_naming(clause, report, control);
    }

    fn reported(&mut self, scope: &mut dyn Scope, report: &Report) {
        let ran = matches!(
            report.outcome,
            StepOutcome::Completed(_) | StepOutcome::ActionFailed(_)
        );
        let Some((window, handle)) = self.window.take().filter(|_| ran) else {
            return;
        };
        let is_password = match (&report.target, &report.operation) {
            (Some(target), Some(operation)) if touches_value(operation) => {
                password_field(handle, &target.name)
            }
            _ => Some(false),
        };
        let after = match report.outcome {
            StepOutcome::Completed(_) => scope.snapshot(),
            _ => report.before.clone(),
        };
        self.journal
            .note(window, report, after, is_password, Instant::now());
    }

    fn desk_step(&mut self, step: &Executed, outcome: &StepOutcome, impact: Impact) {
        self.inner.desk_step(step, outcome, impact);
        let window = self.window.take().map(|(window, _)| window);
        self.journal
            .note_step(window, step.clone(), outcome, impact, Instant::now());
    }
}

/// The window in front now, and its handle.
fn front_window() -> Option<(WindowView, usize)> {
    NativeDesktop::new()
        .windows()
        .ok()
        .and_then(|windows| windows.into_iter().next())
        .map(|front| {
            let handle = front.window.handle;
            (
                WindowView {
                    title: front.title,
                    class: front.class,
                    process: front.process,
                },
                handle,
            )
        })
}

/// Whether the control named `name` in `window` that text was typed into is a password
/// field, read from UI Automation's `IsPassword` without reading its value. Anything
/// unreadable leaves the answer unknown; see [`password_evidence`].
fn password_field(window: usize, name: &str) -> Option<bool> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        let root = automation.ElementFromHandle(HWND(window as *mut _)).ok()?;
        let condition = automation.ControlViewCondition().ok()?;
        let list = root.FindAll(TreeScope_Subtree, &condition).ok()?;
        let mut readings = Vec::new();
        for index in 0..list.Length().ok()? {
            let element = list.GetElement(index).ok()?;
            readings.push(FieldReading {
                name: element.CurrentName().ok().map(|name| name.to_string()),
                takes_text: element.CurrentControlType().ok().map(|kind| {
                    kind == UIA_EditControlTypeId
                        || kind == UIA_DocumentControlTypeId
                        || kind == UIA_ComboBoxControlTypeId
                }),
                is_password: is_password_field(&element),
            });
        }
        password_evidence(name, readings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_a_saved_task_asks_aloud() {
        let events = std::cell::RefCell::new(Vec::new());
        let asked = std::cell::RefCell::new(Vec::new());
        let reply = delete_asking_with(
            "morning",
            &|text| events.borrow_mut().push(format!("say {text}")),
            &|question| {
                // The question plays while the box is open: nothing hushed it.
                assert!(
                    !events.borrow().iter().any(|event| event == "stop"),
                    "no stop arrives between the say and the box closing"
                );
                asked.borrow_mut().push(question.to_owned());
                false
            },
        );
        assert_eq!(
            *events.borrow(),
            [format!("say {}", reply_speech::DELETE_SAVED)],
            "the question is said before the box opens"
        );
        assert_eq!(
            *asked.borrow(),
            ["Delete the saved task \"morning\"? This cannot be undone.".to_owned()]
        );
        assert_eq!(reply.message, "Kept \"morning\".");
        assert_eq!(reply.wolf, WolfState::NotConfirmed);
        assert!(!reply.done);
    }

    #[test]
    fn each_saved_task_in_the_menu_has_its_own_run_and_delete() {
        let names = vec!["weekly note".to_owned(), "tidy downloads".to_owned()];
        assert_eq!(
            menu_choice(MENU_FIRST, &names),
            Some(MenuChoice::Run("weekly note".into()))
        );
        assert_eq!(
            menu_choice(MENU_FIRST + 3, &names),
            Some(MenuChoice::Delete("tidy downloads".into()))
        );
        assert_eq!(menu_choice(MENU_FIRST + 4, &names), None);
        assert_eq!(menu_choice(MENU_FIRST - 1, &names), None);
    }

    use crate::shell::{NoPresenter, execute_approved_in_window, execute_command_in_window};
    use howlpc::{
        actions::{
            contract::{Action, ActionError, Receipt, Route},
            gesture::{FixtureGestures, FixtureStep, GestureExecutor, MenuSource},
        },
        safety::contract::Impact,
        skills::session::Journal,
        uia::{
            FixtureUi,
            contract::{
                Element, ElementRef, Role, Snapshot, TreeQuality, UiEvent, UiEvents, UiReader,
            },
        },
    };
    use std::{cell::Cell, time::Duration};

    /// A window whose gestures run in memory: File opens a menu with Delete in it.
    struct Desk {
        ui: FixtureUi,
        gestures: FixtureGestures,
    }

    impl Desk {
        fn new() -> Self {
            let reference = |id| ElementRef { snapshot: 7, id };
            let snapshot = Snapshot {
                version: 7,
                quality: TreeQuality::Usable,
                elements: ["File", "Report", "Archive"]
                    .iter()
                    .enumerate()
                    .map(|(id, name)| Element {
                        reference: reference(id as u64),
                        role: Role::Other,
                        name: (*name).into(),
                    })
                    .collect(),
            };
            Self {
                ui: FixtureUi::new(snapshot.clone(), []),
                gestures: FixtureGestures::new(
                    snapshot,
                    vec![(
                        MenuSource::Opener(reference(0)),
                        vec!["Save as".into(), "Delete".into()],
                    )],
                ),
            }
        }
    }

    impl UiReader for Desk {
        fn snapshot(&mut self) -> Snapshot {
            self.ui.snapshot()
        }
    }

    impl UiEvents for Desk {
        fn discard_pending(&mut self) {
            self.ui.discard_pending();
        }

        fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
            self.ui.next_event(timeout)
        }
    }

    impl Scope for Desk {
        fn execute(&mut self, _action: &Action, _route: Route) -> Result<Receipt, ActionError> {
            Err(ActionError::Unavailable)
        }

        fn is_simulated(&self) -> bool {
            true
        }

        fn gestures(&mut self) -> Option<&mut dyn GestureExecutor> {
            Some(&mut self.gestures)
        }
    }

    /// A window with one Save button that refuses every action as `Unavailable`, the
    /// refusal a route can cause, and records the route each attempt was given.
    struct Routes {
        ui: FixtureUi,
        routes: Vec<Route>,
    }

    impl Routes {
        fn new() -> Self {
            Self {
                ui: FixtureUi::new(
                    Snapshot {
                        version: 7,
                        quality: TreeQuality::Usable,
                        elements: vec![Element {
                            reference: ElementRef { snapshot: 7, id: 0 },
                            role: Role::Button,
                            name: "Save".into(),
                        }],
                    },
                    [],
                ),
                routes: Vec::new(),
            }
        }
    }

    impl UiReader for Routes {
        fn snapshot(&mut self) -> Snapshot {
            self.ui.snapshot()
        }
    }

    impl UiEvents for Routes {
        fn discard_pending(&mut self) {
            self.ui.discard_pending();
        }
        fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
            self.ui.next_event(timeout)
        }
    }

    impl Scope for Routes {
        fn execute(&mut self, _action: &Action, route: Route) -> Result<Receipt, ActionError> {
            self.routes.push(route);
            Err(ActionError::Unavailable)
        }
    }

    /// The live presenter's controls: the stop key goes down once `stop_after` outlines
    /// were shown, and the pause can be held from the start.
    struct Controls {
        outlines: Cell<usize>,
        stop_after: Option<usize>,
        paused: bool,
    }

    impl Presenter for Controls {
        fn waits(&self) -> u64 {
            0
        }
        fn needs_screen(
            &mut self,
            _planned: &Planned<'_>,
            _window: Option<&str>,
            _typed: &Typed,
        ) -> Proceed {
            Proceed::Act
        }

        fn about_to_act(&mut self, _preview: &Preview) -> Proceed {
            self.outlines.set(self.outlines.get() + 1);
            Proceed::Act
        }

        fn stopped(&self) -> bool {
            self.stop_after
                .is_some_and(|after| self.outlines.get() >= after)
        }

        fn paused(&self) -> bool {
            self.paused
        }
    }

    fn through_recorder(desk: &mut Desk, controls: &mut Controls, command: &str) -> StepOutcome {
        let mut journal = Journal::default();
        let mut recorder = Recorder::new(controls, &mut journal);
        execute_command_in_window(
            desk,
            &mut recorder,
            command,
            false,
            None,
            None,
            None,
            Duration::from_millis(50),
        )
        .outcome
    }

    /// The tray wraps every command in a Recorder: the waits that reopen the recheck
    /// must pass through it, or a renamed control runs with no question.
    #[test]
    fn the_recorder_passes_on_the_waits_of_the_presenter_it_wraps() {
        struct Waited;
        impl Presenter for Waited {
            fn needs_screen(
                &mut self,
                _planned: &Planned<'_>,
                _window: Option<&str>,
                _typed: &Typed,
            ) -> Proceed {
                Proceed::Act
            }
            fn about_to_act(&mut self, _preview: &Preview) -> Proceed {
                Proceed::Act
            }
            fn stopped(&self) -> bool {
                false
            }
            fn paused(&self) -> bool {
                false
            }
            fn waits(&self) -> u64 {
                3
            }
        }
        let mut waited = Waited;
        let mut journal = Journal::default();
        assert_eq!(Recorder::new(&mut waited, &mut journal).waits(), 3);
    }

    #[test]
    fn a_command_run_through_the_recorder_drives_only_when_drive_is_on() {
        struct Driving(bool);
        impl Presenter for Driving {
            fn waits(&self) -> u64 {
                0
            }
            fn needs_screen(
                &mut self,
                _planned: &Planned<'_>,
                _window: Option<&str>,
                _typed: &Typed,
            ) -> Proceed {
                Proceed::Act
            }

            fn about_to_act(&mut self, _preview: &Preview) -> Proceed {
                Proceed::Act
            }
            fn stopped(&self) -> bool {
                false
            }
            fn paused(&self) -> bool {
                false
            }
            fn drive(&self) -> bool {
                self.0
            }
        }
        let routes = |drive| {
            let mut scope = Routes::new();
            let mut presenter = Driving(drive);
            let mut journal = Journal::default();
            execute_command_in_window(
                &mut scope,
                &mut Recorder::new(&mut presenter, &mut journal),
                "click Save",
                false,
                None,
                None,
                None,
                Duration::from_millis(50),
            );
            scope.routes
        };
        assert_eq!(routes(true), [Route::Drive]);
        assert_eq!(
            routes(false),
            [Route::BackgroundOnly, Route::ForegroundAllowed],
            "Drive is off: the background route is tried first, then the screen when it sent nothing"
        );
    }

    /// Records each screen notice, and answers `proceed`.
    struct Noticing {
        notices: usize,
        proceed: Proceed,
    }

    impl Presenter for Noticing {
        fn waits(&self) -> u64 {
            0
        }
        fn about_to_act(&mut self, _preview: &Preview) -> Proceed {
            Proceed::Act
        }
        fn needs_screen(
            &mut self,
            _planned: &Planned<'_>,
            _window: Option<&str>,
            _typed: &Typed,
        ) -> Proceed {
            self.notices += 1;
            self.proceed
        }
        fn stopped(&self) -> bool {
            false
        }
        fn paused(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_command_run_through_the_recorder_shows_the_screen_pill_and_honours_its_stop() {
        let run = |proceed| {
            let mut scope = Routes::new();
            let mut presenter = Noticing {
                notices: 0,
                proceed,
            };
            let mut journal = Journal::default();
            let outcome = execute_command_in_window(
                &mut scope,
                &mut Recorder::new(&mut presenter, &mut journal),
                "click Save",
                false,
                None,
                None,
                None,
                Duration::from_millis(50),
            )
            .outcome;
            (outcome, presenter.notices, scope.routes)
        };
        let (outcome, notices, routes) = run(Proceed::Act);
        assert_eq!(notices, 1, "the recorder passed the screen notice on");
        assert_eq!(
            routes,
            [Route::BackgroundOnly, Route::ForegroundAllowed],
            "a carried notice goes on to the screen route"
        );
        assert_eq!(outcome, StepOutcome::ActionFailed(ActionError::Unavailable));
        let (outcome, notices, routes) = run(Proceed::Stop);
        assert_eq!(notices, 1, "the stop was asked first");
        assert_eq!(outcome, StepOutcome::Stopped);
        assert_eq!(
            routes,
            [Route::BackgroundOnly],
            "a stop during the notice takes nothing"
        );
    }

    #[test]
    fn the_recorder_passes_the_stop_key_and_the_pause_through() {
        let mut journal = Journal::default();
        let mut controls = Controls {
            outlines: Cell::new(1),
            stop_after: Some(1),
            paused: true,
        };
        let recorder = Recorder::new(&mut controls, &mut journal);
        assert!(recorder.stopped());
        assert!(recorder.paused());
    }

    #[test]
    fn a_pause_cancels_a_drag_run_through_the_recorder() {
        let mut desk = Desk::new();
        let mut controls = Controls {
            outlines: Cell::new(0),
            stop_after: None,
            paused: true,
        };
        let asked = execute_command_in_window(
            &mut desk,
            &mut NoPresenter,
            "drag Report to Archive",
            false,
            None,
            None,
            None,
            Duration::from_millis(50),
        );
        let confirmation = asked.confirmation.expect("a drag asks as a move");
        let mut journal = Journal::default();
        let outcome = execute_approved_in_window(
            &mut desk,
            &mut Recorder::new(&mut controls, &mut journal),
            &confirmation,
            None,
            Duration::from_millis(50),
        )
        .outcome;
        assert_eq!(outcome, StepOutcome::Stopped);
        assert!(
            !desk
                .gestures
                .log
                .iter()
                .any(|step| matches!(step, FixtureStep::Dragged(..))),
            "nothing was dropped"
        );
    }

    #[test]
    fn a_stop_after_the_menu_opener_is_outlined_reaches_the_gesture_through_the_recorder() {
        let mut desk = Desk::new();
        let mut controls = Controls {
            outlines: Cell::new(0),
            stop_after: Some(1),
            paused: false,
        };
        let outcome =
            through_recorder(&mut desk, &mut controls, "choose Delete from the File menu");
        assert_eq!(outcome, StepOutcome::Stopped);
        assert_ne!(outcome, StepOutcome::NeedsConfirmation(Impact::Delete));
        assert!(
            !desk
                .gestures
                .log
                .iter()
                .any(|step| matches!(step, FixtureStep::Chose(_))),
            "nothing was chosen"
        );
    }

    /// A saved-task file written by a build before writes carried marks, from
    /// tests/fixtures: `control routine edit Name set Ada`.
    fn old_format_file(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("howl-old-format-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("skills.txt");
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/skills-before-write-marks.txt"),
            &path,
        )
        .unwrap();
        path
    }

    fn replay_saved(store: &dyn TaskStore, journal: &mut Journal) -> Ran {
        replay(
            store,
            "my saved task",
            false,
            journal,
            &mut NoPresenter,
            &ActivityLog::new(None),
            &|_| {},
            &|| false,
        )
    }

    #[test]
    fn an_old_format_saved_task_does_not_replay() {
        let path = old_format_file("no-replay");
        let store = FileSkills::open(&path).unwrap();
        assert_eq!(store.list().len(), 1, "the saved-task list still shows it");
        let mut journal = Journal::default();
        let ran = replay_saved(&store, &mut journal);
        assert_eq!(ran.finished.outcome, Some(StepOutcome::Stopped));
        assert_eq!(ran.finished.detail, session::SAVE_IT_AGAIN);
        assert!(journal.entries().is_empty(), "no step ran");
        assert!(ran.rest.is_none());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_old_format_saved_task_says_save_it_again() {
        let path = old_format_file("says");
        let store = FileSkills::open(&path).unwrap();
        let ran = replay_saved(&store, &mut Journal::default());
        assert_eq!(
            ran.finished.detail,
            "This saved task was made by an older version of Howl. Run it once yourself and save it again."
        );
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_old_format_saved_task_keeps_the_steps_just_run() {
        let path = old_format_file("keeps-journal");
        let store = FileSkills::open(&path).unwrap();
        let mut journal = Journal::default();
        journal.note_step(
            Some(WindowView {
                title: "Untitled - Notepad".into(),
                class: "Notepad".into(),
                process: "notepad.exe".into(),
            }),
            Executed::Press("Ctrl+S".into()),
            &StepOutcome::Completed(Verification::Verified),
            Impact::Routine,
            Instant::now(),
        );
        assert_eq!(journal.entries().len(), 1);
        let _ = replay_saved(&store, &mut journal);
        assert_eq!(journal.entries().len(), 1, "the steps just run are kept");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_old_format_saved_task_file_is_left_unchanged() {
        let path = old_format_file("unchanged");
        let before = fs::read(&path).unwrap();
        let store = FileSkills::open(&path).unwrap();
        let _ = replay_saved(&store, &mut Journal::default());
        assert_eq!(fs::read(&path).unwrap(), before);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
