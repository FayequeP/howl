use super::{
    action::{ActId, Action, ControlId, Op, Pointer, StepId},
    boundary::{Aim, Snapshot},
    reply::Record,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepState {
    /// Waiting for, or running, its actions.
    Queued,
    /// Every action in it has evidence and the run has moved past it.
    Done,
    Failed(String),
    /// An action reported success but the observer saw no change.
    Unverified,
    Declined,
    Cancelled,
}

impl StepState {
    fn finished(&self) -> bool {
        matches!(self, StepState::Done | StepState::Cancelled)
    }

    fn holds(&self) -> bool {
        matches!(
            self,
            StepState::Failed(_) | StepState::Unverified | StepState::Declined
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActState {
    Queued,
    /// What the observer saw change.
    Verified(String),
    Failed(String),
    Unverified,
    Declined,
    /// Removed by a replace or cancel before it played.
    Dropped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub id: StepId,
    pub goal: String,
    pub state: StepState,
    /// The step's current actions, in the order they play.
    pub acts: Vec<ActId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Act {
    pub action: Action,
    pub state: ActState,
    /// For a point action the executor reached, where it was aimed.
    pub aim: Option<Aim>,
    /// Whether it was seen to open a dialog.
    pub opened: bool,
    /// Whether it changed a checkbox whose state could not be read afterwards, so nothing
    /// shows that it came to the state it asked for.
    pub unread: bool,
    /// The window it was sent in, when known.
    pub window: Option<u64>,
    /// Whether it was a click on a menu.
    pub opens_menu: bool,
    /// The action whose proven result it led to, or itself when it has one.
    pub led_to: Option<ActId>,
}

/// What may happen next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Run(ActId),
    /// A failed, unverified or declined step holds everything behind it.
    Held(StepId),
    /// The first open step has no actions yet.
    Waiting(StepId),
    Idle,
}

/// The plan: numbered steps in order, each with its actions. Steps that are
/// not done can be replaced or cancelled while earlier ones run.
#[derive(Clone, Debug, Default)]
pub struct StepQueue {
    steps: Vec<Step>,
    acts: Vec<Act>,
    last_act: ActId,
    /// The step the reply being read is writing. More actions may still join
    /// it, so it does not count as complete and holds the steps behind it
    /// until the reply moves past it.
    open: Option<StepId>,
    /// Whether `cancel_guesses` dropped any action.
    guessed_away: bool,
    /// Every action handed to the executor, in the order it was sent.
    sent: Vec<ActId>,
    /// The steps that held the plan when the reply being read began: only these has
    /// the model seen fail, so only these may be retried by an action alone.
    held_at_start: Vec<StepId>,
    /// The steps a correction left with nothing to play and the model has not written
    /// again since.
    superseded: Vec<StepId>,
}

impl StepQueue {
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    pub fn step(&self, id: StepId) -> Option<&Step> {
        self.steps.iter().find(|step| step.id == id)
    }

    /// Every action ever queued, including dropped ones.
    pub fn acts(&self) -> &[Act] {
        &self.acts
    }

    pub fn act(&self, id: ActId) -> Option<&Act> {
        self.acts.iter().find(|act| act.action.id == id)
    }

    pub fn next_step_id(&self) -> StepId {
        self.steps.iter().map(|step| step.id).max().unwrap_or(0) + 1
    }

    pub fn next_act_id(&self) -> ActId {
        self.last_act + 1
    }

    fn step_mut(&mut self, id: StepId) -> Option<&mut Step> {
        self.steps.iter_mut().find(|step| step.id == id)
    }

    fn act_mut(&mut self, id: ActId) -> Option<&mut Act> {
        self.acts.iter_mut().find(|act| act.action.id == id)
    }

    fn drop_queued(&mut self, step: StepId) {
        for act in &mut self.acts {
            if act.action.step == step && act.state == ActState::Queued {
                act.state = ActState::Dropped;
            }
        }
    }

    /// Apply a step, act or cancel record. `table` is the controls table the
    /// model was shown. The error text is written for the model.
    pub fn apply(&mut self, record: &Record, table: &Snapshot) -> Result<(), String> {
        let result = self.apply_record(record, table);
        if result.is_ok() {
            self.open = match record {
                Record::Step { id, .. } => Some(*id),
                Record::Act(action) => Some(action.step),
                Record::Cancel(_) | Record::Ask(_) | Record::Done(_) => None,
            };
            let written = self.open;
            self.superseded.retain(|&step| Some(step) != written);
        }
        result
    }

    /// A reply begins: remember the steps it has been told did not finish.
    pub fn begin_reply(&mut self) {
        self.held_at_start = self
            .steps
            .iter()
            .filter(|step| step.state.holds())
            .map(|step| step.id)
            .collect();
    }

    /// The reply has ended: no step is still being written.
    pub fn close(&mut self) {
        self.open = None;
    }

    fn apply_record(&mut self, record: &Record, table: &Snapshot) -> Result<(), String> {
        match record {
            Record::Step { id, goal } => {
                match self.step(*id).map(|step| step.state.clone()) {
                    Some(StepState::Done) => {
                        return Err(format!("step {id} is done and cannot change"));
                    }
                    Some(_) => {
                        self.held_at_start.retain(|&held| held != *id);
                        self.drop_queued(*id);
                        let step = self.step_mut(*id).expect("step exists");
                        step.goal.clone_from(goal);
                        step.state = StepState::Queued;
                        step.acts.clear();
                    }
                    None => self.steps.push(Step {
                        id: *id,
                        goal: goal.clone(),
                        state: StepState::Queued,
                        acts: Vec::new(),
                    }),
                }
                Ok(())
            }
            Record::Act(action) => {
                if let Op::Type { text, .. } = &action.op
                    && let Some(control) = action.op.control()
                    && let Some(done) = self.acts.last()
                    && matches!(done.state, ActState::Verified(_))
                    && done.action.op.control() == Some(control)
                    && matches!(&done.action.op, Op::Type { text: before, .. } if before == text)
                {
                    let done_step = done.action.step;
                    // The step line of this reply made a step for the refused act: it
                    // is left with nothing to do, so it goes rather than holding the
                    // plan as an empty step.
                    if self.open == Some(action.step)
                        && self
                            .step(action.step)
                            .is_some_and(|step| step.acts.is_empty())
                    {
                        self.steps.retain(|step| step.id != action.step);
                        self.open = None;
                    }
                    return Err(format!(
                        "step {done_step} already typed {text:?} into that control and it was confirmed; if the goal is met, say done"
                    ));
                }
                if action.id <= self.last_act {
                    return Err(format!(
                        "act {} is used already; the next act id is {}",
                        action.id,
                        self.next_act_id()
                    ));
                }
                let step = action.step;
                if action.name.is_none()
                    && let Some(control) = action
                        .op
                        .controls()
                        .into_iter()
                        .find(|&control| table.control(control).is_none())
                {
                    return Err(format!("control {control} is not in the controls table"));
                }
                if let Op::Click { control } | Op::Double { control } = action.op
                    && table
                        .control(control)
                        .is_some_and(|row| row.toggled().is_some())
                {
                    return Err(format!(
                        "control {control} is a checkbox; use toggle with \"to\" to say which state it should be in"
                    ));
                }
                match self.step(step).map(|step| step.state.clone()) {
                    None => self.steps.push(Step {
                        id: step,
                        goal: String::new(),
                        state: StepState::Queued,
                        acts: Vec::new(),
                    }),
                    Some(StepState::Done) => {
                        return Err(format!("step {step} is done and cannot change"));
                    }
                    Some(StepState::Cancelled) => {
                        return Err(format!(
                            "step {step} is cancelled; write its step line again to reuse it"
                        ));
                    }
                    Some(state) if state.holds() && !self.held_at_start.contains(&step) => {
                        return Err(format!(
                            "step {step} did not finish; write its step line again to retry it"
                        ));
                    }
                    Some(state) if state.holds() => {
                        self.held_at_start.retain(|&held| held != step);
                        self.drop_queued(step);
                        let held = self.step_mut(step).expect("step exists");
                        held.state = StepState::Queued;
                        held.acts.clear();
                    }
                    Some(_) => {}
                }
                self.last_act = action.id;
                self.step_mut(step)
                    .expect("step exists")
                    .acts
                    .push(action.id);
                self.acts.push(Act {
                    action: action.clone(),
                    state: ActState::Queued,
                    aim: None,
                    opened: false,
                    unread: false,
                    window: None,
                    opens_menu: false,
                    led_to: None,
                });
                Ok(())
            }
            Record::Cancel(id) => {
                match self.step(*id).map(|step| &step.state) {
                    None => return Err(format!("step {id} is not in the plan")),
                    Some(StepState::Done) => {
                        return Err(format!("step {id} is done and cannot change"));
                    }
                    Some(_) => {}
                }
                self.drop_queued(*id);
                self.step_mut(*id).expect("step exists").state = StepState::Cancelled;
                Ok(())
            }
            Record::Ask(_) | Record::Done(_) => Ok(()),
        }
    }

    fn complete(&self, step: &Step) -> bool {
        step.state == StepState::Queued
            && self.open != Some(step.id)
            && !self
                .unconfirmed_points()
                .any(|act| act.action.step == step.id)
            && !step.acts.is_empty()
            && step.acts.iter().all(|id| {
                matches!(
                    self.act(*id).map(|act| &act.state),
                    Some(ActState::Verified(_))
                )
            })
    }

    pub fn next(&self) -> Next {
        let mut held = None;
        for step in &self.steps {
            if step.state.finished() {
                continue;
            }
            let queued = step
                .acts
                .iter()
                .filter_map(|id| self.act(*id))
                .find(|act| act.state == ActState::Queued);
            // Only a wait plays behind a held step: it sends nothing, and what the step
            // did may still show.
            if let Some(held) = held {
                match queued {
                    Some(act) if matches!(act.action.op, Op::Wait { .. }) => {
                        return Next::Run(act.action.id);
                    }
                    _ => return Next::Held(held),
                }
            }
            if step.state.holds() {
                held = Some(step.id);
                continue;
            }
            if step.acts.is_empty() {
                return Next::Waiting(step.id);
            }
            if let Some(act) = queued {
                return Next::Run(act.action.id);
            }
            if self.open == Some(step.id) {
                return Next::Waiting(step.id);
            }
        }
        held.map_or(Next::Idle, Next::Held)
    }

    /// Mark complete steps before `step` done: the run has moved past them,
    /// so no more actions can join them.
    pub fn seal_before(&mut self, step: StepId) {
        let position = self.steps.iter().position(|s| s.id == step).unwrap_or(0);
        self.seal(position);
    }

    /// Mark every complete step done, at the end of a reply.
    pub fn seal_all(&mut self) {
        self.seal(self.steps.len());
    }

    fn seal(&mut self, until: usize) {
        let complete: Vec<bool> = self.steps[..until]
            .iter()
            .map(|s| self.complete(s))
            .collect();
        for (step, complete) in self.steps.iter_mut().zip(complete) {
            if complete {
                step.state = StepState::Done;
            }
        }
    }

    /// Point actions sent with no change seen, or held and never sent, that nothing has
    /// made good since: no later action of the same step retried it with a confirmed
    /// effect (see [`retries`]). Anything else, such as a hover or scroll there, a click
    /// on another control, or an inspect, never makes one good.
    pub fn unconfirmed_points(&self) -> impl Iterator<Item = &Act> {
        self.acts.iter().filter(|act| {
            matches!(act.state, ActState::Unverified | ActState::Failed(_))
                && matches!(act.action.op, Op::Point { .. })
                && !self.acts.iter().any(|later| {
                    later.action.step == act.action.step
                        && later.action.id > act.action.id
                        && matches!(later.state, ActState::Verified(_))
                        && retries(act, later)
                })
        })
    }

    /// The last action Howl sent, an inspect aside, when it showed no change or failed
    /// once sent: whatever the plan said after it, nothing proves the screen it left.
    pub fn unproven_last(&self) -> Option<&Act> {
        self.sent
            .iter()
            .rev()
            .filter_map(|id| self.act(*id))
            .find(|act| !matches!(act.action.op, Op::Inspect { .. } | Op::Wait { .. }))
            .filter(|act| !matches!(act.state, ActState::Verified(_)))
    }

    /// Whether any action was handed to the executor, whatever came of it: a toggle whose
    /// checkbox already reads as wanted is confirmed without it.
    pub fn sent_any(&self) -> bool {
        !self.sent.is_empty()
    }

    /// The clicks, key presses and checkbox changes Howl sent whose result nothing shows,
    /// in the order they were sent, whether they were seen to respond or not. Cancelling or
    /// rewriting their step does not take them back, and only a proven result of their own
    /// (see [`StepQueue::prove`]) or what [`settles`] says makes one good.
    pub fn unresolved(&self) -> impl DoubleEndedIterator<Item = &Act> {
        self.sent.iter().enumerate().filter_map(|(at, id)| {
            let act = self.act(*id)?;
            let mut later = self.sent[at + 1..].iter().filter_map(|id| self.act(*id));
            let settled = act.led_to.is_some() || later.any(|later| settles(act, later));
            ((act.action.op.only_seen_to_respond() || act.unread) && !settled).then_some(act)
        })
    }

    /// Whether any action of step `step` was handed to the executor.
    pub fn sent_in_step(&self, step: StepId) -> bool {
        self.sent
            .iter()
            .filter_map(|id| self.act(*id))
            .any(|act| act.action.step == step)
    }

    /// Note that action `id` is being handed to the executor in `window`, and whether it is
    /// a click on a menu.
    pub fn send(&mut self, id: ActId, window: Option<u64>, opens_menu: bool) {
        self.sent.retain(|&sent| sent != id);
        self.sent.push(id);
        if let Some(act) = self.act_mut(id) {
            (act.window, act.opens_menu) = (window, opens_menu);
        }
    }

    /// Every action handed to the executor, in the order it was sent.
    pub fn sent(&self) -> impl DoubleEndedIterator<Item = &Act> {
        self.sent.iter().filter_map(|id| self.act(*id))
    }

    /// Howl saw for itself what action `id` came to. That settles it and the actions that led
    /// to it: the click that opened its dialog and what was typed there, and the click on the
    /// menu right before.
    ///
    /// Of what was typed, only text in `name_box` led to it.
    pub fn prove(&mut self, id: ActId, name_box: Option<ControlId>) {
        let sent: Vec<&Act> = self.sent().collect();
        let Some(at) = sent.iter().position(|act| act.action.id == id) else {
            return;
        };
        let window = sent[at].window;
        let opener = sent[..at]
            .iter()
            .rposition(|act| act.window != window)
            .filter(|&opener| sent[opener].opened);
        let typed = sent[opener.map_or(at, |opener| opener + 1)..at]
            .iter()
            .filter(|act| {
                matches!(act.action.op, Op::Type { control, .. } if Some(control) == name_box)
            });
        let first = opener.unwrap_or(at);
        let menu = sent[..first]
            .last()
            .filter(|act| act.opens_menu && act.window == sent[first].window);
        let led: Vec<ActId> = typed
            .chain(menu)
            .chain([&sent[first], &sent[at]])
            .map(|act| act.action.id)
            .collect();
        for act in self.acts.iter_mut() {
            if led.contains(&act.action.id) {
                act.led_to = Some(id);
            }
        }
    }

    /// The screen changed by itself before action `at` played: drop it and every other
    /// queued action, all planned for a screen that is gone, and hold its step for
    /// `reason`. Steps behind it stay in the plan with no actions, for the model to plan
    /// again or cancel.
    pub fn replan(&mut self, at: ActId, reason: String) {
        let Some(held) = self.act(at).map(|act| act.action.step) else {
            return;
        };
        self.drop_pending();
        if let Some(step) = self.step_mut(held) {
            step.state = StepState::Failed(reason);
        }
    }

    /// The user corrected the task: drop every action that has not played, all planned
    /// before the correction, so none plays unless the model plans it again. Their steps
    /// stay in the plan for the model to plan again or cancel; one that had begun is held,
    /// so the rest of it is not taken as done.
    pub fn supersede(&mut self) {
        for (step, act) in self.drop_pending() {
            let Some(left) = self.step_mut(step) else {
                continue;
            };
            if left.acts.is_empty() {
                self.superseded.push(step);
            } else if left.state == StepState::Queued {
                left.state = cut_short(act);
            }
        }
    }

    /// Drop every queued action, leaving its step in the plan without it.
    fn drop_pending(&mut self) -> Vec<(StepId, ActId)> {
        let mut dropped = Vec::new();
        for act in &mut self.acts {
            if act.state == ActState::Queued {
                act.state = ActState::Dropped;
                dropped.push((act.action.step, act.action.id));
            }
        }
        for step in &mut self.steps {
            step.acts.retain(|act| !dropped.contains(&(step.id, *act)));
        }
        dropped
    }

    /// Note that action `id` was seen to open a dialog.
    pub fn open_dialog(&mut self, id: ActId) {
        if let Some(act) = self.act_mut(id) {
            act.opened = true;
        }
    }

    /// Note that nothing could read what the checkbox changed by action `id` came to.
    pub fn leave_unread(&mut self, id: ActId) {
        if let Some(act) = self.act_mut(id) {
            act.unread = true;
        }
    }

    /// Confirm the checkbox changes that `screen` shows came to the state they asked for,
    /// now that it can be read.
    pub fn read(&mut self, screen: &Snapshot) {
        for act in self.acts.iter_mut().filter(|act| act.unread) {
            if let Op::Toggle {
                control,
                to: Some(to),
            } = act.action.op
                && let Some(row) = screen.control(control)
                && row.toggled() == Some(to)
            {
                act.unread = false;
                act.state = ActState::Verified(format!("\"{}\" is now {}", row.name, to.name()));
            }
        }
    }

    /// Confirm an action Howl could see only later, such as an inspect once its
    /// screenshot was shown: its step continues as if it had been confirmed at once. When
    /// the actions after it were dropped meanwhile, the step is held for them instead.
    pub fn confirm(&mut self, id: ActId, seen: String) {
        let Some(act) = self.act_mut(id) else {
            return;
        };
        if act.state != ActState::Unverified {
            return;
        }
        act.state = ActState::Verified(seen);
        let step = act.action.step;
        let dropped = self
            .acts
            .iter()
            .find(|act| {
                act.action.step == step && act.action.id > id && act.state == ActState::Dropped
            })
            .map(|act| act.action.id);
        if let Some(step) = self.step_mut(step)
            && step.state == StepState::Unverified
            && step.acts.contains(&id)
        {
            step.state = dropped.map_or(StepState::Queued, cut_short);
        }
    }

    /// Record where the executor found point action `id` aimed.
    pub fn aim_point(&mut self, id: ActId, aim: Aim) {
        if let Some(act) = self.act_mut(id) {
            act.aim = Some(aim);
        }
    }

    /// Drop the queued actions behind a step that holds the plan that are among
    /// `guesses`, the actions planned for a screen an earlier action would open: that
    /// screen did not come. Other steps stay held.
    pub fn cancel_guesses(&mut self, guesses: impl Fn(ActId) -> bool) {
        let Some(held) = self.steps.iter().position(|step| step.state.holds()) else {
            return;
        };
        let dropped: Vec<ActId> = self.steps[held + 1..]
            .iter()
            .filter(|step| step.state == StepState::Queued)
            .flat_map(|step| step.acts.iter().copied())
            .filter(|&id| guesses(id))
            .collect();
        for id in dropped {
            self.drop_guess(id);
        }
    }

    /// Drop a queued action planned for a screen that did not come, or that would undo
    /// what the task just did. A step left with
    /// no actions is cancelled.
    pub fn drop_guess(&mut self, id: ActId) {
        let Some(act) = self.act_mut(id).filter(|act| act.state == ActState::Queued) else {
            return;
        };
        act.state = ActState::Dropped;
        let step = act.action.step;
        self.guessed_away = true;
        if let Some(step) = self.step_mut(step) {
            step.acts.retain(|&act| act != id);
            if step.acts.is_empty() {
                step.state = StepState::Cancelled;
            }
        }
    }

    /// Aim an action that names its control at the control found by that name.
    pub fn aim(&mut self, id: ActId, control: ControlId) {
        if let Some(act) = self.act_mut(id) {
            act.action.op.aim(control);
        }
    }

    /// Record what happened to an action that was tried.
    pub fn record(&mut self, id: ActId, state: ActState) {
        let Some(act) = self.act_mut(id) else {
            return;
        };
        act.state = state.clone();
        let step = act.action.step;
        let step_state = match state {
            ActState::Failed(reason) => StepState::Failed(reason),
            ActState::Unverified => StepState::Unverified,
            ActState::Declined => StepState::Declined,
            ActState::Queued | ActState::Verified(_) | ActState::Dropped => return,
        };
        if let Some(step) = self.step_mut(step) {
            step.state = step_state;
        }
    }

    /// Why `done` cannot be accepted yet, or `None` when every step is done or
    /// cancelled and, if guesses were dropped, some action was confirmed.
    pub fn done_refusal(&self) -> Option<String> {
        let mut blocked = false;
        let mut open = Vec::new();
        for step in &self.steps {
            if step.state.finished() {
                continue;
            }
            let unconfirmed = self
                .unconfirmed_points()
                .any(|act| act.action.step == step.id);
            let status = match &step.state {
                StepState::Failed(_) => "failed",
                StepState::Unverified => "was not confirmed",
                _ if unconfirmed => "has a point action that was not confirmed",
                StepState::Declined => "was declined",
                _ if step.acts.is_empty() => "has no actions",
                _ if blocked => "is held",
                _ => "is queued",
            };
            blocked |= step.state.holds() || step.acts.is_empty();
            open.push(format!("step {} {:?} {status}", step.id, step.goal));
        }
        if !open.is_empty() {
            return Some(format!(
                "Not done yet: {}. Finish or cancel these steps, then say done.",
                open.join("; ")
            ));
        }
        (self.guessed_away
            && !self.acts.iter().any(|act| {
                matches!(act.state, ActState::Verified(_))
                    && !matches!(act.action.op, Op::Inspect { .. })
            }))
        .then(|| {
            "Not done yet: no action was confirmed, and the actions planned for a screen that did not come were dropped. Act again, or ask the user."
                .to_owned()
        })
    }

    /// The plan as the model sees it on the next turn.
    pub fn summary(&self) -> String {
        if self.steps.is_empty() {
            return "Plan: empty".into();
        }
        let mut lines = vec!["Plan:".to_owned()];
        for step in &self.steps {
            let last = step.acts.last().and_then(|id| self.act(*id));
            let status = match (&step.state, last) {
                (
                    StepState::Done,
                    Some(Act {
                        state: ActState::Verified(seen),
                        ..
                    }),
                ) => {
                    let seen = seen.replace('\n', " ");
                    let mut unresolved = self
                        .unresolved()
                        .filter(|act| step.acts.contains(&act.action.id))
                        .peekable();
                    if unresolved.peek().is_none() {
                        format!("done ({seen})")
                    } else if unresolved.all(|act| act.opened) {
                        format!("played ({seen})")
                    } else {
                        format!("played ({seen}, result not checked)")
                    }
                }
                (StepState::Done, _) => "done".to_owned(),
                (StepState::Cancelled, _) => "cancelled".to_owned(),
                (StepState::Declined, _) => "declined by the user".to_owned(),
                (StepState::Failed(reason), _) => {
                    let act = step.acts.iter().rev().find(|id| {
                        matches!(self.act(**id).map(|a| &a.state), Some(ActState::Failed(_)))
                    });
                    match act {
                        Some(act) => format!("failed (act {act}: {reason})"),
                        None => format!("failed ({reason})"),
                    }
                }
                (StepState::Unverified, _) => {
                    let act = step.acts.iter().rev().find(|id| {
                        matches!(self.act(**id).map(|a| &a.state), Some(ActState::Unverified))
                    });
                    format!(
                        "unverified (act {} showed no change)",
                        act.copied().unwrap_or_default()
                    )
                }
                (StepState::Queued, None) if self.superseded.contains(&step.id) => {
                    "queued, not started: the latest instruction came first. Cancel it if that instruction replaces it, or plan it again if it is still wanted".to_owned()
                }
                (StepState::Queued, None) => "queued, no actions yet".to_owned(),
                (StepState::Queued, Some(_)) => {
                    let queued: Vec<String> = step
                        .acts
                        .iter()
                        .filter(|id| self.act(**id).is_some_and(|a| a.state == ActState::Queued))
                        .map(ToString::to_string)
                        .collect();
                    match queued.len() {
                        0 => "queued, actions confirmed".to_owned(),
                        1 => format!("queued (act {} to play)", queued[0]),
                        _ => format!("queued (acts {} to play)", queued.join(", ")),
                    }
                }
            };
            let goal = if step.goal.is_empty() {
                step.acts
                    .iter()
                    .rev()
                    .find_map(|id| match self.act(*id).map(|act| &act.state) {
                        Some(ActState::Verified(seen)) => Some(seen.replace('\n', " ")),
                        _ => None,
                    })
                    .filter(|seen| !status.contains(seen.as_str()))
            } else {
                Some(step.goal.clone())
            };
            match goal {
                Some(goal) => lines.push(format!("step {} {status}: {goal}", step.id)),
                None => lines.push(format!("step {} {status}", step.id)),
            }
        }
        lines.join("\n")
    }
}

/// The state of a step that had begun when its action `act` was dropped: held, so the
/// rest of it is not taken as done.
fn cut_short(act: ActId) -> StepState {
    StepState::Failed(format!(
        "act {act} was dropped before it played; what played before it stays done, so plan only the rest"
    ))
}

/// How far apart, in pixels of the window's client area, a point action and its retry
/// may be.
const RETRY_REACH: u32 = 16;
/// How far apart they may be on a container, such as a canvas, where a painted
/// neighbour a few pixels further is a different target.
const CONTAINER_REACH: u32 = 4;

/// Whether `later` shows what `act`, a click, key press or checkbox change, was for, or
/// speaks for it. A later change of the same checkbox to a state speaks for the earlier
/// ones.
/// Text read back from the very field a click was on does, and so does a focus or text
/// seen after a key that only moves the focus or selection. The same action done again
/// and seen to respond speaks for one that showed nothing: it is unresolved itself. A
/// result anywhere else says nothing about `act`.
fn settles(act: &Act, later: &Act) -> bool {
    if !matches!(later.state, ActState::Verified(_)) {
        return false;
    }
    match (&act.action.op, &later.action.op) {
        (
            Op::Click { control } | Op::Double { control },
            Op::Type {
                control: typed_in, ..
            },
        ) => control == typed_in,
        (
            Op::Toggle { control, .. },
            Op::Toggle {
                control: again,
                to: Some(_),
            },
        ) => control == again,
        (press, Op::Type { .. } | Op::Focus { .. }) if press.only_navigates() => true,
        (sent, again) => {
            !matches!(act.state, ActState::Verified(_)) && sent.signature() == again.signature()
        }
    }
}

/// Whether `later` retries point action `held`: the same use of the pointer, a click
/// or double click for either, aimed, as the executor found both, into the same window
/// at about the same pixel of it and the same UI element, at both ends for a drag. Where
/// that element is no click target but a container, such as a canvas, `later` must also
/// be aimed within a few pixels of it and have changed the held end's own pixels from
/// right before its press, as a click on a painted neighbour, or a hover tint, does not.
/// Where either was never aimed or no element was identified, nothing shows it is a
/// retry.
fn retries(held: &Act, later: &Act) -> bool {
    let (Op::Point { pointer: first, .. }, Op::Point { pointer: again, .. }) =
        (&held.action.op, &later.action.op)
    else {
        return false;
    };
    let same_use = match (first, again) {
        (Pointer::Click | Pointer::Double, Pointer::Click | Pointer::Double)
        | (Pointer::Hover, Pointer::Hover)
        | (Pointer::Drag(_), Pointer::Drag(_)) => true,
        (Pointer::Scroll(a), Pointer::Scroll(b)) => a.signum() == b.signum(),
        _ => false,
    };
    let (Some(first), Some(again)) = (&held.aim, &later.aim) else {
        return false;
    };
    same_use
        && first.window == again.window
        && first.ends.len() == again.ends.len()
        && first.ends.iter().zip(&again.ends).all(|(one, other)| {
            one.at.x.abs_diff(other.at.x) <= RETRY_REACH
                && one.at.y.abs_diff(other.at.y) <= RETRY_REACH
                && one.element.is_some()
                && one.element == other.element
                && (one.click_target
                    || one.at.x.abs_diff(other.at.x) <= CONTAINER_REACH
                        && one.at.y.abs_diff(other.at.y) <= CONTAINER_REACH
                        && again.changed.contains(&one.at))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::{
        action::{Op, Point},
        boundary::{AimEnd, Control},
        reply::parse_line,
    };

    fn table() -> Snapshot {
        Snapshot {
            version: 1,
            window: "Form".into(),
            window_id: None,
            controls: (1..=5)
                .map(|id| Control {
                    id,
                    role: "edit".into(),
                    name: format!("Field {id}"),
                    value: String::new(),
                    enabled: true,
                })
                .collect(),
            focus: None,
        }
    }

    fn apply(queue: &mut StepQueue, line: &str) -> Result<(), String> {
        queue.apply(&parse_line(line).unwrap(), &table())
    }

    #[test]
    fn only_a_confirmed_retry_on_the_same_element_makes_good_a_held_point() {
        let aim = |x: u32, y: u32, element: Option<i32>| Aim {
            window: Some(7),
            ends: vec![AimEnd {
                at: Point { x, y },
                element: element.map(|id| vec![id]),
                click_target: true,
            }],
            changed: Vec::new(),
        };
        let held = r#"{"act":1,"step":1,"do":"click","at":[100,80],"what":"blue button"}"#;
        let click = r#"{"act":2,"step":1,"do":"click","at":[104,77],"what":"button"}"#;
        for (later, aimed, confirmed, cleared) in [
            (
                r#"{"act":2,"step":1,"do":"hover","at":[100,80],"what":"blue button"}"#,
                Some(aim(200, 160, Some(5))),
                true,
                false,
            ),
            (
                r#"{"act":2,"step":1,"do":"scroll","at":[100,80],"lines":3,"what":"list"}"#,
                Some(aim(200, 160, Some(5))),
                true,
                false,
            ),
            (
                r#"{"act":2,"step":1,"do":"click","control":1}"#,
                None,
                true,
                false,
            ),
            (click, Some(aim(214, 160, Some(6))), true, false),
            (click, Some(aim(260, 160, Some(5))), true, false),
            (click, Some(aim(200, 160, None)), true, false),
            (click, None, true, false),
            (click, Some(aim(208, 154, Some(5))), false, false),
            (click, Some(aim(208, 154, Some(5))), true, true),
            (
                r#"{"act":2,"step":1,"do":"double","at":[300,30],"what":"button"}"#,
                Some(aim(195, 165, Some(5))),
                true,
                true,
            ),
        ] {
            for held_as in [ActState::Failed("held".into()), ActState::Unverified] {
                let mut queue = StepQueue::default();
                for line in [r#"{"step":1,"goal":"The button is pressed"}"#, held, later] {
                    apply(&mut queue, line).unwrap();
                }
                queue.aim_point(1, aim(200, 160, Some(5)));
                queue.record(1, held_as.clone());
                if let Some(aimed) = aimed.clone() {
                    queue.aim_point(2, aimed);
                }
                queue.record(
                    2,
                    if confirmed {
                        ActState::Verified("the window changed".into())
                    } else {
                        ActState::Unverified
                    },
                );
                assert_eq!(
                    queue.unconfirmed_points().count() == 0,
                    cleared,
                    "{later} aimed {aimed:?} after {held_as:?}"
                );
            }
        }
    }

    #[test]
    fn a_retry_on_a_canvas_counts_only_once_it_changed_the_held_points_own_pixels() {
        let held_at = Point { x: 123, y: 60 };
        let aim = |x: u32, changed: Vec<Point>| Aim {
            window: Some(7),
            ends: vec![AimEnd {
                at: Point { x, y: 60 },
                element: Some(vec![-1]),
                click_target: false,
            }],
            changed,
        };
        for (name, retry, cleared) in [
            ("a painted neighbour changed", aim(133, Vec::new()), false),
            ("the held target changed", aim(121, vec![held_at]), true),
            (
                "a neighbour 5 px away shaded the held target",
                aim(118, vec![held_at]),
                false,
            ),
            (
                "another earlier point changed",
                aim(121, vec![Point { x: 300, y: 60 }]),
                false,
            ),
        ] {
            let mut queue = StepQueue::default();
            for line in [
                r#"{"step":1,"goal":"The square is red"}"#,
                r#"{"act":1,"step":1,"do":"click","at":[123,60],"what":"square"}"#,
                r#"{"act":2,"step":1,"do":"click","at":[125,60],"what":"square"}"#,
            ] {
                apply(&mut queue, line).unwrap();
            }
            queue.aim_point(1, aim(123, Vec::new()));
            queue.record(1, ActState::Failed("held".into()));
            queue.aim_point(2, retry);
            queue.record(2, ActState::Verified("the window changed".into()));
            assert_eq!(queue.unconfirmed_points().count() == 0, cleared, "{name}");
        }
    }

    #[test]
    fn steps_run_in_order_and_holds_stop_everything_behind_them() {
        let mut queue = StepQueue::default();
        for line in [
            r#"{"step":1,"goal":"A"}"#,
            r#"{"act":1,"step":1,"do":"click","control":1}"#,
            r#"{"step":2,"goal":"B"}"#,
            r#"{"act":2,"step":2,"do":"click","control":2}"#,
        ] {
            apply(&mut queue, line).unwrap();
        }
        assert_eq!(queue.next(), Next::Run(1));
        queue.record(1, ActState::Unverified);
        assert_eq!(queue.next(), Next::Held(1));
        // A retry without the step line, in the next reply, resets the held step and
        // takes the next act.
        queue.begin_reply();
        apply(&mut queue, r#"{"act":3,"step":1,"do":"click","control":1}"#).unwrap();
        assert_eq!(queue.next(), Next::Run(3));
        queue.record(3, ActState::Verified("clicked".into()));
        assert_eq!(
            queue.next(),
            Next::Waiting(1),
            "more actions may still join step 1"
        );
        queue.close();
        assert_eq!(queue.next(), Next::Run(2));
        queue.seal_before(2);
        assert_eq!(queue.step(1).unwrap().state, StepState::Done);
        assert_eq!(
            apply(&mut queue, r#"{"step":1,"goal":"A"}"#),
            Err("step 1 is done and cannot change".into())
        );
    }

    #[test]
    fn an_act_declares_its_step_and_the_summary_names_what_it_verified() {
        let mut queue = StepQueue::default();
        apply(&mut queue, r#"{"act":1,"step":2,"do":"click","control":1}"#).unwrap();
        let step = queue.step(2).unwrap();
        assert_eq!(
            (step.goal.as_str(), step.state.clone()),
            ("", StepState::Queued)
        );
        assert_eq!(step.acts, [1]);
        assert_eq!(queue.summary(), "Plan:\nstep 2 queued (act 1 to play)");
        queue.record(1, ActState::Verified("the Save dialog is open".into()));
        queue.close();
        queue.seal_all();
        assert_eq!(
            queue.summary(),
            "Plan:\nstep 2 done (the Save dialog is open)"
        );
    }

    #[test]
    fn edits_name_the_problem() {
        let mut queue = StepQueue::default();
        apply(&mut queue, r#"{"step":1,"goal":"A"}"#).unwrap();
        apply(&mut queue, r#"{"act":4,"step":1,"do":"click","control":1}"#).unwrap();
        for (line, problem) in [
            (
                r#"{"act":4,"step":1,"do":"click","control":1}"#,
                "act 4 is used already; the next act id is 5",
            ),
            (
                r#"{"act":5,"step":1,"do":"click","control":9}"#,
                "control 9 is not in the controls table",
            ),
            (
                r#"{"act":5,"step":1,"do":"drag","control":1,"onto":9}"#,
                "control 9 is not in the controls table",
            ),
            (r#"{"cancel":3}"#, "step 3 is not in the plan"),
        ] {
            assert_eq!(apply(&mut queue, line), Err(problem.into()), "{line}");
        }
        apply(&mut queue, r#"{"cancel":1}"#).unwrap();
        assert_eq!(queue.act(4).unwrap().state, ActState::Dropped);
        assert_eq!(
            apply(&mut queue, r#"{"act":5,"step":1,"do":"click","control":1}"#),
            Err("step 1 is cancelled; write its step line again to reuse it".into())
        );
        assert_eq!(queue.next(), Next::Idle);
        assert_eq!(queue.done_refusal(), None);
    }

    #[test]
    fn a_superseded_action_behind_a_held_step_stays_dropped_once_that_step_is_cancelled() {
        for corrected in [false, true] {
            let mut queue = StepQueue::default();
            for line in [
                r#"{"act":1,"step":1,"do":"click","control":1}"#,
                r#"{"act":2,"step":2,"do":"click","control":2}"#,
            ] {
                apply(&mut queue, line).unwrap();
            }
            queue.record(1, ActState::Unverified);
            if corrected {
                queue.supersede();
            }
            apply(&mut queue, r#"{"cancel":1}"#).unwrap();
            let next = if corrected {
                Next::Waiting(2)
            } else {
                Next::Run(2)
            };
            assert_eq!(queue.next(), next);
        }
    }

    #[test]
    fn done_is_refused_while_any_step_is_open() {
        let mut queue = StepQueue::default();
        for line in [
            r#"{"step":1,"goal":"A"}"#,
            r#"{"act":1,"step":1,"do":"click","control":1}"#,
            r#"{"step":2,"goal":"B"}"#,
            r#"{"step":3,"goal":"C"}"#,
            r#"{"act":2,"step":3,"do":"click","control":3}"#,
        ] {
            apply(&mut queue, line).unwrap();
        }
        queue.record(1, ActState::Verified("clicked".into()));
        queue.seal_all();
        assert_eq!(
            queue.done_refusal().unwrap(),
            r#"Not done yet: step 2 "B" has no actions; step 3 "C" is held. Finish or cancel these steps, then say done."#
        );
        assert_eq!(
            queue.summary(),
            "Plan:\nstep 1 done (clicked): A\nstep 2 queued, no actions yet: B\nstep 3 queued (act 2 to play): C"
        );
        assert!(matches!(
            queue.act(2).unwrap().action.op,
            Op::Click { control: 3 }
        ));
    }
}
