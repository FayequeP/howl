use super::{
    action::ActId,
    boundary::{
        Approval, Approver, Boundaries, Clock, Evidence, Execution, Executor, Inbox, ModelError,
        Observer, Snapshot,
    },
    prompt::{self, TurnInput},
    queue::{ActState, Next, StepQueue},
    reply::{LineError, Record, ReplyParser},
    safety::{self, ApprovalRequest},
};
use std::{collections::HashMap, fmt, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Model replies per instruction, retries after an error included.
    pub max_turns: u32,
    pub max_steps: usize,
    /// Actions tried per instruction.
    pub max_actions: usize,
    pub max_time: Duration,
    /// Tries of the same action on an unchanged screen.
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
    Model(String),
}

impl fmt::Display for Stuck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stuck::TurnLimit(turns) => {
                write!(f, "The task is not finished after {turns} model replies.")
            }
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
    started: Duration,
}

/// One task: its instructions, its plan and its budget. `run` drives it until
/// it is done or needs the user; after `instruct` it can run again and keeps
/// the steps already done.
pub struct Task {
    instructions: Vec<String>,
    queue: StepQueue,
    limits: Limits,
    turns: u32,
    actions: usize,
    invalid_in_row: u32,
    feedback: Option<String>,
    attempts: HashMap<(String, u64), u32>,
    started: Option<Duration>,
    /// Set by a new instruction: nothing plays until the next reply has ended,
    /// so the model can replace or cancel queued steps first.
    hold: bool,
}

impl Task {
    pub fn new(instruction: impl Into<String>, limits: Limits) -> Self {
        Self {
            instructions: vec![instruction.into()],
            queue: StepQueue::default(),
            limits,
            turns: 0,
            actions: 0,
            invalid_in_row: 0,
            feedback: None,
            attempts: HashMap::new(),
            started: None,
            hold: false,
        }
    }

    pub fn queue(&self) -> &StepQueue {
        &self.queue
    }

    pub fn instructions(&self) -> &[String] {
        &self.instructions
    }

    /// Model replies so far for the current instruction.
    pub fn turns(&self) -> u32 {
        self.turns
    }

    /// Add the user's answer or a new instruction after `run` returned. The
    /// turn, action and time budgets start again; done steps stay done.
    pub fn instruct(&mut self, text: impl Into<String>) {
        self.add_instruction(text.into());
        self.turns = 0;
        self.actions = 0;
        self.invalid_in_row = 0;
        self.started = None;
    }

    fn add_instruction(&mut self, text: String) {
        self.instructions.push(text);
        self.hold = true;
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
        let started = *self.started.get_or_insert_with(|| clock.now());
        let mut hands = Hands {
            executor: &mut **executor,
            observer: &mut **observer,
            approver: &mut **approver,
            inbox: &mut **inbox,
            clock: *clock,
            started,
        };
        loop {
            if self.turns >= self.limits.max_turns {
                return Outcome::Stuck(Stuck::TurnLimit(self.turns));
            }
            if let Err(Interrupt::Stop(outcome)) = self.check_time(&hands) {
                return outcome;
            }
            if let Some(text) = hands.inbox.poll() {
                self.add_instruction(text);
            }
            let table = hands.observer.snapshot();
            let plan = self.queue.summary();
            let prompt = prompt::build(&TurnInput {
                instructions: &self.instructions,
                snapshot: &table,
                plan: &plan,
                feedback: self.feedback.as_deref(),
                next_step: self.queue.next_step_id(),
                next_act: self.queue.next_act_id(),
            });
            self.feedback = None;
            self.turns += 1;

            let mut parser = ReplyParser::new();
            let mut stream = model.reply(&prompt);
            let mut stream_ended = false;
            let mut end = None;
            let mut error: Option<LineError> = None;
            let mut corrected = false;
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
                            if let Record::Step { id, .. } = record
                                && self.queue.step(id).is_none()
                                && self.queue.steps().len() >= self.limits.max_steps
                            {
                                return Outcome::Stuck(Stuck::StepLimit(self.limits.max_steps));
                            }
                            if let Err(problem) = self.queue.apply(&record, &table) {
                                error = Some(LineError {
                                    line: parsed.line,
                                    problem,
                                });
                                break 'reading;
                            }
                        }
                    }
                    if !self.hold {
                        match self.play_ready(&mut hands) {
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
                match stream.next() {
                    Some(Ok(chunk)) => parser.push(&chunk),
                    Some(Err(ModelError(message))) => return Outcome::Stuck(Stuck::Model(message)),
                    None => {
                        parser.finish();
                        stream_ended = true;
                    }
                }
                if let Err(Interrupt::Stop(outcome)) = self.check_time(&hands) {
                    return outcome;
                }
            }
            drop(stream);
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
            if let Some(End::Ask(question)) = end {
                return Outcome::Asked(question);
            }
            if self.hold {
                self.hold = false;
                match self.play_ready(&mut hands) {
                    Ok(()) => {}
                    Err(Interrupt::Stop(outcome)) => return outcome,
                    Err(Interrupt::Correction) => continue,
                }
            }
            self.queue.seal_all();
            if let Some(End::Done(summary)) = end {
                match self.queue.done_refusal() {
                    None => return Outcome::Done(summary),
                    Some(refusal) => self.feedback = Some(refusal),
                }
            }
        }
    }

    fn check_time(&self, hands: &Hands<'_>) -> Result<(), Interrupt> {
        if hands.clock.now().saturating_sub(hands.started) >= self.limits.max_time {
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
            if let Some(text) = hands.inbox.poll() {
                self.add_instruction(text);
                return Err(Interrupt::Correction);
            }
            self.check_time(hands)?;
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

    fn play(&mut self, act: ActId, hands: &mut Hands<'_>) -> Result<(), Interrupt> {
        let action = self
            .queue
            .act(act)
            .expect("queued act exists")
            .action
            .clone();
        self.queue.seal_before(action.step);
        let mut before = hands.observer.snapshot();
        if let Some(problem) = unusable_target(&action.op.control(), &before) {
            self.queue.record(act, ActState::Failed(problem));
            return Ok(());
        }

        let tries = self
            .attempts
            .entry((action.op.signature(), before.fingerprint()))
            .or_default();
        *tries += 1;
        if *tries > self.limits.max_repeats {
            return Err(Interrupt::Stop(Outcome::Stuck(Stuck::Repeated {
                act,
                description: safety::describe(&action, &before),
            })));
        }

        if let Some(request) = safety::approval_for(&action, &before) {
            if hands.approver.approve(&request) == Approval::Declined {
                self.queue.record(act, ActState::Declined);
                return Err(Interrupt::Stop(Outcome::Declined(request)));
            }
            let now = hands.observer.snapshot();
            if safety::describe(&action, &now) != request.description
                || unusable_target(&action.op.control(), &now).is_some()
            {
                self.queue.record(
                    act,
                    ActState::Failed("the screen changed while waiting for approval".into()),
                );
                return Ok(());
            }
            before = now;
        }

        let state = match hands.executor.execute(&action, &before) {
            Execution::Failed(reason) => ActState::Failed(reason),
            Execution::Performed => match hands.observer.evidence(&action, &before) {
                Evidence::Changed(seen) => ActState::Verified(seen),
                Evidence::NoChange | Evidence::Unknown => ActState::Unverified,
            },
        };
        self.queue.record(act, state);
        Ok(())
    }
}

fn unusable_target(control: &Option<u32>, snapshot: &Snapshot) -> Option<String> {
    let id = (*control)?;
    match snapshot.control(id) {
        None => Some(format!("control {id} is no longer on screen")),
        Some(row) if !row.enabled => Some(format!("control {id} is disabled")),
        Some(_) => None,
    }
}
