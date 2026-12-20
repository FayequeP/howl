//! The app window's run view: what a task is doing step by step, the ending
//! line with the model's whole reply, and the last ten runs of this session.
//!
//! The run store and the layout arithmetic are plain data, so they are tested
//! on every platform; the panel itself is in [`ui`].

use crate::activity_log::Entry;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime},
};

/// How many runs of this session are kept.
pub const RECENT_LIMIT: usize = 10;

/// What one step is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    /// It is the step in progress.
    Running,
    Done,
    Failed,
    /// It was skipped, or the task ended before it ran.
    Skipped,
    /// An approval question is open: the row points at the dialog.
    Waiting,
    /// Not a step: a line the log wrote about the run, such as "stopped by you".
    Note,
}

impl StepState {
    /// The word the row shows, empty for a note.
    pub fn word(self) -> &'static str {
        match self {
            StepState::Running => "Working…",
            StepState::Done => "Done",
            StepState::Failed => "Failed",
            StepState::Skipped => "Not run",
            StepState::Waiting => "Waiting for you",
            StepState::Note => "",
        }
    }
}

/// One row of the run: a step, a question, or a note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// The control it acted on, empty while it runs.
    pub control: String,
    pub action: String,
    /// What came of it, or what was checked.
    pub detail: String,
    pub state: StepState,
}

impl Step {
    pub fn new(action: impl Into<String>, state: StepState) -> Self {
        Self {
            control: String::new(),
            action: action.into(),
            detail: String::new(),
            state,
        }
    }

    /// What the entry says it did, as the log wrote it.
    fn of(entry: &Entry) -> Self {
        Self {
            control: entry.control.clone(),
            action: entry.action.clone(),
            detail: entry.result.clone(),
            state: state_of(entry),
        }
    }

    /// The row's state, read from the log's own words for the result.
    ///
    /// The result field is Howl's fixed vocabulary
    /// (`activity_log::outcome_text`), never model text, so these words are a
    /// stable contract. Anything not known to be a failure reads as done.
    fn completed(&mut self, entry: &Entry) {
        self.control = entry.control.clone();
        self.action = entry.action.clone();
        self.detail = entry.result.clone();
        self.state = state_of(entry);
    }
}

fn state_of(entry: &Entry) -> StepState {
    // A line about the run, not a step it took: a note has no instruction.
    if entry.instruction == "-" {
        return StepState::Note;
    }
    match entry.result.as_str() {
        "waiting for your approval" => StepState::Waiting,
        "will run" | "done" | "sent, no change confirmed" | "shown, nothing was run" => {
            StepState::Done
        }
        "canceled, nothing was run"
        | "skipped by you in preview, nothing was run"
        | "stopped before acting" => StepState::Skipped,
        "no matching control"
        | "more than one control matched, asked which"
        | "blocked"
        | "refused, a password field has focus"
        | "could not act"
        | "not run, it needs your screen"
        | "the window could not be read" => StepState::Failed,
        _ => StepState::Done,
    }
}

/// How the run ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum End {
    #[default]
    Running,
    Done,
    /// It ran, but the change was not confirmed.
    NotConfirmed,
    /// The user stopped it, it timed out, or a limit ended it: the ending line
    /// says which.
    Stopped,
    /// It asked the user something.
    Asked,
    /// It failed, or could not be started.
    Problem,
}

impl End {
    pub fn word(self) -> &'static str {
        match self {
            End::Running => "Working",
            End::Done => "Done",
            End::NotConfirmed => "Not confirmed",
            End::Stopped => "Stopped",
            End::Asked => "Needs your answer",
            End::Problem => "Problem",
        }
    }

    /// The ending, from the tray's outcome and whether the user stopped it.
    pub fn of(
        outcome: Option<howlpc::core::contract::StepOutcome>,
        stopped_by_user: bool,
        question: bool,
    ) -> Self {
        use howlpc::core::contract::StepOutcome;
        use howlpc::verification::contract::Verification;
        if question {
            return End::Asked;
        }
        match outcome {
            None => End::Problem,
            Some(StepOutcome::Completed(Verification::Verified)) => End::Done,
            Some(StepOutcome::Completed(Verification::Unknown)) => End::NotConfirmed,
            Some(StepOutcome::Stopped) if stopped_by_user => End::Stopped,
            Some(StepOutcome::Stopped) => End::Stopped,
            Some(StepOutcome::Ambiguous) => End::Asked,
            Some(_) => End::Problem,
        }
    }
}

/// One run: a request, its steps, and how it ended.
#[derive(Clone, Debug)]
pub struct Run {
    pub id: u64,
    /// The request, masked as the activity log masks it.
    pub request: String,
    /// The app it acted in.
    pub target: Option<String>,
    pub started: SystemTime,
    /// When it started, for elapsed time that a clock change cannot move.
    since: Instant,
    ended: Option<Instant>,
    pub end: End,
    /// The ending line, masked.
    pub ending: String,
    /// The model's whole reply, masked, never cut.
    pub reply: Option<String>,
    pub steps: Vec<Step>,
    /// An approval question is open.
    pub waiting: bool,
}

impl Run {
    pub fn elapsed(&self, now: Instant) -> Duration {
        self.ended
            .unwrap_or(now)
            .saturating_duration_since(self.since)
    }

    pub fn is_running(&self) -> bool {
        self.ended.is_none() && self.end == End::Running
    }

    /// The steps that finished, for "N of M steps done".
    pub fn done_steps(&self) -> usize {
        self.steps
            .iter()
            .filter(|step| step.state == StepState::Done)
            .count()
    }

    /// The steps that are steps, not notes.
    pub fn step_count(&self) -> usize {
        self.steps
            .iter()
            .filter(|step| step.state != StepState::Note)
            .count()
    }

    /// The reply the edit shows: the whole reply, or the ending when there is none.
    pub fn shown_reply(&self) -> &str {
        self.reply.as_deref().unwrap_or(&self.ending)
    }

    /// Whether the ending is the model's own answer to a question.
    pub fn answered(&self) -> bool {
        self.end == End::Asked
    }
}

/// What the planner keeps beside the pill's line for the run view: the request,
/// the ending and the model's reply, each already masked with the text the run
/// typed and the words of the user's notes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunFacts {
    pub request: String,
    pub ending: String,
    pub reply: Option<String>,
}

/// How a run ended, as the tray hands it over.
#[derive(Clone, Copy, Debug, Default)]
pub struct Ending<'a> {
    pub end: End,
    /// The request as remembered at the end, masked; empty keeps the one shown.
    pub request: &'a str,
    /// The ending line, masked and in full; empty keeps the tray's detail.
    pub ending: &'a str,
    /// The model's whole reply, masked.
    pub reply: Option<&'a str>,
}

impl<'a> Ending<'a> {
    /// An ending with no planner facts: the tray's own detail.
    pub fn of(end: End, detail: &'a str) -> Self {
        Self {
            end,
            ending: detail,
            ..Self::default()
        }
    }

    pub fn request(mut self, request: &'a str) -> Self {
        self.request = request;
        self
    }

    pub fn reply(mut self, reply: Option<&'a str>) -> Self {
        self.reply = reply;
        self
    }
}

/// The runs of this session, kept newest last.
#[derive(Default)]
pub struct RunLog {
    runs: VecDeque<Run>,
    /// The request that is running now, if one is.
    current: Option<u64>,
    /// The run the view shows.
    shown: Option<u64>,
    /// Bumped on every change, so a repaint happens only when something moved.
    version: u64,
}

impl RunLog {
    /// A request started: it becomes the shown run.
    pub fn begin(
        &mut self,
        id: u64,
        request: &str,
        target: Option<&str>,
        at: SystemTime,
        now: Instant,
    ) {
        // One request starts only after the last finished; a run still open is
        // closed as stopped rather than left running for ever.
        if let Some(current) = self.current {
            self.end(current, Ending::of(End::Stopped, "Stopped: a new task started."), now);
        }
        let run = Run {
            id,
            request: crate::activity_log::remembered_instruction(
                request,
                &crate::activity_log::Typed::default(),
            ),
            target: target.map(str::to_owned),
            started: at,
            since: now,
            ended: None,
            end: End::Running,
            ending: String::new(),
            reply: None,
            steps: Vec::new(),
            waiting: false,
        };
        self.runs.push_back(run);
        while self.runs.len() > RECENT_LIMIT {
            self.runs.pop_front();
        }
        self.current = Some(id);
        self.shown = Some(id);
        self.touch();
    }

    /// The step in progress, as the pill shows it: "Step 2 of 4: click Save".
    pub fn preview(&mut self, text: &str) {
        let Some(run) = self.current_run() else {
            return;
        };
        let action = match text.strip_prefix("Step ") {
            Some(rest) => rest.split_once(": ").map_or(text, |(_, action)| action),
            None => text,
        };
        // The same step shown again - before and after an approval - stays one row.
        if let Some(last) = run.steps.last_mut()
            && last.state == StepState::Running
        {
            last.action = action.to_owned();
        } else {
            run.steps.push(Step::new(action, StepState::Running));
        }
        self.touch();
    }

    /// A line the activity log recorded.
    pub fn entry(&mut self, entry: &Entry) {
        // A Howl Jr job's lines belong to the job, not to this run.
        if entry.instruction.starts_with("Howl Jr job ") {
            return;
        }
        let Some(run) = self.current_run() else {
            return;
        };
        // An approval's answer is its own row: the step it asked about is still
        // running, and its own line comes later.
        let approval = matches!(
            entry.result.as_str(),
            "will run" | "canceled, nothing was run"
        );
        match run.steps.last_mut() {
            Some(last) if last.state == StepState::Running && !approval => last.completed(entry),
            _ => run.steps.push(Step::of(entry)),
        }
        self.touch();
    }

    /// An approval question opened or closed.
    pub fn waiting(&mut self, open: bool) {
        let Some(run) = self.current_run() else {
            return;
        };
        run.waiting = open;
        if open {
            if !run.steps.iter().any(|step| step.state == StepState::Waiting) {
                let mut row = Step::new("Waiting for your answer", StepState::Waiting);
                row.control = "-".into();
                row.detail = "Answer in the dialog.".into();
                run.steps.push(row);
            }
        } else {
            run.steps.retain(|step| step.state != StepState::Waiting);
        }
        self.touch();
    }

    /// The run ended: the ending line, and the model's reply when it gave one.
    pub fn end(&mut self, id: u64, ending: Ending<'_>, now: Instant) {
        // A second ending - a stop's, then the worker's - finds the run closed.
        if self.current != Some(id) {
            return;
        }
        self.current = None;
        if let Some(run) = self.runs.iter_mut().find(|run| run.id == id) {
            run.ended = Some(now);
            run.end = ending.end;
            run.waiting = false;
            run.ending = ending.ending.to_owned();
            run.reply = ending.reply.map(str::to_owned);
            if !ending.request.is_empty() {
                run.request = ending.request.to_owned();
            }
            for step in &mut run.steps {
                if matches!(step.state, StepState::Running | StepState::Waiting) {
                    step.state = StepState::Skipped;
                    if step.detail.is_empty() {
                        step.detail = "Not run: the task ended first.".into();
                    }
                }
            }
        }
        self.touch();
    }

    /// Show this run, from the recent list or a Details link.
    pub fn show(&mut self, id: u64) {
        if self.runs.iter().any(|run| run.id == id) && self.shown != Some(id) {
            self.shown = Some(id);
            self.touch();
        }
    }

    /// The run the view shows.
    pub fn shown(&self) -> Option<&Run> {
        let id = self.shown?;
        self.runs.iter().find(|run| run.id == id)
    }

    /// The request running now, if one is.
    pub fn current(&self) -> Option<&Run> {
        let id = self.current?;
        self.runs.iter().find(|run| run.id == id)
    }

    /// Whether a request is running.
    pub fn running(&self) -> bool {
        self.current.is_some()
    }

    fn current_run(&mut self) -> Option<&mut Run> {
        let id = self.current?;
        self.runs.iter_mut().find(|run| run.id == id)
    }

    /// The runs, newest first.
    pub fn recent(&self) -> impl Iterator<Item = &Run> {
        self.runs.iter().rev()
    }

    pub fn len(&self) -> usize {
        self.runs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// The version and the shown run's elapsed seconds: what a repaint waits on.
    pub fn stamp(&self, now: Instant) -> (u64, u64) {
        let elapsed = self
            .shown()
            .map(|run| run.elapsed(now).as_secs())
            .unwrap_or(0);
        (self.version, elapsed)
    }

    fn touch(&mut self) {
        self.version += 1;
    }
}

/// The one run store, shared by the tray, the activity log and the panel.
#[derive(Default)]
pub struct Runs {
    log: Mutex<RunLog>,
}

impl Runs {
    pub fn lock(&self) -> MutexGuard<'_, RunLog> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The sink the activity log calls for every entry it records.
    pub fn watch(self: &Arc<Self>) -> Arc<dyn Fn(&Entry) + Send + Sync> {
        let runs = Arc::clone(self);
        Arc::new(move |entry| runs.lock().entry(entry))
    }
}

/// Elapsed time as the header shows it: `0:07`, or `1:02:03`.
pub fn clock(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity_log::Typed;
    use howlpc::{
        actions::contract::Operation,
        core::contract::{Report, StepOutcome},
        uia::contract::{Snapshot, TreeQuality},
        verification::contract::Verification,
    };

    fn at() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    fn step_entry(outcome: StepOutcome) -> Entry {
        let report = Report {
            outcome,
            before: Snapshot {
                version: 1,
                quality: TreeQuality::Usable,
                elements: Vec::new(),
            },
            target: None,
            operation: None,
            gesture: None,
            impact: None,
            bounds: None,
            approved: false,
            suggested: false,
            dialog: None,
            menu_opened: false,
            changed_while_waiting: false,
        };
        Entry::step_after("click Save", &report, &Typed::default())
    }

    #[test]
    fn recent_runs_list_the_last_ten_and_open_one() {
        let now = Instant::now();
        let mut log = RunLog::default();
        for n in 1..=12 {
            log.begin(n, &format!("task {n}"), Some("notes - Notepad"), at(), now);
            log.end(
                n,
                Ending::of(End::Done, &format!("Done: task {n}.")),
                now,
            );
        }
        assert_eq!(log.len(), RECENT_LIMIT, "only ten runs are kept");
        let ids: Vec<u64> = log.recent().map(|run| run.id).collect();
        assert_eq!(ids, [12, 11, 10, 9, 8, 7, 6, 5, 4, 3], "newest first");
        assert_eq!(log.shown().map(|run| run.id), Some(12), "the newest is shown");
        // Clicking an older one shows it, with its header, steps and reply.
        log.show(5);
        let shown = log.shown().expect("a shown run");
        assert_eq!(shown.id, 5);
        assert_eq!(shown.request, "task 5");
        assert_eq!(shown.ending, "Done: task 5.");
    }

    #[test]
    fn the_run_view_shows_each_step_live() {
        let now = Instant::now();
        let mut log = RunLog::default();
        log.begin(7, "save this as notes in Documents", Some("notes - Notepad"), at(), now);
        // The step in progress, as the pill shows it.
        log.preview("Step 1 of 2: click File (menu)");
        let shown = log.shown().expect("a shown run");
        assert_eq!(shown.steps.len(), 1);
        assert_eq!(shown.steps[0].action, "click File (menu)");
        assert_eq!(shown.steps[0].state, StepState::Running);
        // Its log line fills in the control and the result.
        log.entry(&step_entry(StepOutcome::Completed(Verification::Verified)));
        let shown = log.shown().expect("a shown run");
        assert_eq!(shown.steps[0].state, StepState::Done);
        assert_eq!(shown.steps[0].control, "-");
        // A step that failed has its own row.
        log.preview("Step 2 of 2: click Save (button)");
        log.entry(&step_entry(StepOutcome::Unmatched));
        let shown = log.shown().expect("a shown run");
        assert_eq!(shown.steps.len(), 2, "{:?}", shown.steps);
        assert_eq!(shown.steps[1].state, StepState::Failed);
        // The end leaves nothing running.
        log.end(7, Ending::of(End::Done, "Done: saved.").reply(Some("Saved.")), now);
        let shown = log.shown().expect("a shown run");
        assert!(shown.steps.iter().all(|step| step.state != StepState::Running));
    }

    #[test]
    fn an_approval_shows_as_waiting_not_as_a_control() {
        let now = Instant::now();
        let mut log = RunLog::default();
        log.begin(3, "send the draft", None, at(), now);
        log.waiting(true);
        let shown = log.shown().expect("a shown run");
        let row = shown.steps.last().expect("the waiting row");
        assert_eq!(row.state, StepState::Waiting);
        assert_eq!(row.action, "Waiting for your answer");
        assert_eq!(row.detail, "Answer in the dialog.");
        assert!(shown.waiting);
        log.waiting(false);
        let shown = log.shown().expect("a shown run");
        assert!(!shown.waiting);
        assert!(
            shown.steps.iter().all(|step| step.state != StepState::Waiting),
            "the waiting row goes with the box"
        );
    }

    #[test]
    fn the_run_view_keeps_the_full_reply_masked() {
        use crate::activity_log::{HIDDEN_TEXT, NOTE_TEXT, mask_noted, remembered_instruction};
        let now = Instant::now();
        let mut typed = Typed::default();
        typed.note(Some(&Operation::SetValue("SECRET-7731".into())));
        let noted = ["I live at Wisteria Crescent".to_owned()];
        let summary: String = format!(
            "Saved SECRET-7731 under Wisteria Crescent and closed the editor. {}",
            "The note is in Documents. ".repeat(6)
        );
        assert!(summary.chars().count() > 120, "the reply is longer than the cut");
        let mut log = RunLog::default();
        log.begin(4, "save the note", None, at(), now);
        log.end(
            4,
            Ending {
                end: End::Done,
                request: &remembered_instruction("type SECRET-7731 into the box", &typed),
                ending: &mask_noted(&typed.hide(&format!("Done: {summary}")), &noted),
                reply: Some(&mask_noted(&typed.hide(&summary), &noted)),
            },
            now,
        );
        let shown = log.shown().expect("a shown run");
        let reply = shown.reply.clone().expect("the reply is kept");
        assert!(
            reply.chars().count() > 120,
            "the whole reply, not the cut: {reply}"
        );
        assert!(reply.contains("closed the editor"), "{reply}");
        assert!(!reply.contains("SECRET-7731"), "{reply}");
        assert!(!reply.contains("Wisteria"), "{reply}");
        assert!(reply.contains(HIDDEN_TEXT), "{reply}");
        assert!(reply.contains(NOTE_TEXT), "{reply}");
        assert!(!shown.ending.contains("SECRET-7731"), "{}", shown.ending);
        // The request is masked too, and it is the remembered form.
        assert_eq!(
            shown.request,
            remembered_instruction("type SECRET-7731 into the box", &typed)
        );
        assert!(!shown.request.contains("SECRET-7731"), "{}", shown.request);
    }

    #[test]
    fn a_stop_after_the_end_does_not_change_the_run() {
        let now = Instant::now();
        let mut log = RunLog::default();
        log.begin(9, "open the report", None, at(), now);
        log.end(9, Ending::of(End::Done, "Done: opened.").reply(Some("Opened.")), now);
        // A Stop drains after the ending: the finished run keeps its ending.
        log.end(9, Ending::of(End::Stopped, "Stopped."), now);
        let shown = log.shown().expect("a shown run");
        assert_eq!(shown.end, End::Done);
        assert_eq!(shown.ending, "Done: opened.");
        assert_eq!(shown.reply.as_deref(), Some("Opened."));
    }

    #[test]
    fn the_clock_shows_minutes_and_hours() {
        assert_eq!(clock(Duration::from_secs(7)), "0:07");
        assert_eq!(clock(Duration::from_secs(62)), "1:02");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
    }
}
