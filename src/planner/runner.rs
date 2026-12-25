use super::{
    action::{ActId, Action, ControlId, Op, Point, Pointer, StepId},
    boundary::{
        Approval, Approver, Boundaries, Clock, Evidence, Execution, Executor, Image, Inbox,
        ModelError, Observer, Snapshot,
    },
    closing::{self, Asked, Closer, Order},
    destination::{Destination, Misplaced},
    grammar::{ACTS_PER_REPLY, Blocked},
    notes::Context,
    prompt::{self, TurnInput},
    proof::{self, Proof, Proven},
    queue::{Act, ActState, Next, StepQueue, StepState},
    repeat::Deliveries,
    reply::{LineError, Record, ReplyParser},
    safety::{self, ApprovalRequest, Impact},
};
use crate::{commands, uia::contract::Toggled, vision::Area};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Model replies in a row, per instruction, after which no new action was
    /// confirmed, retries after an error included. A reply that gets an action done
    /// starts the count again, so a long plan of one action per reply can finish;
    /// the step, action and time limits still bound it.
    pub max_turns: u32,
    pub max_steps: usize,
    /// Actions tried per instruction.
    pub max_actions: usize,
    pub max_time: Duration,
    /// Tries of the same action on an unchanged screen, numbers that move by themselves
    /// aside.
    pub max_repeats: u32,
    /// How long after a click or key press whose result nothing shows the screen is read
    /// again before the task goes on without it.
    pub watch: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_turns: 8,
            max_steps: 16,
            max_actions: 48,
            max_time: Duration::from_secs(180),
            max_repeats: 2,
            watch: Duration::from_secs(3),
        }
    }
}

/// Why a task stopped to ask the user what to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stuck {
    TurnLimit(u32),
    StepLimit(usize),
    ActionLimit(usize),
    TimeLimit(Duration),
    Repeated { act: ActId, description: String },
    InvalidReplies(String),
    Model(ModelError),
}

impl fmt::Display for Stuck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stuck::TurnLimit(turns) => write!(
                f,
                "The task is not finished: {turns} model replies in a row got no step done."
            ),
            Stuck::StepLimit(steps) => write!(f, "The plan grew past {steps} steps."),
            Stuck::ActionLimit(actions) => {
                write!(f, "The task is not finished after {actions} actions.")
            }
            Stuck::TimeLimit(time) => {
                write!(
                    f,
                    "The task is not finished after {} seconds.",
                    time.as_secs()
                )
            }
            Stuck::Repeated { description, .. } => {
                write!(f, "The same action keeps changing nothing: {description}.")
            }
            Stuck::InvalidReplies(problem) => {
                write!(
                    f,
                    "The model's reply could not be used twice in a row ({problem})."
                )
            }
            Stuck::Model(error) => write!(f, "The model stopped: {error}."),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The model said done and every step is done or cancelled.
    Done(String),
    /// The model asked the user a question.
    Asked(String),
    /// The user declined an approval; the declined step holds the queue.
    Declined(ApprovalRequest),
    /// Stuck: ask the user what to do.
    Stuck(Stuck),
    /// The user stopped the task. Done steps stay done; nothing else runs.
    Stopped,
}

enum Interrupt {
    Stop(Outcome),
    Correction,
}

enum End {
    Ask(String),
    Done(String),
}

struct Hands<'h> {
    executor: &'h mut dyn Executor,
    observer: &'h mut dyn Observer,
    approver: &'h mut dyn Approver,
    inbox: &'h mut dyn Inbox,
    clock: &'h dyn Clock,
}

/// What a snapshot showed, as hashes only, to compare it with a later one.
#[derive(Clone)]
struct Screen {
    /// The window's title and the focus.
    frame: u64,
    rows: Vec<Row>,
}

#[derive(Clone)]
struct Row {
    id: ControlId,
    /// The row with every number in its name and value taken as the same.
    wording: u64,
    /// Those numbers in order, `None` for zero.
    numbers: Vec<Option<u64>>,
}

/// One number on screen: its row's control and wording, and its place in the row.
type Number = (ControlId, u64, usize);

impl Screen {
    fn of(snapshot: &Snapshot) -> Self {
        let rows = snapshot.controls.iter().map(|row| {
            let mut numbers = Vec::new();
            let name = take_numbers(&row.name, &mut numbers);
            let value = take_numbers(&row.value, &mut numbers);
            Row {
                id: row.id,
                wording: hash(&(&row.role, row.enabled, name, value)),
                numbers,
            }
        });
        Self {
            frame: hash(&(&snapshot.window, snapshot.focus)),
            rows: rows.collect(),
        }
    }

    /// Whether `now` is the same screen, leaving out the numbers that are `moving`. One
    /// that reached zero is never left out: a countdown has run out.
    fn matches(&self, now: &Self, moving: impl Fn(&Number) -> bool) -> bool {
        self.frame == now.frame
            && self.rows.len() == now.rows.len()
            && self.rows.iter().zip(&now.rows).all(|(then, now)| {
                then.id == now.id
                    && then.wording == now.wording
                    && then.numbers.iter().zip(&now.numbers).enumerate().all(
                        |(place, (then, number))| {
                            then == number
                                || number.is_some() && moving(&(now.id, now.wording, place))
                        },
                    )
            })
    }

    /// The numbers that differ from `earlier` in a row worded the same.
    fn changed(&self, earlier: &Self) -> HashSet<Number> {
        let rows = earlier.rows.iter().zip(&self.rows);
        rows.filter(|(then, now)| then.id == now.id && then.wording == now.wording)
            .flat_map(|(then, now)| {
                let numbers = then.numbers.iter().zip(&now.numbers).enumerate();
                numbers
                    .filter(|(_, (then, now))| then != now)
                    .map(|(place, _)| (now.id, now.wording, place))
            })
            .collect()
    }
}

fn hash(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// `text` with each number in it replaced by 0 and added to `numbers`.
fn take_numbers(text: &str, numbers: &mut Vec<Option<u64>>) -> String {
    let mut wording = String::new();
    for part in text.split_inclusive(|c: char| !c.is_ascii_digit()) {
        let rest = part.trim_start_matches(|c: char| c.is_ascii_digit());
        let digits = &part[..part.len() - rest.len()];
        if !digits.is_empty() {
            numbers.push((!digits.bytes().all(|digit| digit == b'0')).then(|| hash(&digits)));
            wording.push('0');
        }
        wording.push_str(rest);
    }
    wording
}

/// The attempts no change was seen for, to tell a retry on the same screen from one on
/// a new screen. A number that moves by itself, such as a clock's, makes no new screen.
#[derive(Default)]
struct Attempts {
    tried: Vec<(String, Screen)>,
    /// The numbers that moved by themselves before each action was first played: one
    /// that starts to move only after the action may be its late effect.
    first: HashMap<String, HashSet<Number>>,
    /// The numbers that moved by themselves before this reply's first action.
    moving: HashSet<Number>,
    /// The latest read of the screen.
    latest: Option<Screen>,
    /// The screen the reply being read was asked for and the read before it, until this
    /// reply's first action.
    shown: Option<(Option<Screen>, Screen)>,
    /// The state each checkbox was last changed to get to, and by which step. Whether it
    /// got there may be unknown (see [`Act::unread`]).
    set: HashMap<ControlId, (Toggled, StepId)>,
    /// A checkbox change held back because it would undo one of those: written again,
    /// it is meant.
    doubted: Option<(ControlId, Toggled)>,
}

impl Attempts {
    /// The screen was read for a prompt.
    fn show(&mut self, screen: Screen) {
        self.shown = Some((self.latest.replace(screen.clone()), screen));
    }

    /// The screen was read right before an action. A number moves by itself when it
    /// changed while the model wrote the reply, with nothing played, and also before
    /// that: a late effect of an action usually changes it once.
    fn look(&mut self, now: &Screen) {
        if let Some((earlier, shown)) = self.shown.take() {
            self.moving = now.changed(&shown);
            if let Some(earlier) = earlier {
                let before = shown.changed(&earlier);
                self.moving.retain(|number| before.contains(number));
            }
        }
        self.latest = Some(now.clone());
    }

    /// The name of the checkbox `op` is for and the step that already changed it to get to
    /// the same state, on a screen that does not show what it came to: another flip could
    /// undo it.
    fn done_unread(&self, op: &Op, now: &Snapshot) -> Option<(String, StepId)> {
        let Op::Toggle {
            control,
            to: Some(to),
        } = *op
        else {
            return None;
        };
        let row = now.control(control)?;
        let (state, step) = *self.set.get(&control)?;
        (state == to && row.toggled().is_none()).then(|| (row.name.clone(), step))
    }

    /// The step whose confirmed checkbox change `op` would undo on the screen `now`
    /// shows, the first time it is written. A small model that does not see it is
    /// finished sets the box back and forth.
    fn undoes(&mut self, op: &Op, now: &Snapshot) -> Option<StepId> {
        let Op::Toggle {
            control,
            to: Some(to),
        } = *op
        else {
            return None;
        };
        let (state, step) = *self.set.get(&control)?;
        let reads = now.control(control)?.toggled();
        (state != to
            && reads.is_none_or(|reads| reads == state)
            && self.doubted.replace((control, to)) != Some((control, to)))
        .then_some(step)
    }

    /// How many attempts at this action were made on the screen `now` shows.
    fn count(&mut self, signature: &str, now: &Screen) -> usize {
        let first = self
            .first
            .entry(signature.to_owned())
            .or_insert_with(|| self.moving.clone());
        let moving = |number: &Number| first.contains(number) && self.moving.contains(number);
        self.tried
            .iter()
            .filter(|(tried, screen)| tried == signature && screen.matches(now, moving))
            .count()
    }
}

/// One task: its instructions, its plan and its budget. `run` drives it until
/// it is done or needs the user; after `instruct` it can run again and keeps
/// the steps already done.
pub struct Task {
    instructions: Vec<String>,
    /// How many of the first instructions Howl wrote itself, such as the steps of a
    /// saved task it finishes. The model reads them; they are never the user's words.
    howls: usize,
    /// Every action asks at least as this does, such as the strictest step left of a
    /// saved task it finishes.
    floor: Impact,
    queue: StepQueue,
    limits: Limits,
    turns: u32,
    /// Replies in a row after which no new action was confirmed.
    stalled: u32,
    /// Confirmed actions when the latest reply was asked for.
    confirmed: usize,
    actions: usize,
    /// Steps added since the latest instruction.
    new_steps: usize,
    invalid_in_row: u32,
    feedback: Option<String>,
    attempts: Attempts,
    started: Option<Duration>,
    /// Set by a new instruction: nothing plays until the next reply has ended,
    /// so the model can replace or cancel queued steps first.
    hold: bool,
    /// A model reply is being read, so more steps may still be added.
    writing: bool,
    /// The control ids of the table the last prompt showed.
    shown: Option<Vec<ControlId>>,
    /// The window each key press without a control was planned in. A key press goes
    /// wherever the focus is, so it runs only in that window.
    planned_in: HashMap<ActId, (Option<u64>, String)>,
    /// How many times the window was looked at for a prompt, whether or not it was
    /// shown: each look replaces the screenshot of the one before.
    looks: u32,
    /// The look each act that points into a screenshot was chosen on: it plays only
    /// before the next look, a model question's answer included.
    pointed_in: HashMap<ActId, u32>,
    /// Actions planned after an action of the same reply that can change the screen,
    /// for the screen it would open, each with the last such action before it.
    guesses: HashMap<ActId, ActId>,
    /// What the user wrote down and ran lately, shown fenced as untrusted data. It is
    /// never one of the instructions, so trusted safety never reads it.
    context: Context,
    /// The latest action played since the reply being read was asked for, with the
    /// screen right before it.
    reply_seen: Option<(ActId, Snapshot)>,
    /// The latest action played since the reply being read was asked for that can
    /// change the screen: anything but typing.
    reply_moved: Option<ActId>,
    /// The latest point action sent, until a prompt shows a screenshot taken after it
    /// of the window it was aimed in that holds every end of it.
    unseen_point: Option<ActId>,
    /// The screen changed by itself while this reply played, so the rest of it is
    /// planned for a screen that is gone.
    replan: bool,
    /// Replies asked for so far, for `sent_in`.
    replies: u32,
    /// The reply each action was sent in and when, since the latest instruction.
    sent_in: HashMap<ActId, (u32, Duration)>,
    /// What already went back to the model once for a look at a result nothing showed
    /// yet, since the latest instruction: an action's signature, or `DONE`; and the advice
    /// that went back with an action aimed at the wrong place to save.
    looked_for: HashSet<String>,
    /// What was sent to the app, for the whole task: a new instruction takes none back.
    deliveries: Deliveries,
    /// The text the user approved as a file name that is not where they asked to save,
    /// and the file-name box they approved it for, since the latest instruction: saving
    /// under it asks nothing more.
    approved_name: Option<(ControlId, String)>,
    /// The window the task started in.
    home: Option<Option<u64>>,
    /// How many instructions there were when an order to close was last carried out: one
    /// order closes one window.
    closed_for: usize,
    /// The program of the window the task started in, by its own file name.
    program: Option<String>,
    /// The results Howl saw for itself.
    proven: Vec<Proven>,
}

/// The file-name box of the Save As dialog on screen and what it holds, if there is one.
type SaveName = Option<(ControlId, Option<String>)>;

/// The entry in [`Task::looked_for`] for a done.
const DONE: &str = "done";
/// The entry in [`Task::looked_for`] for closing a window the user did not ask to close.
const CLOSE: &str = "close";

impl Task {
    pub fn new(instruction: impl Into<String>, limits: Limits) -> Self {
        Self {
            instructions: vec![instruction.into()],
            howls: 0,
            floor: Impact::Routine,
            queue: StepQueue::default(),
            limits,
            turns: 0,
            stalled: 0,
            confirmed: 0,
            actions: 0,
            new_steps: 0,
            invalid_in_row: 0,
            feedback: None,
            attempts: Attempts::default(),
            started: None,
            hold: false,
            writing: false,
            shown: None,
            planned_in: HashMap::new(),
            pointed_in: HashMap::new(),
            looks: 0,
            guesses: HashMap::new(),
            context: Context::default(),
            reply_seen: None,
            reply_moved: None,
            unseen_point: None,
            replan: false,
            replies: 0,
            sent_in: HashMap::new(),
            looked_for: HashSet::new(),
            deliveries: Deliveries::default(),
            approved_name: None,
            home: None,
            closed_for: 0,
            program: None,
            proven: Vec::new(),
        }
    }

    /// The task with the user's notes and recent tasks for its planner.
    pub fn with_context(mut self, context: Context) -> Self {
        self.set_context(context);
        self
    }

    /// Replace the user's notes and recent tasks the planner sees from the next turn.
    pub fn set_context(&mut self, context: Context) {
        self.context = context;
    }

    /// A task that finishes work Howl started, from `context` in Howl's own words, in
    /// which every action asks at least as `floor` does.
    pub fn resume(context: impl Into<String>, floor: Impact, limits: Limits) -> Self {
        Self {
            howls: 1,
            floor,
            ..Self::new(context, limits)
        }
    }

    /// The instructions the user gave, without any Howl wrote itself.
    pub fn user_instructions(&self) -> &[String] {
        &self.instructions[self.howls..]
    }

    /// Whether the task finishes work Howl started.
    pub fn resumes(&self) -> bool {
        self.howls > 0
    }

    pub fn queue(&self) -> &StepQueue {
        &self.queue
    }

    pub fn instructions(&self) -> &[String] {
        &self.instructions
    }

    /// Model replies so far for the latest instruction.
    pub fn turns(&self) -> u32 {
        self.turns
    }

    /// Add the user's answer or a new instruction after `run` returned. Done
    /// steps stay done.
    pub fn instruct(&mut self, text: impl Into<String>) {
        self.add_instruction(text.into());
    }

    /// Take what the user said while the task runs. Nothing planned before it plays.
    fn correct(&mut self, text: String) {
        self.queue.supersede();
        self.add_instruction(text);
    }

    /// Every new instruction, including a correction mid-task, starts the
    /// limits again and lets an action that changed nothing be tried again.
    fn add_instruction(&mut self, text: String) {
        self.instructions.push(text);
        self.hold = true;
        self.turns = 0;
        self.stalled = 0;
        self.actions = 0;
        self.new_steps = 0;
        self.invalid_in_row = 0;
        self.attempts = Attempts::default();
        self.started = None;
        self.sent_in.clear();
        self.looked_for.clear();
        self.approved_name = None;
    }

    pub fn run(&mut self, boundaries: &mut Boundaries<'_>) -> Outcome {
        let Boundaries {
            model,
            executor,
            observer,
            approver,
            inbox,
            clock,
        } = boundaries;
        let mut hands = Hands {
            executor: &mut **executor,
            observer: &mut **observer,
            approver: &mut **approver,
            inbox: &mut **inbox,
            clock: *clock,
        };
        loop {
            self.writing = false;
            let confirmed = self
                .queue
                .acts()
                .iter()
                .filter(|act| matches!(act.state, ActState::Verified(_)))
                .count();
            if self.turns == 0 || confirmed > self.confirmed {
                self.stalled = 0;
            } else {
                self.stalled += 1;
            }
            self.confirmed = confirmed;
            if self.stalled >= self.limits.max_turns {
                return Outcome::Stuck(Stuck::TurnLimit(self.stalled));
            }
            if hands.inbox.stopped() {
                return Outcome::Stopped;
            }
            if let Err(Interrupt::Stop(outcome)) = self.check_time(hands.clock) {
                return outcome;
            }
            if let Some(text) = hands.inbox.poll() {
                self.correct(text);
            }
            self.cancel_guesses();
            let table = hands.observer.snapshot();
            self.attempts.show(Screen::of(&table));
            self.queue.read(&table);
            self.deliveries.saw(&table);
            if self.home.is_none() {
                self.home = Some(table.window_id);
                self.program = hands.observer.program();
            }
            let windows = hands.observer.windows();
            let notes = self
                .context
                .block(Instant::now(), || hands.observer.program());
            let vision = model.sees_images();
            let image = if vision { hands.observer.look() } else { None };
            self.looks += 1;
            if image.is_some()
                && let Some(shown) = hands.observer.shown()
                && self
                    .unseen_point
                    .is_some_and(|point| self.shows(point, shown))
            {
                self.unseen_point = None;
            }
            // An inspect counts once its screenshot is shown, which the request proves
            // only when the model answers it; until then the plan is kept as it was.
            let mut unshown = None;
            if image.is_some() {
                let inspected: Vec<ActId> = self
                    .queue
                    .acts()
                    .iter()
                    .filter(|act| {
                        act.state == ActState::Unverified
                            && matches!(act.action.op, Op::Inspect { .. })
                    })
                    .map(|act| act.action.id)
                    .collect();
                if !inspected.is_empty() {
                    unshown = Some(self.queue.clone());
                }
                for act in inspected {
                    self.queue.confirm(act, "the screenshot was shown".into());
                }
                self.queue.seal_all();
            }
            let plan = self.queue.summary();
            let ids: Vec<ControlId> = table.controls.iter().map(|control| control.id).collect();
            let new_controls: Vec<ControlId> = match &self.shown {
                Some(shown) => ids
                    .iter()
                    .copied()
                    .filter(|id| !shown.contains(id))
                    .collect(),
                None => Vec::new(),
            };
            self.shown = Some(ids);
            let blocked = match self.queue.next() {
                Next::Held(step) => Some(Blocked::Held(step)),
                Next::Waiting(step) if self.queue.step(step).is_some_and(|s| s.acts.is_empty()) => {
                    Some(Blocked::Empty(step))
                }
                Next::Waiting(_) | Next::Run(_) | Next::Idle => None,
            };
            let retry_without_keys = match blocked {
                Some(Blocked::Held(step)) => {
                    self.queue.step(step).and_then(|s| s.acts.last().copied())
                }
                _ => None,
            }
            .and_then(|act| self.queue.act(act))
            .is_some_and(|act| {
                act.state == ActState::Unverified && matches!(act.action.op, Op::Press { .. })
            });
            let prompt = prompt::build(&TurnInput {
                instructions: &self.instructions,
                snapshot: &table,
                new_controls: &new_controls,
                plan: &plan,
                feedback: self.feedback.as_deref(),
                next_step: self.queue.next_step_id(),
                next_act: self.queue.next_act_id(),
                blocked,
                retry_without_keys,
                lookahead: !model.follows_grammar(),
                windows: &windows,
                notes: notes.as_deref(),
                vision,
                image: image.as_ref(),
            });
            // Reading the screen can take a while: a stop during the read sends nothing.
            if hands.inbox.stopped() {
                if let Some(queue) = unshown {
                    self.queue = queue;
                }
                return Outcome::Stopped;
            }
            self.feedback = None;
            self.turns += 1;
            self.replies += 1;
            self.reply_seen = None;
            self.reply_moved = None;
            self.replan = false;

            self.queue.begin_reply();
            let mut parser = ReplyParser::new();
            let mut stream = model.reply(&prompt);
            self.writing = true;
            let mut stream_ended = false;
            let mut end = None;
            let mut error: Option<LineError> = None;
            let mut corrected = false;
            let mut acts = 0;
            let mut opener = None;
            'reading: loop {
                while let Some(item) = parser.next_record() {
                    let parsed = match item {
                        Ok(parsed) => parsed,
                        Err(line_error) => {
                            error = Some(line_error);
                            break 'reading;
                        }
                    };
                    match parsed.record {
                        Record::Ask(question) => {
                            end = Some(End::Ask(question));
                            break 'reading;
                        }
                        Record::Done(summary) => {
                            end = Some(End::Done(summary));
                            break 'reading;
                        }
                        record => {
                            if matches!(record, Record::Act(_)) {
                                acts += 1;
                                if acts > ACTS_PER_REPLY {
                                    error = Some(LineError {
                                        line: parsed.line,
                                        problem: format!(
                                            "a reply holds at most {ACTS_PER_REPLY} actions; the next reply goes on from here"
                                        ),
                                    });
                                    break 'reading;
                                }
                            }
                            let new_step = match &record {
                                Record::Step { id, .. } => self.queue.step(*id).is_none(),
                                Record::Act(action) => self.queue.step(action.step).is_none(),
                                _ => false,
                            };
                            if new_step && self.new_steps >= self.limits.max_steps {
                                return Outcome::Stuck(Stuck::StepLimit(self.limits.max_steps));
                            }
                            if let Record::Act(Action {
                                op: Op::Type { text, .. },
                                ..
                            }) = &record
                                && safety::reads_as_keys(text)
                                && !safety::written(text, self.user_instructions())
                            {
                                error = Some(LineError {
                                    line: parsed.line,
                                    problem: format!(
                                        "{text:?} is a key, not text to type; use press for keys"
                                    ),
                                });
                                break 'reading;
                            }
                            let refused = match &record {
                                Record::Act(action) => unseen(&action.op, vision, image.as_ref()),
                                _ => None,
                            };
                            if let Err(problem) =
                                refused.map_or_else(|| self.queue.apply(&record, &table), Err)
                            {
                                error = Some(LineError {
                                    line: parsed.line,
                                    problem,
                                });
                                break 'reading;
                            }
                            if new_step {
                                self.new_steps += 1;
                            }
                            if let Record::Act(action) = &record {
                                if let Some(opener) = opener {
                                    self.guesses.insert(action.id, opener);
                                }
                                if !matches!(action.op, Op::Type { .. }) {
                                    opener = Some(action.id);
                                }
                            }
                            if let Record::Act(action) = &record
                                && points_into_screenshot(&action.op)
                            {
                                self.pointed_in.insert(action.id, self.looks);
                            }
                            if let Record::Act(action) = &record
                                && matches!(action.op, Op::Press { control: None, .. })
                            {
                                self.planned_in
                                    .insert(action.id, (table.window_id, table.window.clone()));
                            }
                        }
                    }
                    if !self.hold {
                        match self.play_ready(&mut hands) {
                            Ok(()) if self.replan => break 'reading,
                            Ok(()) => {}
                            Err(Interrupt::Stop(outcome)) => return outcome,
                            Err(Interrupt::Correction) => {
                                corrected = true;
                                break 'reading;
                            }
                        }
                    }
                }
                if stream_ended {
                    break;
                }
                if hands.inbox.stopped() {
                    if let Some(queue) = unshown.take() {
                        self.queue = queue;
                    }
                    return Outcome::Stopped;
                }
                match stream.next() {
                    Some(Ok(chunk)) => {
                        unshown = None;
                        parser.push(&chunk);
                    }
                    Some(Err(error)) => {
                        if let Some(queue) = unshown.take() {
                            self.queue = queue;
                        }
                        return Outcome::Stuck(Stuck::Model(error));
                    }
                    None => {
                        if let Some(queue) = unshown.take() {
                            self.queue = queue;
                        }
                        parser.finish();
                        stream_ended = true;
                    }
                }
                if let Err(Interrupt::Stop(outcome)) = self.check_time(hands.clock) {
                    return outcome;
                }
            }
            drop(stream);
            self.writing = false;
            // A cut-off or rejected reply leaves the step it was writing open,
            // so the next reply can still add to it; steps before it are done.
            self.queue.seal_all();

            if corrected {
                continue;
            }
            if let Some(error) = error {
                self.invalid_in_row += 1;
                if self.invalid_in_row >= 2 {
                    return Outcome::Stuck(Stuck::InvalidReplies(error.problem));
                }
                self.feedback = Some(error.feedback());
                continue;
            }
            self.invalid_in_row = 0;
            self.queue.close();
            if let Some(End::Ask(question)) = end {
                self.queue.seal_all();
                // A correction given during the reply is kept as an instruction, so
                // the turn after the answer carries it: it never answers the question.
                if let Some(text) = hands.inbox.poll() {
                    self.correct(text);
                }
                return Outcome::Asked(question);
            }
            self.hold = false;
            match self.play_ready(&mut hands) {
                Ok(()) => {}
                Err(Interrupt::Stop(outcome)) => return outcome,
                Err(Interrupt::Correction) => continue,
            }
            self.queue.seal_all();
            self.cancel_guesses();
            if let Some(End::Done(summary)) = end {
                let refusal = self
                    .queue
                    .done_refusal()
                    .or_else(|| self.unseen_result())
                    .or_else(|| self.late_result(&mut hands));
                if hands.inbox.stopped() {
                    return Outcome::Stopped;
                }
                // A correction given during the reply gets the model one more turn
                // with it before the task can finish.
                if let Some(text) = hands.inbox.poll() {
                    self.correct(text);
                    continue;
                }
                match refusal {
                    None => return Outcome::Done(summary),
                    Some(refusal) => self.feedback = Some(refusal),
                }
            }
        }
    }

    fn check_time(&mut self, clock: &dyn Clock) -> Result<(), Interrupt> {
        let now = clock.now();
        let started = *self.started.get_or_insert(now);
        if now.saturating_sub(started) >= self.limits.max_time {
            return Err(Interrupt::Stop(Outcome::Stuck(Stuck::TimeLimit(
                self.limits.max_time,
            ))));
        }
        Ok(())
    }

    /// Play every action that is ready, in plan order, until the queue is
    /// empty or held, or the user speaks.
    fn play_ready(&mut self, hands: &mut Hands<'_>) -> Result<(), Interrupt> {
        while let Next::Run(act) = self.queue.next() {
            if hands.inbox.stopped() {
                return Err(Interrupt::Stop(Outcome::Stopped));
            }
            if let Some(text) = hands.inbox.poll() {
                self.correct(text);
                return Err(Interrupt::Correction);
            }
            self.check_time(hands.clock)?;
            if self.unfounded(act) {
                self.queue.drop_guess(act);
                continue;
            }
            if self.actions >= self.limits.max_actions {
                return Err(Interrupt::Stop(Outcome::Stuck(Stuck::ActionLimit(
                    self.limits.max_actions,
                ))));
            }
            self.actions += 1;
            self.play(act, hands)?;
        }
        Ok(())
    }

    /// Whether `act` is a guess whose screen-changing action was not seen to work.
    fn unfounded(&self, act: ActId) -> bool {
        self.guesses.get(&act).is_some_and(|opener| {
            !matches!(self.queue.act(act), Some(act) if matches!(act.action.op, Op::Wait { .. }))
                && !matches!(
                    self.queue.act(*opener).map(|opener| &opener.state),
                    Some(ActState::Verified(_))
                )
        })
    }

    /// Why a done must wait for a look at the screen: the last action this reply played
    /// can change the screen, so the model wrote done before it saw what that action led to.
    fn unseen_result(&self) -> Option<String> {
        let act = self.reply_moved?;
        let pixels = if self.unseen_point == Some(act) {
            format!(" Act {act} changed pixels: inspect to see them first.")
        } else {
            String::new()
        };
        Some(format!(
            "Not done yet: you said done before seeing the screen act {act} led to. If this screen shows every step's goal, say done alone; if not, go on.{pixels}"
        ))
    }

    /// The latest click or key press whose result nothing shows, unless it opened a
    /// dialog: then what it did is on screen.
    fn pending(&self) -> Option<&Act> {
        self.queue
            .unresolved()
            .rfind(|act| act.action.op.only_seen_to_respond())
            .filter(|act| !act.opened)
    }

    /// Read the screen again, sending nothing, until it is no longer the one the model saw
    /// or the watch after `act` is over. Whether it changed: a reason to look again, never
    /// a proof. Numbers alone, such as a clock's, are no change.
    fn watch(&self, act: ActId, hands: &mut Hands<'_>) -> bool {
        // What this reply played changed the screen itself, so then watch from here.
        let seen = match (&self.reply_seen, &self.attempts.latest) {
            (None, Some(shown)) => shown.clone(),
            _ => Screen::of(&hands.observer.snapshot()),
        };
        let sent = self.sent_in.get(&act).map(|(_, at)| *at);
        let until = sent.map(|at| at + self.limits.watch);
        loop {
            if hands.inbox.stopped() {
                return false;
            }
            if !seen.matches(&Screen::of(&hands.observer.snapshot()), |_| true) {
                return true;
            }
            if until.is_none_or(|until| hands.clock.now() >= until) || !hands.observer.pause() {
                return false;
            }
        }
    }

    /// Why a done must wait for one more look: the screen changed after the model looked,
    /// while the result of an action was still unknown.
    fn late_result(&mut self, hands: &mut Hands<'_>) -> Option<String> {
        let act = self.pending()?.action.id;
        if self.looked_for.contains(DONE) || !self.watch(act, hands) {
            return None;
        }
        self.looked_for.insert(DONE.to_owned());
        Some(format!(
            "Not done yet: the screen changed after you looked, and the result of act {act} was not known. If this screen shows every step's goal, say done alone; if not, go on."
        ))
    }

    /// The click or key press sent in an earlier reply that `action`, aimed at its
    /// control, repeats or whose window it leaves, while nothing shows what that one led
    /// to, whether the app was seen to take it or not. None for actions planned together,
    /// for a key that moves one step further, and for one the model planned again after a
    /// look. `repeated` is the action it does over again whatever was sent in between.
    fn too_soon(&self, action: &Action, repeated: Option<ActId>) -> Option<ActId> {
        let signature = action.op.signature();
        let earlier = repeated.or_else(|| {
            let pending = self.pending()?;
            let repeats = pending.action.op.signature() == signature && !action.op.steps();
            (leaves(&action.op) || repeats).then_some(pending.action.id)
        })?;
        let (reply, _) = self.sent_in.get(&earlier)?;
        (*reply != self.replies && !self.looked_for.contains(&signature)).then_some(earlier)
    }

    /// The action `action` would do over again on the screen `now` shows, more often than
    /// the user asked for.
    fn repeated(&self, action: &Action, now: &Snapshot) -> Option<ActId> {
        self.deliveries
            .repeats(action, now, self.user_instructions())
    }

    /// Whether the user asked for the close, when `action` works a control that closes the
    /// window on the screen `now` shows. An order covers one close, of the window the task
    /// started in. Closing a dialog the task opened is a step like any other.
    fn closes(
        &self,
        action: &Action,
        now: &Snapshot,
        observer: &mut dyn Observer,
    ) -> Option<(Closer, Asked)> {
        let name = |id: ControlId| now.control(id).map(|row| row.name.as_str());
        let name = match &action.op {
            Op::Click { control }
            | Op::Double { control }
            | Op::Toggle { control, .. }
            | Op::Select { control, .. } => name(*control),
            // Enter always asks.
            Op::Press { control, keys } if keys == "space" => control.or(now.focus).and_then(name),
            Op::Point {
                pointer: Pointer::Click | Pointer::Double,
                what,
                ..
            } => Some(what.as_str()),
            _ => None,
        };
        let closer = closing::closer(name?).filter(|_| !self.deliveries.in_dialog(now))?;
        let ordered = self.closed_for < self.instructions.len()
            && now.window_id.is_some()
            && self.home == Some(now.window_id)
            && self.user_instructions().last().is_some_and(|latest| {
                closing::ordered(latest, closer, observer.program().as_deref())
            });
        let asked = match ordered {
            true => Asked::Ordered,
            false => closing::said(&self.instructions),
        };
        Some((closer, asked))
    }

    /// What is wrong with `action` as to where the user asked to save, by what the real
    /// Save As dialog on the screen `now` shows holds, and that dialog's file-name box.
    /// Nothing when they named no place.
    fn misplaced(
        &self,
        action: &Action,
        now: &Snapshot,
        observer: &mut dyn Observer,
    ) -> Option<(Option<Misplaced>, SaveName)> {
        let saves = || {
            let named = |name: &str| commands::same_name(name, "Save");
            match &action.op {
                Op::Click { control } | Op::Double { control } => {
                    now.control(*control).is_some_and(|row| named(&row.name))
                }
                Op::Point {
                    pointer: Pointer::Click | Pointer::Double,
                    what,
                    ..
                } => what.to_lowercase().contains("save"),
                Op::Press { keys, .. } => keys == "enter" || keys == "alt+s",
                _ => false,
            }
        };
        if !matches!(action.op, Op::Type { .. }) && !saves() {
            return None;
        }
        let said = self.user_instructions();
        let destination = Destination::asked(said)?;
        let name = observer.save_name();
        let wrong = match &action.op {
            Op::Type { control, text } if name.as_ref().is_some_and(|(id, _)| id == control) => {
                destination.typed_as_name(text)
            }
            Op::Type { control, text } => {
                let row = now.control(*control);
                let labelled = row.is_some_and(|row| commands::same_name(&row.name, "File name"));
                destination.typed_elsewhere(text, labelled, said)
            }
            _ => {
                let (control, held) = name.clone()?;
                let held = held.unwrap_or_default();
                let approved = self
                    .approved_name
                    .as_ref()
                    .is_some_and(|(at, name)| *at == control && *name == held);
                destination.saved_as(&held).filter(|_| !approved)
            }
        };
        Some((wrong, name))
    }

    /// Whether a screenshot showing `shown`, a window and part of its client area, shows
    /// where point action `point` acted: the window it was aimed in, holding every end.
    fn shows(&self, point: ActId, (window, area): (Option<u64>, Area)) -> bool {
        self.queue
            .act(point)
            .and_then(|act| act.aim.as_ref())
            .is_some_and(|aim| {
                aim.window == window
                    && !aim.ends.is_empty()
                    && aim.ends.iter().all(|end| {
                        (area.x..area.x + area.width).contains(&end.at.x)
                            && (area.y..area.y + area.height).contains(&end.at.y)
                    })
            })
    }

    /// The latest point action whose result no screenshot shown to the model has
    /// shown since: a done after it is not confirmed.
    pub fn unseen_point(&self) -> Option<&Act> {
        self.queue.act(self.unseen_point?)
    }

    /// Note that Howl saw `act` come to `proof`, and tell the model: `seen` is what the plan
    /// says of it.
    fn prove(&mut self, act: ActId, proof: Proof, seen: String) -> ActState {
        self.proven.push(Proven {
            act,
            given: self.user_instructions().len(),
            proof,
        });
        self.feedback = Some(format!(
            "Howl checked act {act}: {seen}. If that is all the user asked for, say done; if not, go on."
        ));
        ActState::Verified(seen)
    }

    /// Whether `window` is gone, given until the watch after `sent` is over.
    fn gone(&self, window: u64, sent: Duration, hands: &mut Hands<'_>) -> bool {
        loop {
            if hands.observer.window_gone(window) {
                return true;
            }
            let over = hands.clock.now() >= sent + self.limits.watch;
            if over || hands.inbox.stopped() || !hands.observer.pause() {
                return false;
            }
        }
    }

    /// What Howl saw for itself of the task's result, in its own words. None when it saw no
    /// such result.
    pub fn saw(&self) -> Option<&'static str> {
        let any = |saved| {
            self.proven
                .iter()
                .any(|proven| matches!(proven.proof, Proof::Saved { .. }) == saved)
        };
        match (any(true), any(false)) {
            (true, true) => Some("Howl saw the file saved and the window closed"),
            (true, false) => Some("Howl saw the file saved"),
            (false, true) => Some("Howl saw the window close"),
            (false, false) => None,
        }
    }

    /// Why a done is not proven when every action of the task is settled: Howl saw a result,
    /// but not that it is all the user asked for, or saw none of what they ordered in so many
    /// words. None for a task that rests on no such result and no such order, and for one
    /// that sent nothing for a save that names no file.
    pub fn unproven(&self) -> Option<String> {
        let program = self.program.as_deref();
        let said = self.user_instructions();
        let Some(last) = self.proven.last() else {
            let orders: Option<Vec<Order>> = said
                .iter()
                .map(|line| Order::folded(line, program))
                .collect();
            let orders = orders.filter(|orders| !orders.is_empty() && !self.resumes());
            let checked = |order: &Order| order.close || matches!(order.save, Some(Some(_)));
            let sent = self.queue.sent().next().is_some();
            let unseen = orders.is_some_and(|orders| sent || orders.iter().any(checked));
            return unseen.then(|| "Howl did not see that happen".to_owned());
        };
        let orders: Option<Vec<Order>> = said
            .iter()
            .map(|line| Order::exact(line, program))
            .collect();
        let orders = orders.filter(|orders| !orders.is_empty() && !self.resumes());
        if orders.is_some_and(|orders| proof::is_all(&orders, &self.proven, &self.queue)) {
            return None;
        }
        let action = &self.queue.act(last.act)?.action;
        let did = match last.proof {
            Proof::Saved { .. } => "save a file",
            Proof::Closed { .. } => "close the window",
        };
        Some(format!(
            "Howl saw the {} in step {} {did}, not whether that is all you asked for",
            action.op.verb(),
            action.step
        ))
    }

    /// What shows that a toggle has nothing left to do: its checkbox reads as wanted.
    fn already_set(op: &Op, now: &Snapshot) -> Option<String> {
        let Op::Toggle {
            control,
            to: Some(to),
        } = op
        else {
            return None;
        };
        let row = now.control(*control)?;
        (row.toggled() == Some(*to)).then(|| format!("\"{}\" is already {}", row.name, to.name()))
    }

    /// Confirm `act` by what is already on screen, and tell the model it was not sent.
    fn send_nothing(&mut self, act: ActId, seen: String) {
        self.feedback = Some(format!(
            "{seen}, so act {act} sent nothing. If the task is finished, say done."
        ));
        self.queue.record(act, ActState::Verified(seen));
    }

    /// What `action`, `seen` to work, came to: for a checkbox, what it reads as now. One
    /// that cannot be read is only seen to change, not to be as asked.
    fn came_to(&mut self, action: &Action, seen: String, observer: &mut dyn Observer) -> ActState {
        if let Op::Toggle { control, to } = action.op {
            if let Some(state) = toggled(control, to, observer) {
                return state;
            }
            if to.is_some() {
                self.queue.leave_unread(action.id);
            }
        }
        ActState::Verified(seen)
    }

    /// Leave `act` out of the plan unsent, and tell the model why on its next turn.
    fn hold_back(&mut self, act: ActId, why: String) {
        self.feedback = Some(why);
        self.queue.drop_guess(act);
        self.reply_moved = Some(act);
        self.replan = true;
    }

    /// The screen changed by itself before `act` played: stop the rest of the reply.
    fn stop_for_new_plan(&mut self, act: ActId) {
        self.queue.replan(
            act,
            format!(
                "the screen changed by itself before act {act} played; plan again from this screen"
            ),
        );
        self.replan = true;
    }

    /// Drop the guesses held behind a step that did not work.
    fn cancel_guesses(&mut self) {
        let guesses = &self.guesses;
        self.queue.cancel_guesses(|act| guesses.contains_key(&act));
    }

    fn play(&mut self, act: ActId, hands: &mut Hands<'_>) -> Result<(), Interrupt> {
        let mut action = self
            .queue
            .act(act)
            .expect("queued act exists")
            .action
            .clone();
        self.queue.seal_before(action.step);
        let mut before = hands.observer.snapshot();
        let named = action
            .name
            .as_ref()
            .map(|name| named(&action.op, name, &before));
        if let Some(Ok(control)) = named {
            action.op.aim(control);
        }
        self.deliveries.saw(&before);
        if hands.observer.can_pause()
            && let Some(pending) = self.too_soon(&action, self.repeated(&action, &before))
        {
            let changed = self.watch(pending, hands);
            if hands.inbox.stopped() {
                return Err(Interrupt::Stop(Outcome::Stopped));
            }
            if let Some(text) = hands.inbox.poll() {
                self.correct(text);
                return Err(Interrupt::Correction);
            }
            // A next step in another window goes on when there is nothing new to see here.
            if changed || !leaves(&action.op) {
                self.looked_for.insert(action.op.signature());
                self.queue.replan(
                    act,
                    format!(
                        "act {pending} was sent and its result is not known yet: look for it on this screen first, and write this {} again only if the instruction needs it",
                        action.op.verb()
                    ),
                );
                self.replan = true;
                return Ok(());
            }
            before = hands.observer.snapshot();
        }
        let screen = Screen::of(&before);
        self.attempts.look(&screen);
        if let Some((previous, seen)) = &self.reply_seen
            && self.guesses.get(&act) != Some(previous)
            && moved_on(seen, &before)
        {
            self.stop_for_new_plan(act);
            return Ok(());
        }
        match named {
            Some(Ok(control)) => self.queue.aim(act, control),
            Some(Err(problem)) => {
                self.queue.record(act, ActState::Failed(problem));
                return Ok(());
            }
            None => {}
        }
        if let Some(problem) = unusable_target(&action.op.controls(), &before) {
            self.queue.record(act, ActState::Failed(problem));
            return Ok(());
        }
        if self
            .planned_in
            .get(&act)
            .is_some_and(|planned| !same_window(planned, &before))
        {
            self.queue.record(
                act,
                ActState::Failed(format!(
                    "the window is now \"{}\", not the one this key press was planned for",
                    before.window
                )),
            );
            return Ok(());
        }

        if self
            .pointed_in
            .get(&act)
            .is_some_and(|look| *look != self.looks)
        {
            self.queue.record(
                act,
                ActState::Failed(
                    "it points into an earlier screenshot; point again into this one".into(),
                ),
            );
            return Ok(());
        }

        let signature = action.op.signature();
        if self.attempts.count(&signature, &screen) >= self.limits.max_repeats as usize {
            return Err(Interrupt::Stop(Outcome::Stuck(Stuck::Repeated {
                act,
                description: safety::describe(&action, &before),
            })));
        }

        if let Some(seen) = Self::already_set(&action.op, &before) {
            self.attempts.tried.push((signature, screen));
            self.send_nothing(act, seen);
            return Ok(());
        }

        if let Some((name, step)) = self.attempts.done_unread(&action.op, &before) {
            self.attempts.tried.push((signature, screen));
            self.hold_back(
                act,
                format!(
                    "Howl cannot read \"{name}\", and step {step} already changed it, so act {act} sent nothing: it could undo that. Go on with the rest of the task, ask the user, or say done."
                ),
            );
            return Ok(());
        }

        if let Some(step) = self.attempts.undoes(&action.op, &before) {
            self.hold_back(
                act,
                format!(
                    "act {act} would undo step {step}, so nothing was sent. If the task is finished, say done; if you mean it, write it again."
                ),
            );
            return Ok(());
        }

        let (misplaced, save_name) = self
            .misplaced(&action, &before, hands.observer)
            .unwrap_or_default();
        if let Some(advice) = misplaced.and_then(Misplaced::advice)
            && self.looked_for.insert(advice.to_owned())
        {
            self.queue
                .replan(act, format!("act {act} was not sent: {advice}"));
            self.replan = true;
            return Ok(());
        }

        let mut request =
            safety::approval_for(&action, &before, self.user_instructions(), self.floor);
        if misplaced.is_some() {
            let impact = match action.op {
                Op::Type { .. } => Impact::Unrequested,
                _ => Impact::Routine,
            };
            let request = request.get_or_insert_with(|| safety::request(&action, &before, impact));
            if request.impact == Impact::Routine {
                request.impact = impact;
            }
            request.misplaced = true;
        }
        if self.repeated(&action, &before).is_some() {
            request
                .get_or_insert_with(|| safety::request(&action, &before, Impact::Routine))
                .repeats = true;
        }
        // Last, so that a question asked for another reason is never put off.
        let close = self.closes(&action, &before, hands.observer);
        if let Some((closer, asked @ (Asked::No | Asked::Unclear))) = close {
            if asked == Asked::No && request.is_none() && self.looked_for.insert(CLOSE.to_owned()) {
                self.hold_back(
                    act,
                    format!(
                        "act {act} was not sent: the user did not ask to close this window. If everything they asked for is done, say done; if not, go on without closing it."
                    ),
                );
                return Ok(());
            }
            request
                .get_or_insert_with(|| safety::request(&action, &before, Impact::Routine))
                .closes = Some(closer == Closer::All);
        }
        if let Some(request) = request {
            if hands.approver.approve(&request) == Approval::Declined {
                self.queue.record(act, ActState::Declined);
                return Err(Interrupt::Stop(Outcome::Declined(request)));
            }
            let now = hands.observer.snapshot();
            let moved = moved_on(&before, &now);
            if safety::describe(&action, &now) != request.description
                || unusable_target(&action.op.controls(), &now).is_some()
                || self
                    .planned_in
                    .get(&act)
                    .is_some_and(|planned| !same_window(planned, &now))
            {
                let reason = "the screen changed while waiting for approval".to_owned();
                self.queue.record(act, ActState::Failed(reason.clone()));
                if moved {
                    self.queue.replan(act, reason);
                    self.replan = true;
                }
                return Ok(());
            }
            if moved {
                self.stop_for_new_plan(act);
                return Ok(());
            }
            if let Op::Type { control, text } = &action.op
                && request.misplaced
                && save_name.as_ref().is_some_and(|(id, _)| id == control)
            {
                self.approved_name = Some((*control, text.clone()));
            }
            before = now;
            if let Some(seen) = Self::already_set(&action.op, &before) {
                self.send_nothing(act, seen);
                return Ok(());
            }
        }

        let (number, steps, goal) = self.progress(action.step);
        hands.executor.progress(number, steps, &goal);
        self.reply_seen = Some((act, before.clone()));
        // Opening a menu again does nothing twice.
        let opens_menu =
            matches!(&action.op, Op::Click { control } if hands.observer.opens_menu(*control));
        let typed = matches!(action.op, Op::Type { .. });
        let held = save_name.filter(|_| !typed).map(|(_, held)| held);
        hands.executor.saves_under(held);
        let sent = hands.clock.now();
        let name_box = match action.op {
            Op::Click { .. } | Op::Double { .. } => hands.observer.save_name().map(|(id, _)| id),
            _ => None,
        };
        let execution = hands.executor.execute(&action, &before);
        // A correction given while the action was outlined wins: it does not run on
        // the old plan, and the next turn drops it as it takes the correction.
        if hands.executor.corrected() {
            return Err(Interrupt::Correction);
        }
        if close.is_some() {
            self.closed_for = self.instructions.len();
        }
        if !matches!(execution, Execution::AlreadySet(_) | Execution::Failed(_)) {
            self.queue.send(act, before.window_id, opens_menu);
            self.sent_in.insert(act, (self.replies, hands.clock.now()));
            let given = self.user_instructions().len();
            if !opens_menu {
                self.deliveries.sent(&action, &before, given);
            }
            if !matches!(action.op, Op::Type { .. }) {
                self.reply_moved = Some(act);
            }
            if matches!(action.op, Op::Point { .. }) {
                self.unseen_point = Some(act);
            }
        }
        if let Some(aim) = hands.executor.aimed() {
            self.queue.aim_point(act, aim);
        }
        let performed = execution == Execution::Performed;
        let mut state = match execution {
            Execution::AlreadySet(seen) => {
                self.send_nothing(act, seen);
                return Ok(());
            }
            Execution::Failed(reason) | Execution::Unfinished(reason) => ActState::Failed(reason),
            Execution::Performed => match hands.observer.evidence(&action, &before) {
                Evidence::Changed(seen) => self.came_to(&action, seen, hands.observer),
                Evidence::Saved { path, named } => {
                    self.queue.prove(act, name_box);
                    let name = path.rsplit(['\\', '/']).next().unwrap_or_default();
                    // A name Howl did not type there may be private.
                    let typed = self.queue.sent().any(|sent| {
                        sent.led_to == Some(act)
                            && matches!(&sent.action.op, Op::Type { control, text }
                                if Some(*control) == name_box && *text == named)
                    });
                    let seen = match typed {
                        true => format!("saved {name:?}"),
                        false => "saved a file".to_owned(),
                    };
                    self.prove(act, Proof::Saved { path, named }, seen)
                }
                Evidence::Opened(seen) => {
                    self.queue.open_dialog(act);
                    self.deliveries.opened(&before);
                    self.came_to(&action, seen, hands.observer)
                }
                Evidence::NoChange | Evidence::Unknown => ActState::Unverified,
            },
        };
        if let Some((_, asked)) = close
            && performed
            && !self.queue.act(act).is_some_and(|act| act.opened)
            && before
                .window_id
                .is_some_and(|window| self.gone(window, sent, hands))
        {
            let ordered = asked == Asked::Ordered;
            self.queue.prove(act, None);
            state = self.prove(act, Proof::Closed { ordered }, "the window closed".into());
        }
        if let ActState::Verified(seen) = &state {
            self.deliveries.changed(&action, seen, &before);
        }
        if !matches!(state, ActState::Verified(_)) {
            self.attempts.tried.push((signature, screen));
        } else if let Op::Toggle {
            control,
            to: Some(to),
        } = action.op
        {
            self.attempts.set.insert(control, (to, action.step));
            self.attempts.doubted = None;
        }
        self.queue.record(act, state);
        Ok(())
    }
}

impl Task {
    /// Where `step` stands in the plan, cancelled steps left out. The length is
    /// known only once the reply that writes the plan has ended.
    fn progress(&self, step: StepId) -> (usize, Option<usize>, String) {
        let live: Vec<_> = self
            .queue
            .steps()
            .iter()
            .filter(|s| s.state != StepState::Cancelled)
            .collect();
        let index = live.iter().position(|s| s.id == step).unwrap_or(0);
        let goal = live.get(index).map(|s| s.goal.clone()).unwrap_or_default();
        let steps = (!self.writing).then_some(live.len());
        (index + 1, steps, goal)
    }
}

/// What a changed checkbox came to, as it reads now: not done while it reads other than
/// `to`, as one step of a three-state box may leave it. `None` when it cannot be read.
fn toggled(
    control: ControlId,
    to: Option<Toggled>,
    observer: &mut dyn Observer,
) -> Option<ActState> {
    let now = observer.snapshot();
    let row = now.control(control)?;
    let state = row.toggled()?;
    let reads = format!("\"{}\" is now {}", row.name, state.name());
    Some(match to {
        Some(to) if to != state => ActState::Failed(format!(
            "{reads}, not {}; toggle it again to go on",
            to.name()
        )),
        _ => ActState::Verified(reads),
    })
}

/// Whether `op` may leave the window the task works in.
fn leaves(op: &Op) -> bool {
    matches!(op, Op::Open { .. } | Op::Switch { .. })
}

/// Whether `op` names pixels of the screenshot it was chosen on.
fn points_into_screenshot(op: &Op) -> bool {
    matches!(
        op,
        Op::Point { .. } | Op::Inspect { area: Some(_) } | Op::Copy { .. }
    )
}

/// Why a point or inspect action cannot be planned: the model does not see images, or
/// the screenshot it points into was not shown this turn or does not hold the point.
fn unseen(op: &Op, vision: bool, image: Option<&Image>) -> Option<String> {
    if !op.sees() {
        return None;
    }
    if !vision {
        return Some(format!(
            "\"{}\" needs a model that sees the screen",
            op.verb()
        ));
    }
    let points = match op {
        Op::Point {
            at,
            pointer: Pointer::Drag(to),
            ..
        } => vec![*at, *to],
        Op::Point { at, .. } => vec![*at],
        Op::Inspect { area: Some(area) } | Op::Copy { area } => vec![Point {
            x: area.x,
            y: area.y,
        }],
        _ => return None,
    };
    let Some(image) = image else {
        return Some("no screenshot was shown this turn; write inspect first".into());
    };
    points
        .into_iter()
        .find(|point| point.x >= image.width || point.y >= image.height)
        .map(|point| {
            format!(
                "point {},{} is outside the {}x{} screenshot",
                point.x, point.y, image.width, image.height
            )
        })
}

/// The one control on `table` named `name` among the controls `op` works on: a text
/// field or document for typing, a checkbox for a toggle, any other control for a
/// click. The name must match exactly, ignoring case, spacing, an access-key `&` and
/// trailing punctuation; no or several matches is an error.
fn named(op: &Op, name: &str, table: &Snapshot) -> Result<ControlId, String> {
    let works_on = |role: &str| match op {
        Op::Type { .. } => matches!(role, "edit" | "document"),
        Op::Toggle { .. } => role == "checkbox",
        Op::Focus { .. } => true,
        _ => !matches!(role, "edit" | "document" | "checkbox"),
    };
    let found: Vec<ControlId> = table
        .controls
        .iter()
        .filter(|row| works_on(&row.role) && commands::same_name(&row.name, name))
        .map(|row| row.id)
        .collect();
    match found.as_slice() {
        [control] => Ok(*control),
        [] => Err(format!("no control named {name:?} is on screen")),
        found => Err(format!(
            "{} controls are named {name:?}; use the id of the one you mean",
            found.len()
        )),
    }
}

fn unusable_target(controls: &[u32], snapshot: &Snapshot) -> Option<String> {
    controls.iter().find_map(|&id| match snapshot.control(id) {
        None => Some(format!("control {id} is no longer on screen")),
        Some(row) if !row.enabled => Some(format!("control {id} is disabled")),
        Some(_) => None,
    })
}

/// Whether the screen is no longer the one `seen` read: another window, or controls
/// came or went. A control that only renamed itself, such as a clock, is the same screen.
fn moved_on(seen: &Snapshot, now: &Snapshot) -> bool {
    let ids = |snapshot: &Snapshot| {
        let mut ids: Vec<ControlId> = snapshot.controls.iter().map(|control| control.id).collect();
        ids.sort_unstable();
        ids
    };
    !same_window(&(seen.window_id, seen.window.clone()), now) || ids(seen) != ids(now)
}

/// Whether `now` is the window a key press was planned in: the same window handle
/// when both are known, else the same title.
fn same_window((id, title): &(Option<u64>, String), now: &Snapshot) -> bool {
    match (id, now.window_id) {
        (Some(id), Some(now_id)) => *id == now_id,
        _ => *title == now.window,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::{
        boundary::Control,
        fakes::{FakeClock, FakeScreen, ScriptedApprover, ScriptedInbox, ScriptedModel, trace},
    };
    use std::{cell::RefCell, rc::Rc};

    const BUTTON: ControlId = 21;
    const OPEN: ControlId = 22;
    /// A label with this id is the window's title.
    const TITLE: ControlId = 0;

    /// How often the screen was read, and the count at each click. Every turn reads it
    /// twice, for the prompt and before its click, so the clicks come at reads 2, 4, 6...
    #[derive(Default)]
    struct Seen {
        reads: u32,
        clicks: Vec<u32>,
    }

    impl Seen {
        fn clicks(&self) -> u32 {
            self.clicks.len() as u32
        }
    }

    type Labels = fn(&Seen) -> Vec<(ControlId, String)>;

    /// A window with one button and some labels. A click is confirmed only when it
    /// `works`.
    #[derive(Clone)]
    struct Labelled {
        screen: FakeScreen,
        seen: Rc<RefCell<Seen>>,
        labels: Labels,
        works: fn(&Seen) -> bool,
    }

    impl Executor for Labelled {
        fn execute(&mut self, action: &Action, table: &Snapshot) -> Execution {
            if matches!(action.op, Op::Click { .. }) {
                let mut seen = self.seen.borrow_mut();
                let reads = seen.reads;
                seen.clicks.push(reads);
            }
            self.screen.execute(action, table)
        }
    }

    impl Observer for Labelled {
        fn snapshot(&mut self) -> Snapshot {
            self.seen.borrow_mut().reads += 1;
            let mut table = self.screen.snapshot();
            let mut labels = (self.labels)(&self.seen.borrow());
            if let Some(title) = labels.iter().position(|(id, _)| *id == TITLE) {
                table.window = labels.remove(title).1;
            }
            table
                .controls
                .extend(labels.into_iter().map(|(id, name)| Control {
                    id,
                    role: "other".into(),
                    name,
                    value: String::new(),
                    enabled: true,
                }));
            table
        }

        fn evidence(&mut self, action: &Action, before: &Snapshot) -> Evidence {
            if matches!(action.op, Op::Click { .. }) && (self.works)(&self.seen.borrow()) {
                return Evidence::Changed("it worked".into());
            }
            self.screen.evidence(action, before)
        }
    }

    struct Ran {
        outcome: Outcome,
        /// Whether each click was confirmed.
        clicks: Vec<bool>,
        replies: usize,
        questions: usize,
    }

    /// Click `button` once per reply for `tries` replies, waiting before the click in
    /// the turns `waits` names, then say done. `said` are the user's words at the given
    /// polls. A turn 0 in `waits` is a turn of its own that opens something first.
    fn retry(
        button: &str,
        labels: Labels,
        works: fn(&Seen) -> bool,
        tries: u32,
        waits: &[u32],
        said: &[(usize, &str)],
    ) -> Ran {
        let trace = trace();
        let mut model = ScriptedModel::new(&trace);
        let mut act = 0;
        if waits.contains(&0) {
            act += 1;
            let open = format!(r#"{{"act":1,"step":1,"do":"double","control":{OPEN}}}"#);
            model = model.lines(&[r#"{"step":1,"goal":"It is open"}"#, &open]);
        }
        let step = act + 1;
        for turn in 1..=tries {
            let mut lines = vec![format!(r#"{{"step":{step},"goal":"It worked"}}"#)];
            if waits.contains(&turn) {
                act += 1;
                lines.push(format!(
                    r#"{{"act":{act},"step":{step},"do":"wait","ms":500}}"#
                ));
            }
            act += 1;
            lines.push(format!(
                r#"{{"act":{act},"step":{step},"do":"click","control":{BUTTON}}}"#
            ));
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            model = model.lines(&lines);
        }
        model = model.lines(&[r#"{"done":"It worked."}"#]);
        let buttons = [(BUTTON, "button", button), (OPEN, "button", "Open")];
        let screen = Labelled {
            screen: FakeScreen::new(&trace, "Form", &buttons).ignore(BUTTON),
            seen: Rc::default(),
            labels,
            works,
        };
        let mut approver = ScriptedApprover::new(&trace, &[]);
        let mut task = Task::new("Do it", Limits::default());
        let outcome = task.run(&mut Boundaries {
            model: &mut model,
            executor: &mut screen.clone(),
            observer: &mut screen.clone(),
            approver: &mut approver,
            inbox: &mut ScriptedInbox::new(&trace, said),
            clock: &FakeClock::default(),
        });
        let clicks: Vec<bool> = task
            .queue()
            .acts()
            .iter()
            .filter(|act| {
                matches!(act.action.op, Op::Click { .. }) && act.state != ActState::Queued
            })
            .map(|act| matches!(act.state, ActState::Verified(_)))
            .collect();
        assert_eq!(clicks.len(), screen.seen.borrow().clicks.len());
        Ran {
            outcome,
            clicks,
            replies: model.prompts.len(),
            questions: approver.requests.len(),
        }
    }

    /// Whether every one of `tries` clicks ran, only the last was confirmed, and the
    /// task ended done.
    fn finishes(labels: Labels, works: fn(&Seen) -> bool, tries: u32, waits: &[u32]) -> bool {
        let ran = retry("Next", labels, works, tries, waits, &[]);
        let mut expected = vec![false; tries as usize];
        expected[tries as usize - 1] = true;
        ran.outcome == Outcome::Done("It worked.".into()) && ran.clicks == expected
    }

    fn clock(seen: &Seen) -> String {
        format!("12:{:02}:{:02}", seen.reads / 60, seen.reads % 60)
    }

    fn repeated(ran: &Ran) -> bool {
        matches!(ran.outcome, Outcome::Stuck(Stuck::Repeated { .. }))
    }

    #[test]
    fn a_ticking_label_does_not_make_an_ineffective_retry_look_new() {
        let waits: [&[u32]; 2] = [&[], &[2, 3, 4, 5, 6]];
        for waits in waits {
            let ran = retry(
                "Refresh",
                |seen| vec![(90, clock(seen))],
                |_| false,
                6,
                waits,
                &[],
            );
            assert!(repeated(&ran), "waits {waits:?}: {:?}", ran.outcome);
            assert_eq!(ran.clicks, [false, false], "waits {waits:?}");
            assert_eq!(ran.replies, 3, "waits {waits:?}");
        }
    }

    #[test]
    fn a_retry_goes_on_while_the_screen_beside_a_clock_changes() {
        let page: Labels = |seen| {
            vec![
                (90, clock(seen)),
                (91, format!("Page {}", seen.clicks() + 1)),
            ]
        };
        let status: Labels = |seen| {
            let status = ["Offline", "Connecting", "Busy", "Ready", "Online"];
            vec![
                (90, clock(seen)),
                (91, status[seen.clicks() as usize % 5].into()),
            ]
        };
        let title: Labels = |seen| {
            vec![
                (90, clock(seen)),
                (TITLE, format!("Page {}", seen.clicks() + 1)),
            ]
        };
        for (case, labels) in [("page", page), ("status", status), ("title", title)] {
            assert!(
                finishes(labels, |seen| seen.clicks() == 5, 5, &[]),
                "{case}"
            );
        }
    }

    #[test]
    fn a_page_number_in_the_same_label_as_a_clock_counts_as_progress() {
        let works: fn(&Seen) -> bool = |seen| seen.clicks() == 4;
        assert!(finishes(
            |seen| vec![(90, format!("Page {} | {}", seen.clicks() + 1, clock(seen)))],
            works,
            4,
            &[],
        ));
        // The same label with a page that never turns.
        let ran = retry(
            "Next",
            |seen| vec![(90, format!("Page 1 | {}", clock(seen)))],
            works,
            4,
            &[],
            &[],
        );
        assert!(repeated(&ran));
        assert_eq!(ran.clicks, [false, false]);
    }

    /// How many clicks have taken effect, the first `first` reads after it, each later
    /// one two reads after it.
    fn landed(seen: &Seen, first: u32) -> usize {
        seen.clicks
            .iter()
            .enumerate()
            .filter(|(index, at)| seen.reads >= **at + if *index == 0 { first } else { 2 })
            .count()
    }

    #[test]
    fn late_numbers_a_click_caused_count_as_progress_however_they_arrive() {
        let even: Labels = |seen| vec![(91, format!("Page {}", landed(seen, 2) + 1))];
        let uneven: Labels = |seen| vec![(91, format!("Page {}", landed(seen, 3) + 1))];
        let in_two: Labels = |seen| {
            let rows: u32 = seen.clicks.iter().map(|at| (seen.reads - at).min(2)).sum();
            vec![(91, format!("Rows {rows}"))]
        };
        for (case, labels) in [("even", even), ("uneven", uneven), ("in two", in_two)] {
            for tries in [3, 6] {
                let works: fn(&Seen) -> bool = if tries == 3 {
                    |seen| seen.clicks() == 3
                } else {
                    |seen| seen.clicks() == 6
                };
                assert!(finishes(labels, works, tries, &[]), "{case}, {tries} tries");
            }
        }
    }

    #[test]
    fn a_late_number_from_the_action_before_is_no_clock() {
        // Opening takes reads 1 and 2 and shows its page at read 4, right before the
        // first click; each click then shows its own two reads later.
        let labels: Labels = |seen| {
            let opened = usize::from(seen.reads >= 4);
            vec![(91, format!("Page {}", opened + landed(seen, 2) + 1))]
        };
        assert!(finishes(labels, |seen| seen.clicks() == 5, 5, &[0]));
    }

    #[test]
    fn a_count_that_came_to_rest_shows_what_each_click_adds() {
        // Four items load by themselves; from the third turn only a click adds one.
        let labels: Labels = |seen| {
            let added = seen.clicks().saturating_sub(2);
            vec![(91, format!("Items: {}", seen.reads.min(4) + added))]
        };
        let works: fn(&Seen) -> bool = |seen| seen.clicks() == 5;
        assert!(finishes(labels, works, 5, &[]));
        // The same load that never comes to rest.
        let ran = retry(
            "Next",
            |seen| vec![(91, format!("Items: {}", seen.reads))],
            works,
            5,
            &[],
            &[],
        );
        assert!(repeated(&ran));
        assert_eq!(ran.clicks, [false, false]);
    }

    #[test]
    fn a_countdown_that_ran_out_allows_the_retry_it_was_for() {
        fn left(seen: &Seen, from: u32) -> u32 {
            from.saturating_sub(seen.reads)
        }
        let works: fn(&Seen) -> bool = |seen| seen.clicks() == 3;
        // The third click comes at read 6, or at read 7 after a wait.
        let at_rest: Labels = |seen| vec![(91, format!("Retry in {} s", left(seen, 5)))];
        let just_now: Labels = |seen| vec![(91, format!("Retry in {} s", left(seen, 6)))];
        let waited: Labels = |seen| vec![(91, format!("Retry in {} s", left(seen, 7)))];
        let ready: Labels = |seen| {
            let label = match left(seen, 5) {
                0 => "Ready".into(),
                left => format!("Retry in {left} s"),
            };
            vec![(91, label)]
        };
        assert!(finishes(ready, works, 3, &[]), "ready");
        assert!(finishes(at_rest, works, 3, &[]), "at rest");
        assert!(finishes(just_now, works, 3, &[]), "just now");
        assert!(finishes(waited, works, 3, &[3]), "after a wait");
        // Out of time, but still nothing happens: two tries at zero, then stop.
        let ran = retry("Next", at_rest, |_| false, 7, &[], &[]);
        assert!(repeated(&ran));
        assert_eq!(ran.clicks, [false; 4]);
    }

    #[test]
    fn a_label_that_was_a_clock_counts_as_progress_once_it_shows_something_else() {
        let works: fn(&Seen) -> bool = |seen| seen.clicks() == 5;
        fn page(seen: &Seen) -> String {
            format!("Page {}", seen.clicks() - 1)
        }
        let same_label: Labels = |seen| match seen.clicks() {
            ..2 => vec![(90, clock(seen))],
            _ => vec![(90, page(seen))],
        };
        let new_label: Labels = |seen| match seen.clicks() {
            ..2 => vec![(90, clock(seen))],
            _ => vec![(91, page(seen))],
        };
        // Each page turn shows only in two late steps, as a clock would tick.
        let late_steps: Labels = |seen| match seen.clicks() {
            ..2 => vec![(90, clock(seen))],
            _ => vec![(90, format!("Rows {}", seen.reads))],
        };
        assert!(finishes(new_label, works, 5, &[]), "new label");
        assert!(finishes(same_label, works, 5, &[]), "same label");
        assert!(finishes(late_steps, works, 5, &[]), "late steps");
    }

    #[test]
    fn a_correction_lets_an_ineffective_action_run_again_beside_a_ticking_label() {
        // Polls 1 to 4 are the first two turns; the fifth starts the third turn.
        let ran = retry(
            "Refresh",
            |seen| vec![(90, clock(seen))],
            |_| false,
            6,
            &[],
            &[(5, "try again")],
        );
        assert!(repeated(&ran));
        assert_eq!(ran.clicks, [false; 4]);
    }

    #[test]
    fn an_unconfirmed_send_beside_a_ticking_label_asks_each_time_and_stops() {
        let ran = retry(
            "Send",
            |seen| vec![(90, clock(seen))],
            |_| false,
            6,
            &[],
            &[],
        );
        assert!(repeated(&ran));
        assert_eq!((ran.clicks.len(), ran.questions), (2, 2));
    }
}
