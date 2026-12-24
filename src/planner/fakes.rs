//! Scripted fakes for every boundary, for deterministic tests. They share a
//! [`Trace`] so a test can check the order in which things happened.

use super::{
    action::{ActId, Action, ControlId, Op},
    boundary::{
        Approval, Approver, Clock, Control, Evidence, Execution, Executor, Image, Inbox, Model,
        ModelError, Observer, Prompt, Snapshot,
    },
    safety::ApprovalRequest,
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::Duration,
};

/// What happened, in order, across all fakes.
pub type Trace = Rc<RefCell<Vec<String>>>;

pub fn trace() -> Trace {
    Trace::default()
}

fn note(trace: &Trace, line: String) {
    trace.borrow_mut().push(line);
}

fn rows(controls: &[(ControlId, &str, &str)]) -> Vec<Control> {
    controls
        .iter()
        .map(|(id, role, name)| Control {
            id: *id,
            role: (*role).into(),
            name: (*name).into(),
            value: String::new(),
            enabled: true,
        })
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct FakeClock(Rc<Cell<Duration>>);

impl FakeClock {
    pub fn advance(&self, by: Duration) {
        self.0.set(self.0.get() + by);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Duration {
        self.0.get()
    }
}

/// Replies scripted as lists of chunks, streamed one chunk per pull.
pub struct ScriptedModel {
    replies: VecDeque<Vec<String>>,
    served: usize,
    /// Every prompt the model was given, in order.
    pub prompts: Vec<Prompt>,
    trace: Trace,
    seeing: bool,
}

impl ScriptedModel {
    pub fn new(trace: &Trace) -> Self {
        Self {
            replies: VecDeque::new(),
            served: 0,
            prompts: Vec::new(),
            trace: trace.clone(),
            seeing: false,
        }
    }

    /// The model sees images, as a cloud model that reads screenshots does.
    pub fn seeing(mut self) -> Self {
        self.seeing = true;
        self
    }

    /// Add a reply streamed in the given chunks.
    pub fn chunks(mut self, chunks: &[&str]) -> Self {
        self.replies
            .push_back(chunks.iter().map(|chunk| (*chunk).to_owned()).collect());
        self
    }

    /// Add a reply of whole lines, each streamed in two chunks the way tokens
    /// arrive: the newline comes with the second half.
    pub fn lines(self, lines: &[&str]) -> Self {
        let mut chunks = Vec::new();
        for line in lines {
            let middle = line
                .char_indices()
                .nth(line.chars().count() / 2)
                .map_or(0, |(i, _)| i);
            chunks.push(line[..middle].to_owned());
            chunks.push(format!("{}\n", &line[middle..]));
        }
        let chunks: Vec<&str> = chunks.iter().map(String::as_str).collect();
        self.chunks(&chunks)
    }
}

struct ScriptedStream {
    reply: usize,
    chunks: VecDeque<String>,
    sent: usize,
    ended: bool,
    trace: Trace,
}

impl Iterator for ScriptedStream {
    type Item = Result<String, ModelError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.ended {
            return None;
        }
        match self.chunks.pop_front() {
            Some(chunk) => {
                self.sent += 1;
                note(
                    &self.trace,
                    format!("model {}: chunk {}", self.reply, self.sent),
                );
                Some(Ok(chunk))
            }
            None => {
                self.ended = true;
                note(&self.trace, format!("model {}: end", self.reply));
                None
            }
        }
    }
}

impl Drop for ScriptedStream {
    fn drop(&mut self) {
        if !self.ended {
            note(&self.trace, format!("model {}: cancelled", self.reply));
        }
    }
}

impl Model for ScriptedModel {
    fn sees_images(&self) -> bool {
        self.seeing
    }

    fn reply<'a>(
        &'a mut self,
        prompt: &Prompt,
    ) -> Box<dyn Iterator<Item = Result<String, ModelError>> + 'a> {
        self.prompts.push(prompt.clone());
        self.served += 1;
        let Some(chunks) = self.replies.pop_front() else {
            return Box::new(std::iter::once(Err(ModelError::new(
                "no scripted reply left",
            ))));
        };
        Box::new(ScriptedStream {
            reply: self.served,
            chunks: chunks.into(),
            sent: 0,
            ended: false,
            trace: self.trace.clone(),
        })
    }
}

struct Screen {
    version: u64,
    window: String,
    controls: Vec<Control>,
    /// Controls whose actions the executor reports as performed but which
    /// never change.
    ignored: Vec<ControlId>,
    /// Checkboxes that go on, indeterminate, off.
    three_state: Vec<ControlId>,
    /// Checkboxes the observer sees change but cannot read.
    unreadable: Vec<ControlId>,
    /// What each act really changed, as the observer would see it.
    changes: Vec<(u32, String)>,
    cost: Duration,
    focus: Option<ControlId>,
    reports_focus: bool,
    /// Names of controls that were really invoked, by a click or a key.
    invoked: Vec<String>,
    /// The size of the screenshot the observer offers, if it offers one.
    canvas: Option<(u32, u32)>,
    /// Point actions claim success and change nothing.
    still: bool,
    /// Controls a click on a control shows, such as a menu's items or a dialog.
    reveals: Vec<(ControlId, Vec<Control>)>,
    /// The program the window belongs to, if the observer says.
    program: Option<String>,
    /// The file-name box of the Save As dialog the window is, if it is one.
    save_name: Option<ControlId>,
    /// Once this act has played, the window becomes this one with these controls, as
    /// when a dialog pops up or the page moves on by itself.
    pops_up: Option<(ActId, String, Vec<Control>)>,
}

/// A small simulated window. One clone is the executor and another the
/// observer; they share the same screen.
#[derive(Clone)]
pub struct FakeScreen {
    screen: Rc<RefCell<Screen>>,
    trace: Trace,
    clock: Option<FakeClock>,
}

impl FakeScreen {
    /// Controls as (id, role, name).
    pub fn new(trace: &Trace, window: &str, controls: &[(ControlId, &str, &str)]) -> Self {
        Self {
            screen: Rc::new(RefCell::new(Screen {
                version: 1,
                window: window.into(),
                controls: rows(controls),
                ignored: Vec::new(),
                three_state: Vec::new(),
                unreadable: Vec::new(),
                changes: Vec::new(),
                cost: Duration::ZERO,
                focus: None,
                reports_focus: true,
                invoked: Vec::new(),
                canvas: None,
                still: false,
                reveals: Vec::new(),
                program: None,
                save_name: None,
                pops_up: None,
            })),
            trace: trace.clone(),
            clock: None,
        }
    }

    /// Actions on this control claim success and change nothing.
    pub fn ignore(self, control: ControlId) -> Self {
        self.screen.borrow_mut().ignored.push(control);
        self
    }

    /// This control reads as `value`.
    pub fn holding(self, control: ControlId, value: &str) -> Self {
        let mut screen = self.screen.borrow_mut();
        let rows = &mut screen.controls;
        let row = rows.iter_mut().find(|row| row.id == control);
        row.expect("the control is on screen").value = value.into();
        drop(screen);
        self
    }

    /// Each toggle of this checkbox takes it from off to on to indeterminate and back.
    pub fn three_state(self, control: ControlId) -> Self {
        self.screen.borrow_mut().three_state.push(control);
        self
    }

    /// This checkbox always reads as unknown, though a toggle is seen to change it.
    pub fn unreadable(self, control: ControlId) -> Self {
        self.screen.borrow_mut().unreadable.push(control);
        self.holding(control, "unknown")
    }

    /// The observer offers a screenshot of this size every turn, and point actions
    /// change what it shows.
    pub fn canvas(self, width: u32, height: u32) -> Self {
        self.screen.borrow_mut().canvas = Some((width, height));
        self
    }

    /// Point actions claim success and change nothing.
    pub fn still(self) -> Self {
        self.screen.borrow_mut().still = true;
        self
    }

    /// A click on `control` shows `controls` (id, role, name), as a menu shows its
    /// items or a button opens a dialog.
    pub fn reveals(self, control: ControlId, controls: &[(ControlId, &str, &str)]) -> Self {
        self.screen
            .borrow_mut()
            .reveals
            .push((control, rows(controls)));
        self
    }

    /// The window belongs to `program`, such as `outlook.exe`.
    pub fn program(self, program: &str) -> Self {
        self.screen.borrow_mut().program = Some(program.into());
        self
    }

    /// The window is a Save As dialog whose file-name box is `control`.
    pub fn save_name(self, control: ControlId) -> Self {
        self.screen.borrow_mut().save_name = Some(control);
        self
    }

    /// Once act `after` has played, the screen becomes `window` showing only
    /// `controls` (id, role, name), whatever that act did: a dialog popped up, or the
    /// window went to another page, by itself.
    pub fn pops_up(self, after: ActId, window: &str, controls: &[(ControlId, &str, &str)]) -> Self {
        self.screen.borrow_mut().pops_up = Some((after, window.into(), rows(controls)));
        self
    }

    /// The observer never reports which control has the focus.
    pub fn hide_focus(self) -> Self {
        self.screen.borrow_mut().reports_focus = false;
        self
    }

    /// Names of the controls that were really invoked, in order.
    pub fn invoked(&self) -> Vec<String> {
        self.screen.borrow().invoked.clone()
    }

    /// Each action the executor plays advances `clock` by `cost`.
    pub fn costing(mut self, clock: &FakeClock, cost: Duration) -> Self {
        self.screen.borrow_mut().cost = cost;
        self.clock = Some(clock.clone());
        self
    }

    pub fn value(&self, control: ControlId) -> String {
        let screen = self.screen.borrow();
        screen
            .controls
            .iter()
            .find(|row| row.id == control)
            .map(|row| row.value.clone())
            .unwrap_or_default()
    }
}

impl Executor for FakeScreen {
    fn execute(&mut self, action: &Action, table: &Snapshot) -> Execution {
        let execution = self.perform(action, table);
        let mut screen = self.screen.borrow_mut();
        if screen
            .pops_up
            .as_ref()
            .is_some_and(|(after, ..)| *after == action.id)
        {
            let (_, window, controls) = screen.pops_up.take().expect("checked above");
            screen.window = window;
            screen.controls = controls;
            screen.version += 1;
        }
        execution
    }
}

impl FakeScreen {
    fn perform(&mut self, action: &Action, _table: &Snapshot) -> Execution {
        note(
            &self.trace,
            format!("exec act {}: {}", action.id, action.op.signature()),
        );
        let mut screen = self.screen.borrow_mut();
        let listed =
            |boxes: &[ControlId]| action.op.control().is_some_and(|id| boxes.contains(&id));
        let three_state = listed(&screen.three_state);
        let unreadable = listed(&screen.unreadable);
        if let Some(clock) = &self.clock {
            clock.advance(screen.cost);
        }
        if let Op::Wait { ms } = &action.op {
            if let Some(clock) = &self.clock {
                clock.advance(Duration::from_millis(u64::from(*ms)));
            }
            screen.changes.push((action.id, format!("waited {ms} ms")));
            return Execution::Performed;
        }
        if action
            .op
            .control()
            .is_some_and(|id| screen.ignored.contains(&id))
        {
            return Execution::Performed;
        }
        if let Some(id) = action.op.control() {
            screen.focus = Some(id);
        }
        if action.op.sees() {
            if screen.still && matches!(action.op, Op::Point { .. }) {
                return Execution::Performed;
            }
            screen.version += 1;
            let change = format!("the screenshot shows {}", action.op.signature());
            screen.changes.push((action.id, change));
            return Execution::Performed;
        }
        if let Op::Press { keys, .. } = &action.op {
            let change = press(&mut screen, keys);
            screen.version += 1;
            screen.changes.push((action.id, change));
            return Execution::Performed;
        }
        let row = action
            .op
            .control()
            .and_then(|id| screen.controls.iter_mut().find(|row| row.id == id));
        let change = match (&action.op, row) {
            (Op::Type { text, .. }, Some(row)) => {
                row.value.clone_from(text);
                format!("{} is {text:?}", row.name)
            }
            (Op::Select { option, .. }, Some(row)) => {
                row.value.clone_from(option);
                format!("{} is {option:?}", row.name)
            }
            (Op::Toggle { .. }, Some(row)) => {
                row.value = match row.value.as_str() {
                    _ if unreadable => "unknown",
                    "on" if three_state => "indeterminate",
                    "on" | "indeterminate" => "off",
                    _ => "on",
                }
                .into();
                format!("{} is {}", row.name, row.value)
            }
            (Op::Click { .. }, Some(row)) => format!("{} was invoked", row.name),
            (Op::Double { .. }, Some(row)) => format!("{} was opened", row.name),
            (Op::Focus { .. }, Some(row)) => format!("{} is focused", row.name),
            (Op::Scroll { .. }, Some(row)) => format!("{} scrolled", row.name),
            (Op::Open { app }, _) => format!("{app} is in front"),
            (Op::Switch { window }, _) => format!("{window} is in front"),
            (Op::Drag { onto, .. }, Some(row)) => format!("{} was dropped onto {onto}", row.name),
            (
                Op::Press { .. }
                | Op::Point { .. }
                | Op::Inspect { .. }
                | Op::Copy { .. }
                | Op::Wait { .. },
                _,
            ) => unreachable!("presses, waits and point actions are handled above"),
            (_, None) => return Execution::Failed("no such control".into()),
        };
        if let Some(name) = change.strip_suffix(" was invoked") {
            screen.invoked.push(name.to_owned());
        }
        if let Op::Click { control } = action.op {
            let shown: Vec<Control> = screen
                .reveals
                .iter()
                .filter(|(by, _)| *by == control)
                .flat_map(|(_, rows)| rows.clone())
                .collect();
            screen.controls.extend(shown);
        }
        screen.version += 1;
        screen.changes.push((action.id, change));
        Execution::Performed
    }
}

/// Tab and Shift+Tab move the focus through enabled controls in table order;
/// Space and Enter invoke a focused control that is not a text field.
fn press(screen: &mut Screen, keys: &str) -> String {
    let enabled: Vec<ControlId> = screen
        .controls
        .iter()
        .filter(|row| row.enabled)
        .map(|row| row.id)
        .collect();
    let position = screen
        .focus
        .and_then(|id| enabled.iter().position(|other| *other == id));
    let moved = match (keys, position) {
        ("tab", Some(at)) => enabled.get((at + 1) % enabled.len()).copied(),
        ("tab", None) => enabled.first().copied(),
        ("shift+tab", Some(at)) => enabled
            .get((at + enabled.len() - 1) % enabled.len())
            .copied(),
        ("shift+tab", None) => enabled.last().copied(),
        _ => None,
    };
    if let Some(id) = moved {
        screen.focus = Some(id);
        return format!("focus moved to {id}");
    }
    let focused = screen
        .focus
        .and_then(|id| screen.controls.iter().find(|row| row.id == id))
        .filter(|row| !matches!(row.role.as_str(), "edit" | "document"))
        .map(|row| row.name.clone());
    match (keys, focused) {
        ("space" | "enter", Some(name)) => {
            screen.invoked.push(name.clone());
            format!("{name} was invoked")
        }
        _ => format!("{keys} was pressed"),
    }
}

impl Observer for FakeScreen {
    fn snapshot(&mut self) -> Snapshot {
        let screen = self.screen.borrow();
        Snapshot {
            version: screen.version,
            window: screen.window.clone(),
            window_id: None,
            controls: screen.controls.clone(),
            focus: screen.focus.filter(|_| screen.reports_focus),
        }
    }

    fn look(&mut self) -> Option<Image> {
        let screen = self.screen.borrow();
        let (width, height) = screen.canvas?;
        note(&self.trace, format!("look {width}x{height}"));
        Some(Image {
            png: screen.version.to_le_bytes().to_vec(),
            width,
            height,
            zoomed: false,
        })
    }

    fn program(&mut self) -> Option<String> {
        self.screen.borrow().program.clone()
    }

    fn save_name(&mut self) -> Option<(ControlId, Option<String>)> {
        let name = self.screen.borrow().save_name?;
        Some((name, Some(self.value(name))))
    }

    fn evidence(&mut self, action: &Action, _before: &Snapshot) -> Evidence {
        let screen = self.screen.borrow();
        match screen.changes.iter().find(|(act, _)| *act == action.id) {
            Some((_, change)) => Evidence::Changed(change.clone()),
            None => Evidence::NoChange,
        }
    }
}

/// Answers approvals from a script, approving once the script runs out, and
/// keeps every request it saw.
pub struct ScriptedApprover {
    answers: VecDeque<Approval>,
    pub requests: Vec<ApprovalRequest>,
    trace: Trace,
}

impl ScriptedApprover {
    pub fn new(trace: &Trace, answers: &[Approval]) -> Self {
        Self {
            answers: answers.iter().copied().collect(),
            requests: Vec::new(),
            trace: trace.clone(),
        }
    }
}

impl Approver for ScriptedApprover {
    fn approve(&mut self, request: &ApprovalRequest) -> Approval {
        let answer = self.answers.pop_front().unwrap_or(Approval::Approved);
        note(
            &self.trace,
            format!(
                "approval act {} {:?}: {answer:?}",
                request.act, request.impact
            ),
        );
        self.requests.push(request.clone());
        answer
    }
}

/// Delivers each scripted message on the given poll (1-based). The task polls
/// at the start of each turn and before each action.
pub struct ScriptedInbox {
    messages: Vec<(usize, String)>,
    polls: usize,
    trace: Trace,
}

impl ScriptedInbox {
    pub fn new(trace: &Trace, messages: &[(usize, &str)]) -> Self {
        Self {
            messages: messages
                .iter()
                .map(|(poll, text)| (*poll, (*text).to_owned()))
                .collect(),
            polls: 0,
            trace: trace.clone(),
        }
    }
}

impl Inbox for ScriptedInbox {
    fn poll(&mut self) -> Option<String> {
        self.polls += 1;
        let index = self
            .messages
            .iter()
            .position(|(poll, _)| *poll == self.polls)?;
        let (_, text) = self.messages.remove(index);
        note(&self.trace, format!("user: {text}"));
        Some(text)
    }
}
