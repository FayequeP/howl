use super::{
    action::{ActId, Action, ControlId, Op, Point, Pointer, StepId},
    boundary::{
        Approval, Approver, Boundaries, Clock, Evidence, Execution, Executor, Image, Inbox,
        ModelError, Observer, Snapshot,
    },
    grammar::{ACTS_PER_REPLY, Blocked},
    notes::Context,
    prompt::{self, TurnInput},
    queue::{Act, ActState, Next, StepQueue, StepState},
    reply::{LineError, Record, ReplyParser},
    safety::{self, ApprovalRequest, Impact},
};
use crate::{commands, vision::Area};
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
    /// Tries of the same action on an unchanged screen, labels that tick by themselves
    /// aside.
    pub max_repeats: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_turns: 8,
            max_steps: 16,
            max_actions: 48,
            max_time: Duration::from_secs(180),
            max_repeats: 2,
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

#[derive(Clone, PartialEq)]
struct Row {
    id: ControlId,
    /// The whole row.
    exact: u64,
    /// The row with every number in its name and value taken as the same.
    wording: u64,
}

impl Screen {
    fn of(snapshot: &Snapshot) -> Self {
        Self {
            frame: hash(&(&snapshot.window, snapshot.focus)),
            rows: snapshot
                .controls
                .iter()
                .map(|row| Row {
                    id: row.id,
                    exact: hash(row),
                    wording: hash(&(
                        &row.role,
                        row.enabled,
                        without_numbers(&row.name),
                        without_numbers(&row.value),
                    )),
                })
                .collect(),
        }
    }
}

fn hash(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn without_numbers(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let c = if c.is_ascii_digit() { '0' } else { c };
        if c != '0' || !out.ends_with('0') {
            out.push(c);
        }
    }
    out
}

/// The attempts no change was seen for, to tell a retry on the same screen from one on
/// a new screen.
#[derive(Default)]
struct Attempts {
    tried: Vec<(String, Screen)>,
    /// Labels whose numbers go on changing while nothing is played, such as a clock.
    ticking: HashSet<ControlId>,
    /// The screen the latest attempt was made on, until the next action.
    last: Option<Screen>,
    /// The screen the reply being read was asked for, until an attempt.
    shown: Option<Screen>,
}

impl Attempts {
    /// Find the labels that tick, from the screen right before the first action after an
    /// attempt. A late effect of the attempt changes a label once, so only one whose
    /// numbers changed both before and after the model was shown the screen ticks.
    fn find_ticking(&mut self, now: &Screen) {
        let (Some(last), Some(shown)) = (self.last.take(), &self.shown) else {
            return;
        };
        let ticked =
            |a: &Row, b: &Row| a.id == b.id && a.wording == b.wording && a.exact != b.exact;
        self.ticking.extend(
            last.rows
                .iter()
                .zip(&shown.rows)
                .zip(&now.rows)
                .filter(|((last, shown), now)| ticked(last, shown) && ticked(shown, now))
                .map(|(_, now)| now.id),
        );
    }

    fn count(&self, signature: &str, now: &Screen) -> usize {
        self.tried
            .iter()
            .filter(|(tried, screen)| tried == signature && self.same(screen, now))
            .count()
    }

    fn same(&self, then: &Screen, now: &Screen) -> bool {
        then.frame == now.frame
            && then.rows.len() == now.rows.len()
            && then.rows.iter().zip(&now.rows).all(|(then, now)| {
                then == now
                    || then.id == now.id
                        && then.wording == now.wording
                        && self.ticking.contains(&now.id)
            })
    }

    fn add(&mut self, signature: String, screen: Screen) {
        self.last = Some(screen.clone());
        self.shown = None;
        self.tried.push((signature, screen));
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
}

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
                self.add_instruction(text);
            }
            self.cancel_guesses();
            let table = hands.observer.snapshot();
            self.attempts.shown = Some(Screen::of(&table));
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
                    self.add_instruction(text);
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
                // A correction given during the reply gets the model one more turn
                // with it before the task can finish.
                if let Some(text) = hands.inbox.poll() {
                    self.add_instruction(text);
                    continue;
                }
                match self.queue.done_refusal().or_else(|| self.unseen_result()) {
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
                self.add_instruction(text);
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
            !matches!(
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
        let screen = Screen::of(&before);
        self.attempts.find_ticking(&screen);
        if let Some((previous, seen)) = &self.reply_seen
            && self.guesses.get(&act) != Some(previous)
            && moved_on(seen, &before)
        {
            self.stop_for_new_plan(act);
            return Ok(());
        }
        if let Some(name) = &action.name {
            match named(&action.op, name, &before) {
                Ok(control) => {
                    action.op.aim(control);
                    self.queue.aim(act, control);
                }
                Err(problem) => {
                    self.queue.record(act, ActState::Failed(problem));
                    return Ok(());
                }
            }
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

        if let Some(request) =
            safety::approval_for(&action, &before, self.user_instructions(), self.floor)
        {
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
            before = now;
        }

        let (number, steps, goal) = self.progress(action.step);
        hands.executor.progress(number, steps, &goal);
        self.reply_seen = Some((act, before.clone()));
        let execution = hands.executor.execute(&action, &before);
        // A correction given while the action was outlined wins: it does not run on
        // the old plan, and stays queued for the model's next turn.
        if hands.executor.corrected() {
            return Err(Interrupt::Correction);
        }
        if !matches!(execution, Execution::Failed(_)) {
            self.queue.send(act);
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
        let state = match execution {
            Execution::Failed(reason) | Execution::Unfinished(reason) => ActState::Failed(reason),
            Execution::Performed => match hands.observer.evidence(&action, &before) {
                Evidence::Changed(seen) => ActState::Verified(seen),
                Evidence::NoChange | Evidence::Unknown => ActState::Unverified,
            },
        };
        if !matches!(state, ActState::Verified(_)) {
            self.attempts.add(signature, screen);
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
    use std::{cell::Cell, rc::Rc};

    const BUTTON: ControlId = 21;

    /// A window whose button never shows a confirmed effect, with labels that depend on
    /// how often the screen was read and the button clicked.
    #[derive(Clone)]
    struct Labelled {
        screen: FakeScreen,
        reads: Rc<Cell<u32>>,
        clicks: Rc<Cell<u32>>,
        labels: fn(u32, u32) -> Vec<String>,
    }

    impl Executor for Labelled {
        fn execute(&mut self, action: &Action, table: &Snapshot) -> Execution {
            if matches!(action.op, Op::Click { .. }) {
                self.clicks.set(self.clicks.get() + 1);
            }
            self.screen.execute(action, table)
        }
    }

    impl Observer for Labelled {
        fn snapshot(&mut self) -> Snapshot {
            self.reads.set(self.reads.get() + 1);
            let mut table = self.screen.snapshot();
            let labels = (self.labels)(self.reads.get(), self.clicks.get());
            table
                .controls
                .extend(labels.into_iter().zip(90..).map(|(name, id)| Control {
                    id,
                    role: "other".into(),
                    name,
                    value: String::new(),
                    enabled: true,
                }));
            table
        }

        fn evidence(&mut self, action: &Action, before: &Snapshot) -> Evidence {
            self.screen.evidence(action, before)
        }
    }

    struct Ran {
        outcome: Outcome,
        clicks: u32,
        replies: usize,
        questions: usize,
    }

    /// Click `button` once per reply for `tries` replies, waiting before each retry when
    /// `waits`, then ask. `said` are the user's words at the given polls.
    fn retry(
        button: &str,
        labels: fn(u32, u32) -> Vec<String>,
        tries: u32,
        waits: bool,
        said: &[(usize, &str)],
    ) -> Ran {
        let trace = trace();
        let mut model = ScriptedModel::new(&trace);
        let mut act = 0;
        for turn in 0..tries {
            let mut lines = vec![r#"{"step":1,"goal":"It worked"}"#.to_owned()];
            if waits && turn > 0 {
                act += 1;
                lines.push(format!(r#"{{"act":{act},"step":1,"do":"wait","ms":500}}"#));
            }
            act += 1;
            lines.push(format!(
                r#"{{"act":{act},"step":1,"do":"click","control":{BUTTON}}}"#
            ));
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            model = model.lines(&lines);
        }
        model = model.lines(&[r#"{"ask":"What now?"}"#]);
        let screen = Labelled {
            screen: FakeScreen::new(&trace, "Form", &[(BUTTON, "button", button)]).ignore(BUTTON),
            reads: Rc::default(),
            clicks: Rc::default(),
            labels,
        };
        let mut approver = ScriptedApprover::new(&trace, &[]);
        let outcome = Task::new("Do it", Limits::default()).run(&mut Boundaries {
            model: &mut model,
            executor: &mut screen.clone(),
            observer: &mut screen.clone(),
            approver: &mut approver,
            inbox: &mut ScriptedInbox::new(&trace, said),
            clock: &FakeClock::default(),
        });
        Ran {
            outcome,
            clicks: screen.clicks.get(),
            replies: model.prompts.len(),
            questions: approver.requests.len(),
        }
    }

    fn clock(reads: u32) -> String {
        format!("12:{:02}:{:02}", reads / 60, reads % 60)
    }

    #[test]
    fn a_ticking_label_does_not_make_an_ineffective_retry_look_new() {
        for waits in [false, true] {
            let ran = retry("Refresh", |reads, _| vec![clock(reads)], 6, waits, &[]);
            assert!(
                matches!(ran.outcome, Outcome::Stuck(Stuck::Repeated { .. })),
                "waits {waits}: {:?}",
                ran.outcome
            );
            assert_eq!((ran.clicks, ran.replies), (2, 3), "waits {waits}");
        }
    }

    #[test]
    fn a_retry_goes_on_while_anything_but_a_ticking_label_changes() {
        // Each click turns the page, though no event confirmed it: at once, or only
        // after the model was shown the screen (two reads per turn).
        let at_once: fn(u32, u32) -> Vec<String> =
            |reads, clicks| vec![clock(reads), format!("Page {}", clicks + 1)];
        let late: fn(u32, u32) -> Vec<String> =
            |reads, _| vec![clock(reads), format!("Page {}", reads / 2 + 1)];
        let status: fn(u32, u32) -> Vec<String> = |reads, clicks| {
            let status = ["Offline", "Connecting", "Busy", "Ready", "Online"];
            vec![clock(reads), status[clicks as usize % 5].into()]
        };
        let loading: fn(u32, u32) -> Vec<String> = |reads, _| {
            let page = match reads {
                1 => "Page 1".into(),
                _ if reads % 2 == 1 => "Loading".into(),
                _ => format!("Page {}", reads / 2),
            };
            vec![clock(reads), page]
        };
        // The fifth read is the third turn's first.
        let countdown: fn(u32, u32) -> Vec<String> = |reads, _| match reads {
            ..5 => vec![format!("Ready in {} s", 60 - reads)],
            _ => vec!["Ready".into()],
        };
        for (case, labels, tries) in [
            ("page", at_once, 5),
            ("late page", late, 5),
            ("loading page", loading, 5),
            ("status", status, 5),
            ("countdown", countdown, 3),
        ] {
            let ran = retry("Next", labels, tries, false, &[]);
            assert_eq!(ran.outcome, Outcome::Asked("What now?".into()), "{case}");
            assert_eq!(ran.clicks, tries, "{case}");
        }
    }

    #[test]
    fn a_correction_lets_an_ineffective_action_run_again_beside_a_ticking_label() {
        // Polls 1 to 4 are the first two turns; the fifth starts the third turn.
        let labels = |reads, _| vec![clock(reads)];
        let ran = retry("Refresh", labels, 6, false, &[(5, "try again")]);
        assert!(matches!(
            ran.outcome,
            Outcome::Stuck(Stuck::Repeated { .. })
        ));
        assert_eq!(ran.clicks, 4);
    }

    #[test]
    fn an_unconfirmed_send_beside_a_ticking_label_asks_each_time_and_stops() {
        let ran = retry("Send", |reads, _| vec![clock(reads)], 6, false, &[]);
        assert!(matches!(
            ran.outcome,
            Outcome::Stuck(Stuck::Repeated { .. })
        ));
        assert_eq!((ran.clicks, ran.questions), (2, 2));
    }
}
