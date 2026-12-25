//! The app window's run view: what a task is doing step by step, the ending
//! line with the model's whole reply, and the last ten runs of this session.
//!
//! The run store and the layout arithmetic are plain data, so they are tested
//! on every platform; the panel itself is in [`ui`].

use crate::{
    activity_log::{self, Entry},
    models_picker::Rect,
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime},
};

/// How many runs of this session are kept.
pub const RECENT_LIMIT: usize = 10;

/// What a run's request says until its masked facts are known. The instruction
/// itself is never kept here: it may hold text the user typed or a note's words,
/// which only the planner can mask.
pub const WORKING_REQUEST: &str = "Working…";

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
        // The user's yes: the step it was asked about runs next and logs its
        // own result, so the answer is only a note beside it.
        "will run" => StepState::Note,
        "done" | "sent, no change confirmed" | "shown, nothing was run" => StepState::Done,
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

    /// The ending, from the tray's outcome and whether it asked a question.
    pub fn of(outcome: Option<howlpc::core::contract::StepOutcome>, question: bool) -> Self {
        use howlpc::core::contract::StepOutcome;
        use howlpc::verification::contract::Verification;
        if question {
            return End::Asked;
        }
        match outcome {
            None => End::Problem,
            Some(StepOutcome::Completed(Verification::Verified)) => End::Done,
            Some(StepOutcome::Completed(Verification::Unknown)) => End::NotConfirmed,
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
    /// The request, masked as the activity log masks it: [`WORKING_REQUEST`]
    /// until the planner's masked facts arrive.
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
    /// The app the user corrected this run in, once it is done: they may write down a
    /// preference for it. The correction itself is not kept.
    pub teaches: Option<String>,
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
    /// The app the user may write a preference for (see [`Run::teaches`]).
    pub teaches: Option<String>,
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
    /// Reads the user's notes, whose words no ended run keeps.
    notes: Option<fn() -> Vec<String>>,
}

impl RunLog {
    /// A request started: it becomes the shown run. Its request is the neutral
    /// [`WORKING_REQUEST`] until the planner's masked facts arrive at [`end`].
    pub fn begin(&mut self, id: u64, target: Option<&str>, at: SystemTime, now: Instant) {
        // One request starts only after the last finished; a run still open is
        // closed as stopped rather than left running for ever.
        if let Some(current) = self.current {
            self.end(
                current,
                Ending::of(End::Stopped, "Stopped: a new task started."),
                now,
            );
        }
        let run = Run {
            id,
            request: WORKING_REQUEST.to_owned(),
            target: target.map(str::to_owned),
            started: at,
            since: now,
            ended: None,
            end: End::Running,
            ending: String::new(),
            reply: None,
            steps: Vec::new(),
            waiting: false,
            teaches: None,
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
        let action = &kept_preview(action);
        // The same step shown again - before and after an approval or a Go - stays
        // one row, even with notes in between.
        let step = run
            .steps
            .iter()
            .rposition(|step| step.state != StepState::Note);
        match step.map(|index| &mut run.steps[index]) {
            Some(last) if last.state == StepState::Running => last.action = action.to_owned(),
            _ => run.steps.push(Step::new(action, StepState::Running)),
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
        // running, and its own line comes later. So is a note about the run.
        let own_row = matches!(
            entry.result.as_str(),
            "will run" | "canceled, nothing was run"
        ) || state_of(entry) == StepState::Note;
        // Notes after the step do not hide it: the step it belongs to is the
        // last row that is not a note.
        let step = run
            .steps
            .iter()
            .rposition(|step| step.state != StepState::Note);
        match step.map(|index| &mut run.steps[index]) {
            Some(last) if last.state == StepState::Running && !own_row => last.completed(entry),
            _ => run.steps.push(Step::of(entry)),
        }
        self.touch();
    }

    /// Start the run for `id` if it has none yet: a push-to-talk command is heard
    /// before its first preview, and its finished request must still have a run.
    /// Like [`begin`], it keeps no instruction: the masked facts arrive at [`end`].
    pub fn ensure(&mut self, id: u64, target: Option<&str>, at: SystemTime, now: Instant) {
        if self.runs.iter().any(|run| run.id == id) {
            return;
        }
        self.begin(id, target, at, now);
    }

    /// The same request goes on under its new id: an approved action continues
    /// the run it was asked about, so the run view counts it once.
    pub fn continue_as(&mut self, id: u64) {
        let Some(current) = self.current else {
            return;
        };
        if let Some(run) = self.runs.iter_mut().find(|run| run.id == current) {
            run.id = id;
            run.waiting = false;
            self.current = Some(id);
            self.shown = Some(id);
            self.touch();
        }
    }

    /// An approval question opened or closed.
    pub fn waiting(&mut self, open: bool) {
        let Some(run) = self.current_run() else {
            return;
        };
        run.waiting = open;
        if open {
            if !run
                .steps
                .iter()
                .any(|step| step.state == StepState::Waiting)
            {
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
            // From here on the run is a record: whatever wrote its text, it keeps no
            // word of the user's notes.
            let noted = self.notes.map(|read| read()).unwrap_or_default();
            let kept = |text: &str| activity_log::mask_noted(text, &noted);
            run.ended = Some(now);
            run.end = ending.end;
            run.waiting = false;
            run.target = run.target.as_deref().map(kept);
            run.ending = kept(ending.ending);
            run.reply = ending.reply.map(kept);
            if !ending.request.is_empty() {
                run.request = kept(ending.request);
            }
            for step in &mut run.steps {
                step.control = kept(&step.control);
                step.action = kept(&step.action);
                step.detail = kept(&step.detail);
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

    /// Offer to write a preference for `app` after run `id`, when its model said done: a run
    /// closed as stopped offers nothing, whatever its task said later.
    pub fn offer(&mut self, id: u64, app: &str) {
        if let Some(run) = self.runs.iter_mut().find(|run| run.id == id)
            && matches!(run.end, End::Done | End::NotConfirmed)
        {
            run.teaches = Some(app.to_owned());
            self.touch();
        }
    }

    /// The app run `id` offers to write a preference for.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn taught_app(&self, id: u64) -> Option<String> {
        self.runs.iter().find(|run| run.id == id)?.teaches.clone()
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

    fn current_run(&mut self) -> Option<&mut Run> {
        let id = self.current?;
        self.runs.iter_mut().find(|run| run.id == id)
    }

    /// The runs, newest first.
    pub fn recent(&self) -> impl Iterator<Item = &Run> {
        self.runs.iter().rev()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.runs.len()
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
    /// Runs that keep the words of the notes `notes` reads out of each ended run.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn without_words_of(notes: fn() -> Vec<String>) -> Self {
        Self {
            log: Mutex::new(RunLog {
                notes: Some(notes),
                ..RunLog::default()
            }),
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, RunLog> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The sink the activity log calls for every entry it records.
    pub fn watch(self: &Arc<Self>) -> Arc<dyn Fn(&Entry) + Send + Sync> {
        let runs = Arc::clone(self);
        Arc::new(move |entry| runs.lock().entry(entry))
    }
}

/// Where the run view's parts go, in physical pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelLayout {
    pub header: Rect,
    pub request: Rect,
    /// The state and the target.
    pub meta: Rect,
    /// The clock and the progress, on its own line so no target can crowd it.
    pub time: Rect,
    /// The Stop button, while the shown run is running.
    pub stop: Rect,
    pub steps: Rect,
    /// One row per step that fits, from the top of `steps`.
    pub rows: Vec<Rect>,
    pub ending: Rect,
    pub reply_label: Rect,
    /// The read-only reply.
    pub reply: Rect,
    pub recent_title: Rect,
    /// The recent runs' rows, newest first.
    pub recent: Vec<Rect>,
}

const GAP: i32 = 16;
/// The recent runs' column at 96 dpi.
const RECENT_W: i32 = 232;
const HEADER_H: i32 = 64;
const STOP_W: i32 = 64;
const STOP_H: i32 = 28;
/// The Remember button, which takes Stop's place once a corrected run is done.
#[cfg_attr(not(windows), allow(dead_code))]
const REMEMBER_W: i32 = 212;
const STEP_ROW: i32 = 44;
const ENDING_H: i32 = 22;
const REPLY_LABEL_H: i32 = 18;
const REPLY_MIN: i32 = 72;
/// One readable reply line at 96 dpi.
const REPLY_LINE: i32 = 18;
const REPLY_MAX: i32 = 200;
const RECENT_ROW: i32 = 32;
const RECENT_TITLE_H: i32 = 24;
const RECENT_ROW_MIN: i32 = 26;

fn boxed(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
    Rect {
        left,
        top,
        right,
        bottom,
    }
}

/// The pill's preview as the run view may keep it: the value a step is about to
/// type or add is dropped, because it has not been sent and so no masker knows
/// it. The rest of the line still says what will happen, and where.
fn kept_preview(text: &str) -> String {
    // A line that types or adds something is reduced to that: the value, and
    // whatever follows it, may be anything at all, and prose cannot be told
    // apart safely. The target is named again by the step's own log line.
    for verb in ["Typing", "Adding"] {
        if text.starts_with(verb) {
            return format!("{verb} into a control");
        }
    }
    text.to_owned()
}

/// What the run view has to show, so the layout reserves only the room it needs.
#[derive(Clone, Copy, Default)]
pub struct Content {
    /// The kept runs in the recent column.
    pub recent: usize,
    /// The step rows of the shown run.
    pub steps: usize,
    /// Whether the shown run has an ending line.
    pub ending: bool,
    /// No run is shown, so the steps area holds the hint.
    pub hint: bool,
}

/// Lay the run view out for a `width` by `height` panel at `dpi`, with `recent`
/// runs listed.
pub fn layout(width: i32, height: i32, dpi: i32, content: Content) -> PanelLayout {
    let s = |value: i32| crate::models_picker::scale(dpi, value);
    let recent = content.recent;
    let recent_left = (width - s(RECENT_W)).max(0);
    let run_right = (recent_left - s(GAP)).max(0);
    let header = boxed(0, 0, run_right, s(HEADER_H).min(height));
    let stop = boxed(
        (header.right - s(STOP_W)).max(0),
        header.top + s(4),
        header.right,
        (header.top + s(4) + s(STOP_H)).min(header.bottom),
    );
    let request = boxed(
        header.left,
        header.top,
        stop.left - s(8),
        header.top + s(22),
    );
    // The state and the time are never cut by the Stop button: the state
    // word comes first on its line, and the time has the next one.
    let meta = boxed(
        header.left,
        header.top + s(22),
        header.right,
        header.top + s(41),
    );
    let time = boxed(
        header.left,
        header.top + s(41),
        header.right,
        header.top + s(60),
    );
    let steps_top = header.bottom + s(8);
    let rest = (height - steps_top).max(0);
    // The reply never gives up its last readable line: a live or waiting row
    // comes next when there is one, and the ending line takes what is left.
    let line = s(REPLY_LINE);
    let step_room = if content.steps > 0 || content.hint {
        s(STEP_ROW) + s(4)
    } else {
        0
    };
    let ending_room = (if content.ending { s(ENDING_H) } else { 0 })
        .min((rest - s(REPLY_LABEL_H) - line - step_room).max(0));
    let reserved = step_room + ending_room + s(REPLY_LABEL_H);
    let reply_h = (rest * 55 / 100)
        .clamp(s(REPLY_MIN), s(REPLY_MAX))
        .min((rest - reserved).max(line.min(rest)));
    let reply = boxed(0, height - reply_h, run_right, height);
    let reply_label = boxed(
        0,
        (reply.top - s(REPLY_LABEL_H)).max(0),
        run_right,
        reply.top,
    );
    let ending = boxed(
        0,
        (reply_label.top - ending_room).max(steps_top),
        run_right,
        reply_label.top,
    );
    let steps = boxed(0, steps_top, run_right, (ending.top - s(4)).max(steps_top));
    let rows: Vec<Rect> = (0..)
        .map(|index| {
            let top = steps.top + index * s(STEP_ROW);
            boxed(steps.left, top, steps.right, top + s(STEP_ROW))
        })
        .take_while(|row| row.bottom <= steps.bottom)
        .collect();
    let recent_title = boxed(
        recent_left + s(GAP),
        0,
        width,
        s(RECENT_TITLE_H).min(height),
    );
    // Every kept run gets a row: the row shrinks rather than the list dropping
    // its oldest run below the fold, where nothing can scroll to it.
    let rows_h = (height - recent_title.bottom).max(0);
    let row_h = s(RECENT_ROW)
        .min(rows_h / recent.max(1) as i32)
        .max(s(RECENT_ROW_MIN));
    let recent: Vec<Rect> = (0..recent)
        .map(|index| {
            let top = recent_title.bottom + index as i32 * row_h;
            boxed(recent_title.left, top, width, top + row_h)
        })
        .take_while(|row| row.bottom <= height)
        .collect();
    PanelLayout {
        header,
        request,
        meta,
        time,
        stop,
        steps,
        rows,
        ending,
        reply_label,
        reply,
        recent_title,
        recent,
    }
}

/// The Remember button: where Stop was, wider for its words.
#[cfg_attr(not(windows), allow(dead_code))]
fn remember_rect(layout: &PanelLayout, dpi: i32) -> Rect {
    let width = crate::models_picker::scale(dpi, REMEMBER_W);
    Rect {
        left: (layout.stop.right - width).max(layout.header.left),
        ..layout.stop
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

#[cfg(windows)]
pub use ui::Panel;
#[cfg(all(windows, test))]
pub use ui::REMEMBER_ID;

/// The panel itself: a child window of the app window's Home page, with the
/// read-only reply edit and the Stop button. It runs on the tray's own UI thread.
#[cfg(windows)]
#[allow(unsafe_code)]
mod ui {
    use super::*;
    use std::{cell::RefCell, mem::size_of, sync::Arc};
    use windows::{
        Win32::{
            Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
            Graphics::Gdi::{
                BeginPaint, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap,
                CreateCompatibleDC, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH,
                DeleteDC, DeleteObject, DrawTextW, EndPaint, FW_NORMAL, FW_SEMIBOLD, FillRect,
                GetStockObject, HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect, OUT_DEFAULT_PRECIS,
                PAINTSTRUCT, SRCCOPY, ScreenToClient, SelectObject, SetBkMode, SetTextColor,
                TRANSPARENT, WHITE_BRUSH,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED, WM_MOUSELEAVE},
                Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_TAB},
                Shell::{DefSubclassProc, SetWindowSubclass},
                WindowsAndMessaging::{
                    BN_CLICKED, BS_OWNERDRAW, CREATESTRUCTW, CreateWindowExW, DLGC_WANTALLKEYS,
                    DLGC_WANTARROWS, DLGC_WANTCHARS, DefWindowProcW, ES_AUTOVSCROLL, ES_MULTILINE,
                    ES_READONLY, GWLP_USERDATA, GetClientRect, GetWindowLongPtrW, IDC_ARROW,
                    LoadCursorW, MSG, MoveWindow, RegisterClassExW, SW_HIDE, SW_SHOW, SendMessageW,
                    SetWindowLongPtrW, SetWindowTextW, ShowWindow, WM_COMMAND, WM_CREATE,
                    WM_CTLCOLORSTATIC, WM_DRAWITEM, WM_ERASEBKGND, WM_GETDLGCODE, WM_KEYDOWN,
                    WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT,
                    WM_SETFONT, WM_SIZE, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN,
                    WS_EX_CONTROLPARENT, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
                },
            },
        },
        core::{PCWSTR, w},
    };

    /// The reply edit and the Stop button.
    pub const REPLY_ID: usize = 185;
    pub const STOP_ID: usize = 186;
    /// "Remember for next time...", made only once a run offers it.
    pub const REMEMBER_ID: usize = 187;

    const REMEMBER: &str = "Remember for next time...";
    const CLASS: PCWSTR = w!("HowlRunView");

    const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
        COLORREF(r | (g << 8) | (b << 16))
    }
    // The same brand palette as the app window's page (assets/brand/README.md).
    const INK: COLORREF = rgb(0x1F, 0x1E, 0x22);
    const INK_2: COLORREF = rgb(0x55, 0x52, 0x5B);
    const INK_3: COLORREF = rgb(0x6E, 0x6A, 0x75);
    const SURFACE: COLORREF = rgb(0xFF, 0xFF, 0xFF);
    const SUNK: COLORREF = rgb(0xF1, 0xEE, 0xEA);
    const HOVER: COLORREF = rgb(0xED, 0xEA, 0xE6);
    const ACCENT: COLORREF = rgb(0xB4, 0x46, 0x1B);
    const ACCENT_DOWN: COLORREF = rgb(0x96, 0x37, 0x11);
    const SIGNAL: COLORREF = rgb(0xCC, 0x51, 0x20);
    const AMBER_INK: COLORREF = rgb(0x7A, 0x52, 0x00);
    const GREEN_INK: COLORREF = rgb(0x1E, 0x6A, 0x41);
    const SLATE: COLORREF = rgb(0x77, 0x73, 0x7F);
    const LINE_2: COLORREF = rgb(0xED, 0xEB, 0xE8);
    const WHITE: COLORREF = rgb(0xFF, 0xFF, 0xFF);

    // The named DrawText flags: 0x4000 is DT_PATH_ELLIPSIS, which drops the start
    // of prose, and DT_END_ELLIPSIS is 0x8000.
    #[cfg(test)]
    use windows::Win32::Graphics::Gdi::DT_PATH_ELLIPSIS;
    use windows::Win32::Graphics::Gdi::{
        DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    };
    const CENTER: u32 = DT_CENTER.0;
    const RIGHT: u32 = DT_RIGHT.0;
    const V_CENTER: u32 = DT_VCENTER.0;
    const SINGLE: u32 = DT_SINGLELINE.0;
    const NO_PREFIX: u32 = DT_NOPREFIX.0;
    const END_ELLIPSIS: u32 = DT_END_ELLIPSIS.0;
    #[cfg(test)]
    const PATH_ELLIPSIS: u32 = DT_PATH_ELLIPSIS.0;

    struct Fonts {
        strong: HFONT,
        body: HFONT,
        small: HFONT,
        tiny: HFONT,
        mono: HFONT,
        button: HFONT,
    }

    impl Fonts {
        fn new(dpi: i32) -> Self {
            let font = |size: i32, weight: i32, face: PCWSTR| unsafe {
                CreateFontW(
                    -crate::models_picker::scale(dpi, size),
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    DEFAULT_PITCH.0.into(),
                    face,
                )
            };
            Self {
                strong: font(14, FW_SEMIBOLD.0 as i32, w!("Segoe UI")),
                body: font(14, FW_NORMAL.0 as i32, w!("Segoe UI")),
                small: font(13, FW_NORMAL.0 as i32, w!("Segoe UI")),
                tiny: font(12, FW_NORMAL.0 as i32, w!("Segoe UI")),
                mono: font(12, FW_NORMAL.0 as i32, w!("Consolas")),
                button: font(14, FW_SEMIBOLD.0 as i32, w!("Segoe UI")),
            }
        }
    }

    impl Drop for Fonts {
        fn drop(&mut self) {
            unsafe {
                for font in [
                    self.strong,
                    self.body,
                    self.small,
                    self.tiny,
                    self.mono,
                    self.button,
                ] {
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
            }
        }
    }

    struct State {
        window: HWND,
        dpi: i32,
        runs: Arc<Runs>,
        fonts: Fonts,
        reply: HWND,
        stop: HWND,
        /// The Remember button, once a run has offered it.
        remember: Option<HWND>,
        /// The brush the reply edit is painted with.
        background: HBRUSH,
        /// What was last drawn, so a repaint happens only when something moved.
        stamp: (u64, u64),
        shown_reply: String,
        /// The first step row shown.
        scroll: usize,
        /// The first recent row shown when the column cannot hold them all.
        recent_scroll: usize,
        /// The wheel delta not yet a row, kept apart for the steps and Recent.
        wheel_rest: i32,
        recent_wheel_rest: i32,
        /// A recent row under the mouse.
        hover: Option<u64>,
        leaving: bool,
    }

    impl State {
        fn layout(&self, client: RECT) -> PanelLayout {
            let log = self.runs.lock();
            layout(client.right, client.bottom, self.dpi, self.content(&log))
        }

        /// What the shown run and the recent column have, for the layout.
        fn content(&self, log: &RunLog) -> Content {
            let shown = log.shown();
            Content {
                recent: log.recent().count().min(RECENT_LIMIT),
                steps: shown.map_or(0, |run| run.steps.len()),
                ending: shown.is_some_and(|run| !run.ending.is_empty()),
                hint: shown.is_none(),
            }
        }

        /// The first recent row shown: the scroll, held to what the column can hold.
        fn recent_offset(&self, rows: usize, count: usize) -> usize {
            self.recent_scroll.min(count.saturating_sub(rows))
        }

        fn layout_children(&self) {
            let mut client = RECT::default();
            let _ = unsafe { GetClientRect(self.window, &mut client) };
            let layout = self.layout(client);
            unsafe {
                MoveWindow(
                    self.reply,
                    layout.reply.left,
                    layout.reply.top,
                    layout.reply.width(),
                    layout.reply.height(),
                    true,
                )
                .ok();
                MoveWindow(
                    self.stop,
                    layout.stop.left,
                    layout.stop.top,
                    layout.stop.width(),
                    layout.stop.height(),
                    true,
                )
                .ok();
                if let Some(remember) = self.remember {
                    let rect = remember_rect(&layout, self.dpi);
                    MoveWindow(
                        remember,
                        rect.left,
                        rect.top,
                        rect.width(),
                        rect.height(),
                        true,
                    )
                    .ok();
                }
            }
        }

        fn paint(&self, hdc: HDC, client: RECT) {
            let all = Rect {
                left: 0,
                top: 0,
                right: client.right,
                bottom: client.bottom,
            };
            fill(hdc, all, SURFACE);
            let layout = self.layout(client);
            let log = self.runs.lock();
            match log.shown() {
                Some(run) => self.paint_run(hdc, &layout, run),
                None => draw(
                    hdc,
                    self.fonts.body,
                    INK_2,
                    layout.steps,
                    "No runs yet. Type what to do above.",
                    SINGLE,
                ),
            }
            self.paint_recent(hdc, &layout, &log);
        }

        fn paint_run(&self, hdc: HDC, layout: &PanelLayout, run: &Run) {
            let s = |value: i32| crate::models_picker::scale(self.dpi, value);
            // The header: the request, the state, the app and the time.
            let buttons_left = if run.teaches.is_some() {
                remember_rect(layout, self.dpi).left
            } else {
                layout.stop.left
            };
            draw(
                hdc,
                self.fonts.strong,
                INK,
                Rect {
                    right: buttons_left - s(8),
                    ..layout.request
                },
                &run.request,
                SINGLE | END_ELLIPSIS,
            );
            let (word, target, time) = meta_lines(run);
            let (_, color) = state_look(run);
            // Only the target may be cut: the state word is measured and always
            // kept whole, the target takes what is left before the Stop button,
            // and the clock and the progress have their own line.
            let width = text_width(hdc, self.fonts.small, &word);
            let word_rect = Rect {
                right: (layout.meta.left + width).min(layout.meta.right),
                ..layout.meta
            };
            draw(hdc, self.fonts.small, color, word_rect, &word, SINGLE);
            let target_rect = Rect {
                left: (word_rect.right + s(8)).min(layout.meta.right),
                right: (buttons_left - s(8)).max(layout.meta.left),
                ..layout.meta
            };
            if target_rect.left < target_rect.right {
                draw(
                    hdc,
                    self.fonts.small,
                    color,
                    target_rect,
                    &format!("·  {target}"),
                    SINGLE | END_ELLIPSIS,
                );
            }
            draw(
                hdc,
                self.fonts.small,
                INK_2,
                layout.time,
                &time,
                SINGLE | RIGHT,
            );
            // The steps, as many as fit from the scroll position. A run waiting
            // for an answer is scrolled to its end, so the waiting row shows.
            let shown = layout.rows.len();
            let last = run.steps.len().saturating_sub(shown);
            let waiting = run
                .steps
                .last()
                .is_some_and(|step| step.state == StepState::Waiting);
            let scroll = if waiting { last } else { self.scroll.min(last) };
            for (index, (row, step)) in layout
                .rows
                .iter()
                .zip(run.steps.iter().skip(scroll))
                .enumerate()
            {
                self.paint_step(hdc, *row, step, scroll + index + 1);
            }
            if run.steps.len() > shown {
                draw(
                    hdc,
                    self.fonts.tiny,
                    INK_3,
                    row_bottom(layout.steps),
                    &format!(
                        "showing {}-{} of {} steps",
                        scroll + 1,
                        (scroll + shown).min(run.steps.len()),
                        run.steps.len()
                    ),
                    SINGLE | RIGHT | END_ELLIPSIS,
                );
            }
            // The ending line, in the outcome's colour.
            draw(
                hdc,
                self.fonts.small,
                color,
                layout.ending,
                &run.ending,
                SINGLE | END_ELLIPSIS,
            );
            draw(
                hdc,
                self.fonts.tiny,
                INK_3,
                layout.reply_label,
                if run.answered() {
                    "Howl's answer, in full"
                } else if run.reply.is_some() {
                    "The model's summary, in full"
                } else {
                    ""
                },
                SINGLE,
            );
            // A line around the reply edit, which paints its own text.
            frame(hdc, layout.reply, LINE_2);
            let _ = s;
        }

        fn paint_step(&self, hdc: HDC, row: Rect, step: &Step, number: usize) {
            let s = |value: i32| crate::models_picker::scale(self.dpi, value);
            match step.state {
                StepState::Note => {
                    draw(
                        hdc,
                        self.fonts.small,
                        INK_3,
                        row,
                        &format!("· {}", step.detail),
                        SINGLE | V_CENTER | END_ELLIPSIS,
                    );
                    return;
                }
                StepState::Running => fill(hdc, row, SUNK),
                _ => {}
            }
            let number_rect = Rect {
                left: row.left,
                top: row.top + s(4),
                right: row.left + s(24),
                bottom: row.top + s(24),
            };
            draw(
                hdc,
                self.fonts.mono,
                INK_3,
                number_rect,
                &number.to_string(),
                SINGLE | CENTER,
            );
            let state_rect = Rect {
                left: (row.right - s(110)).max(row.left),
                top: row.top + s(4),
                right: row.right,
                bottom: row.top + s(24),
            };
            draw(
                hdc,
                self.fonts.small,
                state_color(step.state),
                state_rect,
                step.state.word(),
                SINGLE | RIGHT,
            );
            draw(
                hdc,
                self.fonts.strong,
                INK,
                Rect {
                    left: number_rect.right + s(8),
                    right: state_rect.left - s(8),
                    top: row.top + s(4),
                    bottom: row.top + s(24),
                },
                &step.action,
                SINGLE | END_ELLIPSIS,
            );
            let detail = match (
                step.control.is_empty() || step.control == "-",
                step.detail.is_empty(),
            ) {
                (true, true) => String::new(),
                (true, false) => step.detail.clone(),
                (false, true) => step.control.clone(),
                (false, false) => format!("{} · {}", step.control, step.detail),
            };
            draw(
                hdc,
                self.fonts.small,
                INK_2,
                Rect {
                    left: number_rect.right + s(8),
                    right: row.right,
                    top: row.top + s(24),
                    bottom: row.bottom,
                },
                &detail,
                SINGLE | END_ELLIPSIS,
            );
        }

        fn paint_recent(&self, hdc: HDC, layout: &PanelLayout, log: &RunLog) {
            let s = |value: i32| crate::models_picker::scale(self.dpi, value);
            draw(
                hdc,
                self.fonts.strong,
                INK,
                layout.recent_title,
                "Recent runs",
                SINGLE | V_CENTER,
            );
            let shown = log.shown().map(|run| run.id);
            let offset = self.recent_offset(layout.recent.len(), log.recent().count());
            for (row, run) in layout.recent.iter().zip(log.recent().skip(offset)) {
                if Some(run.id) == shown {
                    fill(hdc, *row, SUNK);
                } else if self.hover == Some(run.id) {
                    fill(hdc, *row, HOVER);
                }
                draw(
                    hdc,
                    self.fonts.mono,
                    INK_3,
                    Rect {
                        left: row.left + s(4),
                        top: row.top + s(2),
                        right: row.left + s(44),
                        bottom: row.top + s(18),
                    },
                    &clock_of(run.started),
                    SINGLE,
                );
                draw(
                    hdc,
                    self.fonts.small,
                    INK,
                    Rect {
                        left: row.left + s(48),
                        right: row.right - s(4),
                        top: row.top + s(2),
                        bottom: row.top + s(18),
                    },
                    &run.request,
                    SINGLE | END_ELLIPSIS,
                );
                draw(
                    hdc,
                    self.fonts.tiny,
                    state_color_of(run),
                    Rect {
                        left: row.left + s(48),
                        right: row.right - s(4),
                        top: row.top + s(17),
                        bottom: row.bottom,
                    },
                    if run.ending.is_empty() {
                        run.end.word()
                    } else {
                        &run.ending
                    },
                    SINGLE | END_ELLIPSIS,
                );
            }
        }

        fn draw_button(&self, button: &DRAWITEMSTRUCT) {
            let rect = Rect {
                left: button.rcItem.left,
                top: button.rcItem.top,
                right: button.rcItem.right,
                bottom: button.rcItem.bottom,
            };
            let s = |value: i32| crate::models_picker::scale(self.dpi, value);
            let hdc = button.hDC;
            let pressed = button.itemState.0 & ODS_SELECTED.0 != 0;
            let focus = button.itemState.0 & ODS_FOCUS.0 != 0;
            round_fill(hdc, rect, if pressed { ACCENT_DOWN } else { ACCENT }, s(4));
            draw(
                hdc,
                self.fonts.button,
                WHITE,
                inset(rect, s(8), 0),
                if button.CtlID as usize == REMEMBER_ID {
                    REMEMBER
                } else {
                    "Stop"
                },
                SINGLE | V_CENTER | CENTER,
            );
            if focus {
                focus_ring(hdc, rect, self.dpi);
            }
        }

        fn scroll_by(&mut self, lines: i32) {
            let next = (self.scroll as i32 + lines).max(0) as usize;
            if next != self.scroll {
                self.scroll = next;
                unsafe {
                    let _ = InvalidateRect(Some(self.window), None, false);
                }
            }
        }
    }

    /// The glyph and colour of a run's state, as the header shows it.
    fn state_look(run: &Run) -> (&'static str, COLORREF) {
        if run.waiting {
            return ("?", AMBER_INK);
        }
        match run.end {
            End::Running => ("▶", SIGNAL),
            End::Done => ("✓", GREEN_INK),
            End::NotConfirmed => ("?", AMBER_INK),
            End::Stopped => ("■", INK),
            End::Asked => ("?", AMBER_INK),
            End::Problem => ("!", INK),
        }
    }

    fn state_color_of(run: &Run) -> COLORREF {
        state_look(run).1
    }

    fn state_color(state: StepState) -> COLORREF {
        match state {
            StepState::Running => SIGNAL,
            StepState::Done => GREEN_INK,
            StepState::Failed => AMBER_INK,
            StepState::Skipped => SLATE,
            StepState::Waiting => AMBER_INK,
            StepState::Note => INK_3,
        }
    }

    /// A run's start time as `19:30`, local time.
    fn clock_of(at: SystemTime) -> String {
        use windows::Win32::{
            Foundation::{FILETIME, SYSTEMTIME},
            System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
        };
        let since = match at.duration_since(std::time::UNIX_EPOCH) {
            Ok(since) => since,
            Err(_) => return String::new(),
        };
        // 100-ns intervals from 1601 to 1970.
        const EPOCH: u64 = 116_444_736_000_000_000;
        let ticks = EPOCH + since.as_nanos() as u64 / 100;
        let file = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut utc = SYSTEMTIME::default();
        let mut local = SYSTEMTIME::default();
        unsafe {
            if FileTimeToSystemTime(&file, &mut utc).is_err()
                || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err()
            {
                return String::new();
            }
        }
        format!("{:02}:{:02}", local.wHour, local.wMinute)
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    /// How wide `text` is in `font` on `hdc`, by the font's own metrics.
    fn text_width(hdc: HDC, font: HFONT, text: &str) -> i32 {
        use windows::Win32::{Foundation::SIZE, Graphics::Gdi::GetTextExtentPoint32W};
        unsafe {
            let old = SelectObject(hdc, HGDIOBJ(font.0));
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(hdc, &wide(text), &mut size);
            SelectObject(hdc, old);
            size.cx
        }
    }

    fn fill(hdc: HDC, rect: Rect, color: COLORREF) {
        unsafe {
            let brush = CreateSolidBrush(color);
            let rect = RECT {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            };
            FillRect(hdc, &rect, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
    }

    fn round_fill(hdc: HDC, rect: Rect, color: COLORREF, radius: i32) {
        use windows::Win32::Graphics::Gdi::RoundRect;
        unsafe {
            let brush = CreateSolidBrush(color);
            let old = SelectObject(hdc, HGDIOBJ(brush.0));
            let pen = SelectObject(hdc, GetStockObject(windows::Win32::Graphics::Gdi::NULL_PEN));
            let _ = RoundRect(
                hdc,
                rect.left,
                rect.top,
                rect.right,
                rect.bottom,
                radius,
                radius,
            );
            SelectObject(hdc, pen);
            SelectObject(hdc, old);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
    }

    fn frame(hdc: HDC, rect: Rect, color: COLORREF) {
        use windows::Win32::Graphics::Gdi::{CreatePen, NULL_BRUSH, PS_SOLID, RoundRect};
        unsafe {
            let pen = CreatePen(PS_SOLID, 1, color);
            let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
            let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            let _ = RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, 4, 4);
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    fn draw(hdc: HDC, font: HFONT, color: COLORREF, rect: Rect, text: &str, flags: u32) {
        if text.is_empty() {
            return;
        }
        unsafe {
            let old = SelectObject(hdc, HGDIOBJ(font.0));
            SetTextColor(hdc, color);
            SetBkMode(hdc, TRANSPARENT);
            let mut text = wide(text);
            let mut rect = RECT {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            };
            DrawTextW(
                hdc,
                &mut text,
                &mut rect,
                windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(flags | NO_PREFIX),
            );
            SelectObject(hdc, old);
        }
    }

    fn focus_ring(hdc: HDC, rect: Rect, dpi: i32) {
        use windows::Win32::Graphics::Gdi::{CreatePen, NULL_BRUSH, PS_SOLID, RoundRect};
        unsafe {
            let pen = CreatePen(PS_SOLID, 2, ACCENT);
            let old = SelectObject(hdc, HGDIOBJ(pen.0));
            let empty = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            let inset = crate::models_picker::scale(dpi, 3);
            let _ = RoundRect(
                hdc,
                rect.left + inset,
                rect.top + inset,
                rect.right - inset,
                rect.bottom - inset,
                crate::models_picker::scale(dpi, 8),
                crate::models_picker::scale(dpi, 8),
            );
            SelectObject(hdc, empty);
            SelectObject(hdc, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    fn inset(rect: Rect, x: i32, y: i32) -> Rect {
        Rect {
            left: rect.left + x,
            top: rect.top + y,
            right: rect.right - x,
            bottom: rect.bottom - y,
        }
    }

    /// The bottom strip of `rect`, for a line at its foot.
    fn row_bottom(rect: Rect) -> Rect {
        Rect {
            left: rect.left,
            top: (rect.bottom - 16).max(rect.top),
            right: rect.right,
            bottom: rect.bottom,
        }
    }

    fn point(lparam: LPARAM) -> (i32, i32) {
        let x = (lparam.0 & 0xffff) as u16 as i16 as i32;
        let y = ((lparam.0 >> 16) & 0xffff) as u16 as i16 as i32;
        (x, y)
    }

    /// The header's lines: the state word, the target, and the clock with the
    /// progress. All are drawn with the small font.
    fn meta_lines(run: &Run) -> (String, String, String) {
        let (glyph, _) = state_look(run);
        let word = format!(
            "{glyph} {}",
            if run.waiting {
                "Waiting for you"
            } else {
                run.end.word()
            }
        );
        let target = run
            .target
            .clone()
            .unwrap_or_else(|| "no app window".to_owned());
        let time = format!(
            "{}  ·  {}",
            clock_of(run.started),
            if run.is_running() {
                format!("{} elapsed", clock(run.elapsed(Instant::now())))
            } else {
                format!("{} of {} steps done", run.done_steps(), run.step_count())
            }
        );
        (word, target, time)
    }

    /// The panel's handle.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Panel {
        window: HWND,
    }

    impl Panel {
        /// Make the panel inside `parent` at `rect`, at `dpi`.
        pub fn create(parent: HWND, rect: Rect, dpi: i32, runs: Arc<Runs>) -> Option<Self> {
            unsafe {
                let instance: HINSTANCE = GetModuleHandleW(None).ok()?.into();
                let class = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    hCursor: LoadCursorW(None, IDC_ARROW).ok()?,
                    hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
                    lpszClassName: CLASS,
                    ..Default::default()
                };
                let _ = RegisterClassExW(&class);
                let state = Box::new(RefCell::new(State {
                    window: HWND::default(),
                    dpi,
                    runs,
                    fonts: Fonts::new(dpi),
                    reply: HWND::default(),
                    stop: HWND::default(),
                    remember: None,
                    background: CreateSolidBrush(SUNK),
                    stamp: (0, 0),
                    shown_reply: String::new(),
                    scroll: 0,
                    recent_scroll: 0,
                    wheel_rest: 0,
                    recent_wheel_rest: 0,
                    hover: None,
                    leaving: false,
                }));
                let pointer = Box::into_raw(state);
                match CreateWindowExW(
                    WS_EX_CONTROLPARENT,
                    CLASS,
                    PCWSTR::null(),
                    WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN,
                    rect.left,
                    rect.top,
                    rect.width(),
                    rect.height(),
                    Some(parent),
                    None,
                    Some(instance),
                    Some(pointer as *mut _),
                ) {
                    Ok(window) => Some(Panel { window }),
                    Err(_) => {
                        drop(Box::from_raw(pointer));
                        None
                    }
                }
            }
        }

        #[cfg(test)]
        pub fn hwnd(self) -> HWND {
            self.window
        }

        /// Move it to `rect`, usually the Home page's content area.
        pub fn place(self, rect: Rect) {
            unsafe {
                MoveWindow(
                    self.window,
                    rect.left,
                    rect.top,
                    rect.width(),
                    rect.height(),
                    true,
                )
                .ok();
            }
        }

        pub fn show(self, shown: bool) {
            unsafe {
                let _ = ShowWindow(self.window, if shown { SW_SHOW } else { SW_HIDE });
            }
        }

        /// Repaint only if something changed: a new run line, or another second.
        /// Never brings the window forward.
        pub fn refresh(self) {
            unsafe {
                let Some(holder) = state_of(self.window) else {
                    return;
                };
                let Ok(mut state) = holder.try_borrow_mut() else {
                    return;
                };
                let (stamp, reply, running, teaches) = {
                    let log = state.runs.lock();
                    let shown = log.shown();
                    (
                        log.stamp(Instant::now()),
                        shown
                            .map(|run| run.shown_reply().to_owned())
                            .unwrap_or_default(),
                        shown.is_some_and(Run::is_running),
                        shown.is_some_and(|run| run.teaches.is_some()),
                    )
                };
                let reply_changed = state.shown_reply != reply;
                if state.stamp == stamp && !reply_changed {
                    return;
                }
                state.stamp = stamp;
                if reply_changed {
                    state.shown_reply = reply;
                    let text: Vec<u16> = state.shown_reply.encode_utf16().chain([0]).collect();
                    let _ = SetWindowTextW(state.reply, PCWSTR(text.as_ptr()));
                }
                let _ = ShowWindow(state.stop, if running { SW_SHOW } else { SW_HIDE });
                if teaches && state.remember.is_none() {
                    state.remember = create_remember(self.window, state.fonts.button);
                    state.layout_children();
                }
                if let Some(remember) = state.remember {
                    let _ = ShowWindow(remember, if teaches { SW_SHOW } else { SW_HIDE });
                }
                let _ = InvalidateRect(Some(self.window), None, false);
            }
        }

        /// The reply edit, for tests.
        #[cfg(test)]
        /// The first step row shown, for tests.
        #[cfg(test)]
        pub fn scroll(self) -> usize {
            state_of(self.window)
                .and_then(|holder| holder.try_borrow().ok().map(|state| state.scroll))
                .unwrap_or(0)
        }

        /// The first recent row shown, for tests.
        #[cfg(test)]
        pub fn recent_scroll(self) -> usize {
            state_of(self.window)
                .and_then(|holder| holder.try_borrow().ok().map(|state| state.recent_scroll))
                .unwrap_or(0)
        }

        #[cfg_attr(not(test), allow(dead_code))]
        pub fn reply(self) -> HWND {
            state_of(self.window)
                .and_then(|holder| holder.try_borrow().ok().map(|state| state.reply))
                .unwrap_or_default()
        }

        /// The Stop button, for tests.
        #[cfg(test)]
        pub fn stop_button(self) -> HWND {
            state_of(self.window)
                .and_then(|holder| holder.try_borrow().ok().map(|state| state.stop))
                .unwrap_or_default()
        }

        /// The header's state word, target and time, for tests.
        #[cfg(test)]
        pub fn meta_lines(self) -> Option<(String, String, String)> {
            let holder = state_of(self.window)?;
            let state = holder.try_borrow().ok()?;
            let log = state.runs.lock();
            Some(meta_lines(log.shown()?))
        }

        /// How wide `text` is in the header's own font, for tests.
        #[cfg(test)]
        pub fn text_width(self, text: &str) -> i32 {
            use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
            let Some(holder) = state_of(self.window) else {
                return 0;
            };
            let Ok(state) = holder.try_borrow() else {
                return 0;
            };
            unsafe {
                let dc = GetDC(Some(self.window));
                let width = text_width(dc, state.fonts.small, text);
                ReleaseDC(Some(self.window), dc);
                width
            }
        }
    }

    fn create_remember(panel: HWND, font: HFONT) -> Option<HWND> {
        use windows::Win32::UI::WindowsAndMessaging::{HMENU, WINDOW_STYLE};
        unsafe {
            let text: Vec<u16> = REMEMBER.encode_utf16().chain([0]).collect();
            let button = CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                PCWSTR(text.as_ptr()),
                WS_CHILD | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                0,
                0,
                0,
                0,
                Some(panel),
                Some(HMENU(REMEMBER_ID as *mut _)),
                Some(GetModuleHandleW(None).ok()?.into()),
                None,
            )
            .ok()?;
            SendMessageW(
                button,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            Some(button)
        }
    }

    fn state_of<'a>(window: HWND) -> Option<&'a RefCell<State>> {
        let pointer = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const RefCell<State>;
        unsafe { pointer.as_ref() }
    }

    /// The reply is a multiline edit, and one of those takes Tab as text even
    /// when it is read-only, so the dialog manager never moves off it. It gives
    /// up Tab alone: the arrows, the characters and Enter it does want stay.
    unsafe extern "system" fn reply_subclass(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        unsafe {
            let answer = DefSubclassProc(hwnd, message, wparam, lparam);
            if message == WM_GETDLGCODE {
                let pending = lparam.0 as *const MSG;
                let tab = !pending.is_null()
                    && (*pending).message == WM_KEYDOWN
                    && (*pending).wParam.0 == VK_TAB.0 as usize;
                if tab {
                    let code = answer.0;
                    return LRESULT(
                        (code & !(DLGC_WANTALLKEYS as isize))
                            | (DLGC_WANTARROWS | DLGC_WANTCHARS) as isize,
                    );
                }
            }
            answer
        }
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            match message {
                WM_CREATE => {
                    let create = &*(lparam.0 as *const CREATESTRUCTW);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
                    if let Some(holder) = state_of(hwnd)
                        && let Ok(mut state) = holder.try_borrow_mut()
                    {
                        state.window = hwnd;
                        let instance = GetModuleHandleW(None).unwrap_or_default().into();
                        state.reply = CreateWindowExW(
                            Default::default(),
                            w!("EDIT"),
                            PCWSTR::null(),
                            WS_CHILD
                                | WS_VISIBLE
                                | WS_TABSTOP
                                | WS_VSCROLL
                                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                                    (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
                                ),
                            0,
                            0,
                            0,
                            0,
                            Some(hwnd),
                            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                                REPLY_ID as *mut _,
                            )),
                            Some(instance),
                            None,
                        )
                        .unwrap_or_default();
                        SendMessageW(
                            state.reply,
                            WM_SETFONT,
                            Some(WPARAM(state.fonts.body.0 as usize)),
                            Some(LPARAM(1)),
                        );
                        let _ = SetWindowSubclass(state.reply, Some(reply_subclass), 0, 0);
                        state.stop = CreateWindowExW(
                            Default::default(),
                            w!("BUTTON"),
                            w!("Stop"),
                            WS_CHILD
                                | WS_TABSTOP
                                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                                    BS_OWNERDRAW as u32,
                                ),
                            0,
                            0,
                            0,
                            0,
                            Some(hwnd),
                            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                                STOP_ID as *mut _,
                            )),
                            Some(instance),
                            None,
                        )
                        .unwrap_or_default();
                        SendMessageW(
                            state.stop,
                            WM_SETFONT,
                            Some(WPARAM(state.fonts.button.0 as usize)),
                            Some(LPARAM(1)),
                        );
                        state.layout_children();
                    }
                }
                WM_SIZE => {
                    if let Some(holder) = state_of(hwnd)
                        && let Ok(state) = holder.try_borrow()
                    {
                        state.layout_children();
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                }
                WM_ERASEBKGND => return LRESULT(1),
                WM_PAINT => {
                    let mut paint = PAINTSTRUCT::default();
                    let hdc = BeginPaint(hwnd, &mut paint);
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    let memory = CreateCompatibleDC(Some(hdc));
                    let bitmap = CreateCompatibleBitmap(hdc, client.right, client.bottom);
                    let old = SelectObject(memory, HGDIOBJ(bitmap.0));
                    if let Some(holder) = state_of(hwnd)
                        && let Ok(state) = holder.try_borrow()
                    {
                        state.paint(memory, client);
                    }
                    let _ = BitBlt(
                        hdc,
                        0,
                        0,
                        client.right,
                        client.bottom,
                        Some(memory),
                        0,
                        0,
                        SRCCOPY,
                    );
                    SelectObject(memory, old);
                    let _ = DeleteObject(HGDIOBJ(bitmap.0));
                    let _ = DeleteDC(memory);
                    let _ = EndPaint(hwnd, &paint);
                }
                WM_CTLCOLORSTATIC => {
                    if let Some(holder) = state_of(hwnd)
                        && let Ok(state) = holder.try_borrow()
                    {
                        let dc = HDC(wparam.0 as *mut _);
                        SetTextColor(dc, INK);
                        SetBkMode(dc, TRANSPARENT);
                        return LRESULT(state.background.0 as isize);
                    }
                }
                WM_DRAWITEM => {
                    let item = &*(lparam.0 as *const DRAWITEMSTRUCT);
                    if [STOP_ID, REMEMBER_ID].contains(&(item.CtlID as usize))
                        && let Some(holder) = state_of(hwnd)
                        && let Ok(state) = holder.try_borrow()
                    {
                        state.draw_button(item);
                    }
                    return LRESULT(1);
                }
                WM_COMMAND => {
                    let id = wparam.0 & 0xffff;
                    let code = (wparam.0 >> 16) as u32;
                    if id == STOP_ID && code == BN_CLICKED {
                        // The same as Esc twice, posted so an open approval box's
                        // loop answers it too.
                        crate::windows::stop_now();
                    }
                    if id == REMEMBER_ID && code == BN_CLICKED {
                        let run = state_of(hwnd)
                            .and_then(|holder| holder.try_borrow().ok())
                            .and_then(|state| state.runs.lock().shown().map(|run| run.id));
                        if let Some(run) = run {
                            crate::windows::remember_clicked(run);
                        }
                    }
                }
                WM_LBUTTONDOWN => {
                    let (x, y) = point(lparam);
                    let mut picked = false;
                    if let Some(holder) = state_of(hwnd)
                        && let Ok(state) = holder.try_borrow_mut()
                    {
                        let mut client = RECT::default();
                        let _ = GetClientRect(hwnd, &mut client);
                        let layout = state.layout(client);
                        let ids: Vec<u64> = state.runs.lock().recent().map(|run| run.id).collect();
                        let offset = state.recent_offset(layout.recent.len(), ids.len());
                        let id = layout
                            .recent
                            .iter()
                            .zip(ids.into_iter().skip(offset))
                            .find(|(row, _)| row.contains(x, y))
                            .map(|(_, id)| id);
                        if let Some(id) = id {
                            state.runs.lock().show(id);
                            picked = true;
                        }
                    }
                    // The reply edit's text is child state: refresh it once the
                    // click's borrow is gone, or a box's loop would see it stale.
                    if picked {
                        Panel { window: hwnd }.refresh();
                    }
                }
                WM_MOUSEMOVE => {
                    let (x, y) = point(lparam);
                    if let Some(holder) = state_of(hwnd)
                        && let Ok(mut state) = holder.try_borrow_mut()
                    {
                        let mut client = RECT::default();
                        let _ = GetClientRect(hwnd, &mut client);
                        let layout = state.layout(client);
                        let ids: Vec<u64> = state.runs.lock().recent().map(|run| run.id).collect();
                        let offset = state.recent_offset(layout.recent.len(), ids.len());
                        let hover = layout
                            .recent
                            .iter()
                            .zip(ids.into_iter().skip(offset))
                            .find(|(row, _)| row.contains(x, y))
                            .map(|(_, id)| id);
                        if state.hover != hover {
                            state.hover = hover;
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        if hover.is_some() && !state.leaving {
                            state.leaving = true;
                            let mut track = TRACKMOUSEEVENT {
                                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            let _ = TrackMouseEvent(&mut track);
                        }
                    }
                }
                WM_MOUSELEAVE => {
                    if let Some(holder) = state_of(hwnd)
                        && let Ok(mut state) = holder.try_borrow_mut()
                    {
                        state.leaving = false;
                        state.hover = None;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                WM_MOUSEWHEEL => {
                    let delta = ((wparam.0 >> 16) & 0xffff) as u16 as i16 as i32;
                    if let Some(holder) = state_of(hwnd)
                        && let Ok(mut state) = holder.try_borrow_mut()
                    {
                        let mut client = RECT::default();
                        let _ = GetClientRect(hwnd, &mut client);
                        // The wheel is in screen coordinates: where it is decides
                        // whether the recent list or the steps scroll.
                        let (x, y) = point(lparam);
                        let mut at = POINT { x, y };
                        let _ = ScreenToClient(hwnd, &mut at);
                        let layout = state.layout(client);
                        // One row a notch: a page-sized jump can skip a row that
                        // never shows. A touchpad sends less than a notch at a
                        // time, so what is left over waits for the next event,
                        // in its own region's count.
                        if at.x >= layout.recent_title.left {
                            let rows = crate::models_picker::wheel_lines(
                                delta,
                                &mut state.recent_wheel_rest,
                                1,
                            );
                            let count = state.runs.lock().recent().count().min(RECENT_LIMIT);
                            let most = count.saturating_sub(layout.recent.len());
                            let next =
                                (state.recent_scroll as i32 - rows).clamp(0, most as i32) as usize;
                            if next != state.recent_scroll {
                                state.recent_scroll = next;
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                        } else {
                            let stride = layout.rows.len().clamp(1, 2) as i32;
                            let rows = crate::models_picker::wheel_lines(
                                delta,
                                &mut state.wheel_rest,
                                stride,
                            );
                            state.scroll_by(-rows);
                        }
                    }
                    return LRESULT(0);
                }
                WM_NCDESTROY => {
                    let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    if pointer != 0 {
                        let state = Box::from_raw(pointer as *mut RefCell<State>).into_inner();
                        let _ = DeleteObject(HGDIOBJ(state.background.0));
                        drop(state);
                    }
                }
                _ => return DefWindowProcW(hwnd, message, wparam, lparam),
            }
            LRESULT(0)
        }
    }

    #[cfg(test)]
    mod flag_tests {
        use super::*;

        #[test]
        fn prose_uses_end_ellipsis_not_path_ellipsis() {
            // DT_PATH_ELLIPSIS (0x4000) drops the start of prose; the end is 0x8000.
            assert_eq!(END_ELLIPSIS, 0x8000);
            assert_ne!(END_ELLIPSIS, PATH_ELLIPSIS);
        }
    }
}

#[cfg(all(windows, test))]
#[allow(unsafe_code)]
mod ui_tests {
    use super::ui::{Panel, REPLY_ID, STOP_ID};
    use super::*;
    use crate::app_window::{AppWindow, Events};
    use std::{path::PathBuf, sync::Arc};
    use windows::Win32::{
        Foundation::{HWND, LPARAM, RECT, WPARAM},
        Graphics::Gdi::{RDW_ALLCHILDREN, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow},
        UI::WindowsAndMessaging::{
            BM_CLICK, EnumChildWindows, GetClientRect, GetDlgItem, GetWindowTextLengthW,
            GetWindowTextW, SendMessageW, WM_CLOSE, WM_LBUTTONDOWN,
        },
    };

    fn now() -> Instant {
        Instant::now()
    }

    fn at() -> SystemTime {
        SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000)
    }

    fn open(dpi: i32, runs: &Arc<Runs>) -> (AppWindow, Panel) {
        let window = AppWindow::create(Events::default(), dpi, None, Arc::clone(runs))
            .expect("the app window");
        window.open();
        let panel = window.run_view().expect("the Home page's run view");
        (window, panel)
    }

    fn close(window: AppWindow) {
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
    }

    fn client(window: HWND) -> (i32, i32) {
        let mut rect = RECT::default();
        let _ = unsafe { GetClientRect(window, &mut rect) };
        (rect.right, rect.bottom)
    }

    fn text(control: HWND) -> String {
        unsafe {
            let mut buffer = vec![0u16; GetWindowTextLengthW(control).max(0) as usize + 1];
            let len = GetWindowTextW(control, &mut buffer).max(0) as usize;
            String::from_utf16_lossy(&buffer[..len])
        }
    }

    /// Every descendant's class and id, for "is there an approval control?".
    fn children(window: HWND) -> Vec<(String, usize)> {
        let mut found = Vec::new();
        unsafe extern "system" fn each(child: HWND, param: LPARAM) -> windows::core::BOOL {
            unsafe {
                let found = &mut *(param.0 as *mut Vec<(String, usize)>);
                let mut class = [0u16; 64];
                let len = windows::Win32::UI::WindowsAndMessaging::GetClassNameW(child, &mut class);
                found.push((
                    String::from_utf16_lossy(&class[..len.max(0) as usize]),
                    windows::Win32::UI::WindowsAndMessaging::GetDlgCtrlID(child).max(0) as usize,
                ));
            }
            windows::core::BOOL(1)
        }
        unsafe {
            let _ = EnumChildWindows(
                Some(window),
                Some(each),
                LPARAM(&mut found as *mut _ as isize),
            );
        }
        found
    }

    fn click(window: HWND, rect: Rect) {
        let x = (rect.left + rect.right) / 2;
        let y = (rect.top + rect.bottom) / 2;
        let packed = ((y as isize) << 16) | (x as isize & 0xffff);
        unsafe {
            SendMessageW(
                window,
                WM_LBUTTONDOWN,
                Some(WPARAM(0)),
                Some(LPARAM(packed)),
            );
        }
    }

    /// A run with three steps, the last one still going.
    fn done_step(clause: &str, control: &str) -> Entry {
        Entry::window_step(
            clause.into(),
            control.into(),
            "click".into(),
            howlpc::core::contract::StepOutcome::Completed(
                howlpc::verification::contract::Verification::Verified,
            ),
            false,
        )
    }

    fn running(runs: &Runs) {
        let mut log = runs.lock();
        log.begin(7, Some("notes - Notepad"), at(), now());
        log.preview("Step 1 of 3: click File (menu)");
        log.entry(&done_step("click File", "File"));
        log.preview("Step 2 of 3: click Save as (menu item)");
        log.entry(&done_step("click Save as", "Save as"));
        log.preview("Step 3 of 3: click Save (button)");
    }

    #[test]
    fn the_run_view_shows_each_step_live_without_taking_focus() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, GetFocus};
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        let runs = Arc::new(Runs::default());
        let (window, panel) = open(96, &runs);
        running(&runs);
        let (front, active) = unsafe { (GetForegroundWindow(), GetActiveWindow()) };
        panel.refresh();
        let shown = runs.lock().shown().cloned().expect("a shown run");
        let (front_after, active_after, focus) =
            unsafe { (GetForegroundWindow(), GetActiveWindow(), GetFocus()) };
        close(window);
        assert_eq!(shown.steps.len(), 3, "{:?}", shown.steps);
        assert_eq!(shown.steps[2].state, StepState::Running);
        assert!(
            shown.steps[..2]
                .iter()
                .all(|step| step.state != StepState::Running)
        );
        assert_ne!(active_after, panel.hwnd(), "the run view took no focus");
        assert_eq!(active_after, active, "the active window stayed put");
        assert_eq!(front_after, front, "the window in front stayed in front");
        assert_ne!(focus, panel.reply(), "the reply edit took no focus");
    }

    #[test]
    fn an_approval_shows_as_waiting_not_as_a_control() {
        let runs = Arc::new(Runs::default());
        let (window, panel) = open(96, &runs);
        let mut log = runs.lock();
        log.begin(3, None, at(), now());
        log.waiting(true);
        let shown = log.shown().cloned().expect("a shown run");
        drop(log);
        panel.refresh();
        // The only control the panel offers is the Stop button.
        let controls = children(panel.hwnd());
        let buttons: Vec<_> = controls
            .iter()
            .filter(|(class, _)| class == "Button")
            .map(|(_, id)| *id)
            .collect();
        let stop = unsafe { GetDlgItem(Some(panel.hwnd()), STOP_ID as i32) };
        let reply = unsafe { GetDlgItem(Some(panel.hwnd()), REPLY_ID as i32) };
        close(window);
        let row = shown.steps.last().expect("the waiting row");
        assert_eq!(row.state, StepState::Waiting);
        assert_eq!(row.action, "Waiting for your answer");
        assert!(
            shown.steps.iter().all(|step| {
                let words = step.action.to_lowercase();
                !words.starts_with("yes")
                    && !words.starts_with("send")
                    && !words.contains("approve")
            }),
            "no row is an approval control: {:?}",
            shown.steps
        );
        assert_eq!(buttons, [STOP_ID], "Stop is the only button");
        assert!(stop.is_ok(), "the Stop button exists");
        assert!(reply.is_ok(), "the reply edit exists");
    }

    #[test]
    fn the_run_view_keeps_the_full_reply_masked() {
        use crate::activity_log::{HIDDEN_TEXT, Typed, mask_noted};
        let runs = Arc::new(Runs::default());
        let (window, panel) = open(96, &runs);
        let mut typed = Typed::default();
        typed.note(Some(&howlpc::actions::contract::Operation::SetValue(
            "SECRET-7731".into(),
        )));
        let noted = ["Wisteria Crescent".to_owned()];
        let summary: String = format!(
            "Saved SECRET-7731 at Wisteria Crescent. {}",
            "The note is in Documents. ".repeat(8)
        );
        let reply = mask_noted(&typed.hide(&summary), &noted);
        {
            let mut log = runs.lock();
            log.begin(4, None, at(), now());
            log.end(
                4,
                Ending {
                    request: "",
                    reply: Some(&reply),
                    ..Ending::of(End::Done, &mask_noted(&typed.hide("Done: saved."), &noted))
                },
                now(),
            );
        }
        panel.refresh();
        let edit = panel.reply();
        let shown = text(edit);
        close(window);
        assert!(shown.chars().count() > 120, "the whole reply: {shown}");
        assert!(shown.contains("The note is in Documents."), "{shown}");
        assert!(!shown.contains("SECRET-7731"), "{shown}");
        assert!(!shown.contains("Wisteria"), "{shown}");
        assert!(shown.contains(HIDDEN_TEXT), "{shown}");
    }

    #[test]
    fn the_wheel_reaches_every_step() {
        use windows::Win32::UI::WindowsAndMessaging::WM_MOUSEWHEEL;
        let runs = Arc::new(Runs::default());
        let (window, panel) = open(96, &runs);
        running(&runs);
        panel.refresh();
        let (width, height) = client(panel.hwnd());
        let shown = layout(
            width,
            height,
            96,
            Content {
                recent: 1,
                steps: 3,
                ending: false,
                hint: false,
            },
        )
        .rows
        .len();
        if shown >= 3 {
            close(window);
            return;
        }
        let notch = |delta: i32| unsafe {
            SendMessageW(
                panel.hwnd(),
                WM_MOUSEWHEEL,
                Some(WPARAM((delta as u16 as usize) << 16)),
                None,
            );
        };
        notch(-120);
        assert_eq!(panel.scroll(), 1, "one notch down shows the second step");
        notch(-120);
        assert_eq!(panel.scroll(), 2, "and the third");
        notch(120);
        notch(120);
        assert_eq!(panel.scroll(), 0, "and back up");
        close(window);
    }

    #[test]
    fn tab_reaches_the_read_only_reply() {
        use windows::Win32::UI::WindowsAndMessaging::GetNextDlgTabItem;
        let runs = Arc::new(Runs::default());
        let (window, panel) = open(96, &runs);
        {
            let mut log = runs.lock();
            log.begin(11, None, at(), now());
            log.end(11, Ending::of(End::Done, "Annual report"), now());
        }
        panel.refresh();
        let edit = panel.reply();
        let start = window.command();
        let mut tab = start;
        let mut reached = false;
        for _ in 0..12 {
            tab = unsafe { GetNextDlgTabItem(window.hwnd(), Some(tab), false) }
                .expect("the next control");
            reached |= tab == edit;
            if tab == start {
                break;
            }
        }
        close(window);
        assert!(reached, "the reply is not in the app window's Tab order");
    }

    #[test]
    fn a_recent_run_click_switches_the_reply_without_a_new_task() {
        let runs = Arc::new(Runs::default());
        let (window, panel) = open(96, &runs);
        for (id, msg) in [(1, "first"), (2, "second")] {
            let mut log = runs.lock();
            log.begin(id, None, at(), now());
            log.end(
                id,
                Ending {
                    reply: Some(msg),
                    ..Ending::of(End::Done, msg)
                },
                now(),
            );
        }
        panel.refresh();
        assert_eq!(text(panel.reply()), "second");
        let (width, height) = client(panel.hwnd());
        click(
            panel.hwnd(),
            layout(
                width,
                height,
                96,
                Content {
                    recent: 2,
                    ..Default::default()
                },
            )
            .recent[1],
        );
        unsafe {
            let _ = RedrawWindow(
                Some(window.hwnd()),
                None,
                None,
                RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN,
            );
        }
        assert_eq!(runs.lock().shown().expect("a shown run").id, 1);
        assert_eq!(
            text(panel.reply()),
            "first",
            "the header and the edit must both switch"
        );
    }

    #[test]
    fn recent_runs_list_the_last_ten_and_open_one() {
        let runs = Arc::new(Runs::default());
        let (window, panel) = open(96, &runs);
        {
            let mut log = runs.lock();
            for n in 1..=12 {
                log.begin(n, None, at(), now());
                log.end(n, Ending::of(End::Done, &format!("Done: task {n}.")), now());
            }
        }
        panel.refresh();
        let (width, height) = client(panel.hwnd());
        let layout = layout(
            width,
            height,
            96,
            Content {
                recent: RECENT_LIMIT,
                ..Default::default()
            },
        );
        // The second row is run 11, the second newest of the ten kept.
        click(panel.hwnd(), layout.recent[1]);
        let shown = runs.lock().shown().map(|run| run.id);
        close(window);
        assert_eq!(runs_len(&runs), RECENT_LIMIT);
        assert_eq!(shown, Some(11));
    }

    fn runs_len(runs: &Runs) -> usize {
        runs.lock().len()
    }

    #[test]
    fn stop_shows_only_while_the_run_runs() {
        use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
        let runs = Arc::new(Runs::default());
        let (window, panel) = open(96, &runs);
        panel.refresh();
        let stop = unsafe { GetDlgItem(Some(panel.hwnd()), STOP_ID as i32) }.expect("Stop");
        assert!(
            !unsafe { IsWindowVisible(stop) }.as_bool(),
            "no Stop when nothing runs"
        );
        {
            let mut log = runs.lock();
            log.begin(5, None, at(), now());
        }
        panel.refresh();
        assert!(
            unsafe { IsWindowVisible(stop) }.as_bool(),
            "Stop shows while the run runs"
        );
        // It posts the tray's own stop; with no tray window there is nothing to
        // post to, and the click must not fail either.
        unsafe { SendMessageW(stop, BM_CLICK, None, None) };
        close(window);
    }

    /// The whole state word and the elapsed time stay readable at every
    /// scale, measured in the header's own font: only the target may be cut.
    #[test]
    #[ignore = "needs a Windows desktop for its fonts: the Windows CI job runs it with --ignored"]
    fn the_status_and_the_time_fit_their_lines_at_every_scale() {
        // The window's own size at 100 and 125%, and the CI screen's actual
        // 1008x681 client at 150%, where the status used to be lost.
        for (width, height, dpi) in [(960, 600, 96), (1200, 750, 120), (1008, 681, 144)] {
            let runs = Arc::new(Runs::default());
            let (window, panel) = open(dpi, &runs);
            let home =
                crate::app_window::layout(width, height, dpi, crate::app_window::Section::Home);
            let composed = layout(
                home.content.width(),
                home.content.height(),
                dpi,
                Content {
                    recent: RECENT_LIMIT,
                    steps: 1,
                    ending: true,
                    hint: false,
                },
            );
            {
                let mut log = runs.lock();
                log.begin(7, Some("notes - Notepad"), at(), now());
                log.preview("Step 1 of 3: click File (menu)");
                log.entry(&done_step("click File", "File"));
            }
            for waiting in [false, true] {
                runs.lock().waiting(waiting);
                let (word, _, time) = panel.meta_lines().expect("a shown run");
                let (word_width, time_width) = (panel.text_width(&word), panel.text_width(&time));
                // The Stop button overlaps the top of this line, so the
                // state word must fit before it, not just in the line.
                let before_stop = composed.stop.left - composed.meta.left;
                assert!(
                    word_width <= before_stop,
                    "{width}x{height} at {dpi} dpi: the state {word:?} is {word_width} px, {before_stop} before Stop"
                );
                assert!(
                    time_width <= composed.time.width(),
                    "{width}x{height} at {dpi} dpi: the time {time:?} is {time_width} px, its line {}",
                    composed.time.width()
                );
            }
            close(window);
        }
    }

    #[test]
    #[ignore = "renders the run view to PNGs; needs a Windows desktop"]
    fn run_view_renders_each_state_to_png() {
        let dir = PathBuf::from("target/app-window-renders");
        let runs = Arc::new(Runs::default());
        let mut files = Vec::new();
        for (index, (name, dpi)) in [
            ("run-running", 96),
            ("run-done", 96),
            ("run-waiting", 96),
            ("run-running-125", 120),
            ("run-running-150", 144),
        ]
        .into_iter()
        .enumerate()
        {
            let id = 20 + index as u64;
            let (window, panel) = open(dpi, &runs);
            {
                let mut log = runs.lock();
                log.begin(id, Some("notes - Notepad"), at(), now());
                log.preview("Step 1 of 4: click File (menu)");
                log.entry(&Entry::note("the File menu opened"));
                log.preview("Step 2 of 4: click Save as (menu item)");
                log.entry(&Entry::note("a Save As window appeared"));
                log.preview("Step 3 of 4: type into File name (edit)");
                if name.contains("waiting") {
                    log.waiting(true);
                } else if name.contains("done") {
                    log.end(
                        id,
                        Ending {
                            end: End::Done,
                            request: "",
                            ending: "Done: Saved the note as notes-december.txt in Documents.",
                            reply: Some(
                                "Saved the note as notes-december.txt in Documents, and closed the editor. The file is 2 pages long, with the December figures in the second table on page 2.",
                            ),
                        },
                        now(),
                    );
                }
            }
            panel.refresh();
            unsafe {
                let _ = RedrawWindow(
                    Some(window.hwnd()),
                    None,
                    None,
                    RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN,
                );
            }
            files.push(
                crate::models_picker::save_window_png(window.hwnd(), &dir, name)
                    .expect("the render"),
            );
            close(window);
        }
        assert_eq!(files.len(), 5, "{files:?}");
        for file in &files {
            let size = std::fs::metadata(file).expect("a written PNG").len();
            assert!(size > 1000, "{} is {size} bytes", file.display());
        }
    }
    /// A wheel notch over a point, in the screen coordinates the message carries.
    fn wheel(window: HWND, x: i32, y: i32, delta: i32) {
        use windows::Win32::{
            Foundation::POINT, Graphics::Gdi::ClientToScreen,
            UI::WindowsAndMessaging::WM_MOUSEWHEEL,
        };
        let mut at = POINT { x, y };
        unsafe {
            let _ = ClientToScreen(window, &mut at);
            SendMessageW(
                window,
                WM_MOUSEWHEEL,
                Some(WPARAM((((delta as i16) as u16) as usize) << 16)),
                Some(LPARAM(((at.y as isize) << 16) | (at.x as isize & 0xffff))),
            );
        }
    }

    #[test]
    fn all_ten_recent_runs_are_selectable_at_clamped_dpi() {
        for (width, height, dpi) in [(1008, 681, 144), (720, 480, 96)] {
            let runs = Arc::new(Runs::default());
            let (window, panel) = open(dpi, &runs);
            let home =
                crate::app_window::layout(width, height, dpi, crate::app_window::Section::Home);
            panel.place(home.content);
            {
                let mut log = runs.lock();
                for n in 1..=10u64 {
                    log.begin(n, None, at(), now());
                    log.preview("Step 1 of 2: click Save (button)");
                    log.entry(&done_step("click Save", "Save"));
                    log.end(
                        n,
                        Ending::of(End::Done, &format!("Finished task {n}.")),
                        now(),
                    );
                }
            }
            panel.refresh();
            let (panel_width, panel_height) = client(panel.hwnd());
            let layout = || {
                layout(
                    panel_width,
                    panel_height,
                    dpi,
                    Content {
                        recent: RECENT_LIMIT,
                        steps: 2,
                        ending: true,
                        hint: false,
                    },
                )
            };
            let mut picked: Vec<u64> = Vec::new();
            for _ in 0..RECENT_LIMIT {
                for row in layout().recent {
                    click(panel.hwnd(), row);
                    if let Some(run) = runs.lock().shown()
                        && !picked.contains(&run.id)
                    {
                        picked.push(run.id);
                    }
                }
                if picked.len() == RECENT_LIMIT {
                    break;
                }
                let last = *layout().recent.last().expect("a recent row");
                wheel(
                    panel.hwnd(),
                    (last.left + last.right) / 2,
                    (last.top + last.bottom) / 2,
                    -120,
                );
                panel.refresh();
            }
            // The wheel over the steps still scrolls them, and each wheel leaves
            // the other list's offset alone.
            let recent_scroll = panel.recent_scroll();
            let steps = layout().steps;
            wheel(
                panel.hwnd(),
                (steps.left + steps.right) / 2,
                (steps.top + steps.bottom) / 2,
                -120,
            );
            let step_scroll = panel.scroll();
            assert_eq!(
                panel.recent_scroll(),
                recent_scroll,
                "{width}x{height} at {dpi} dpi: the wheel over the steps moved Recent"
            );
            let last = *layout().recent.last().expect("a recent row");
            wheel(
                panel.hwnd(),
                (last.left + last.right) / 2,
                (last.top + last.bottom) / 2,
                -120,
            );
            let steps_after = panel.scroll();
            let recent_after = panel.recent_scroll();
            assert_eq!(
                recent_after, recent_scroll,
                "{width}x{height} at {dpi} dpi: the wheel over Recent moved past its end"
            );
            close(window);
            assert_eq!(
                picked.len(),
                RECENT_LIMIT,
                "{width}x{height} at {dpi} dpi: only {picked:?} of the ten runs are selectable"
            );
            assert_eq!(
                steps_after, step_scroll,
                "{width}x{height} at {dpi} dpi: the wheel over Recent moved the steps"
            );
        }
    }

    #[test]
    fn fractional_wheel_reaches_all_ten_recent_runs() {
        for (width, height, dpi) in [(1008, 681, 144), (720, 480, 96)] {
            let runs = Arc::new(Runs::default());
            let (window, panel) = open(dpi, &runs);
            let home =
                crate::app_window::layout(width, height, dpi, crate::app_window::Section::Home);
            panel.place(home.content);
            {
                let mut log = runs.lock();
                for n in 1..=10u64 {
                    log.begin(n, None, at(), now());
                    log.end(n, Ending::of(End::Done, "Fixture finished."), now());
                }
            }
            panel.refresh();
            let (panel_width, panel_height) = client(panel.hwnd());
            let layout = layout(
                panel_width,
                panel_height,
                dpi,
                Content {
                    recent: RECENT_LIMIT,
                    ending: true,
                    ..Default::default()
                },
            );
            let row = *layout.recent.last().expect("a recent row");
            let (x, y) = ((row.left + row.right) / 2, (row.top + row.bottom) / 2);
            let mut seen = std::collections::BTreeSet::new();
            // A high-resolution wheel: forty quarter-notches are ten rows.
            for _ in 0..40 {
                wheel(panel.hwnd(), x, y, -30);
                for row in &layout.recent {
                    click(panel.hwnd(), *row);
                    seen.insert(runs.lock().shown().expect("a selected run").id);
                }
            }
            // Each region keeps its own remainder: a partial notch over one
            // never moves the other.
            let step_scroll = panel.scroll();
            let recent_scroll = panel.recent_scroll();
            wheel(panel.hwnd(), x, y, 30);
            assert_eq!(
                panel.scroll(),
                step_scroll,
                "{width}x{height} at {dpi} dpi: a partial notch over Recent moved the steps"
            );
            let steps = layout.steps;
            wheel(
                panel.hwnd(),
                (steps.left + steps.right) / 2,
                (steps.top + steps.bottom) / 2,
                -30,
            );
            assert_eq!(
                panel.recent_scroll(),
                recent_scroll,
                "{width}x{height} at {dpi} dpi: a partial notch over the steps moved Recent"
            );
            // And back up: ten notches over Recent return to the newest run.
            for _ in 0..10 {
                wheel(panel.hwnd(), x, y, 120);
            }
            let back = panel.recent_scroll();
            close(window);
            assert_eq!(
                seen.len(),
                RECENT_LIMIT,
                "{width}x{height} at {dpi} dpi: only {seen:?} reached with 40 x -30"
            );
            assert_eq!(
                back, 0,
                "{width}x{height} at {dpi} dpi: the wheel up does not return"
            );
        }
    }

    #[test]
    fn a_completed_reply_shows_a_full_line_at_clamped_dpi() {
        use windows::Win32::{
            Graphics::Gdi::{
                GetDC, GetTextMetricsW, HGDIOBJ, ReleaseDC, SelectObject, TEXTMETRICW,
            },
            UI::{
                Controls::EM_GETFIRSTVISIBLELINE,
                WindowsAndMessaging::{SB_LINEDOWN, WM_GETFONT, WM_SIZE, WM_VSCROLL},
            },
        };
        let runs = Arc::new(Runs::default());
        let (window, panel) = open(144, &runs);
        let home = crate::app_window::layout(1008, 681, 144, crate::app_window::Section::Home);
        panel.place(home.content);
        // With nothing shown, the hint keeps a readable area of its own.
        let (width, height) = client(panel.hwnd());
        let hint = layout(
            width,
            height,
            144,
            Content {
                hint: true,
                ..Default::default()
            },
        );
        assert!(
            hint.steps.height() > crate::models_picker::scale(144, REPLY_LINE),
            "the hint is squeezed into {:?}",
            hint.steps
        );
        let reply = "A full reply should be readable in this area even on the small desktop, from its first line to its last, and the rest scrolls.";
        {
            let mut log = runs.lock();
            log.begin(1, None, at(), now());
            log.end(
                1,
                Ending {
                    reply: Some(reply),
                    ..Ending::of(End::Done, "Done")
                },
                now(),
            );
        }
        panel.refresh();
        // The panel lays its children out on a resize, and the run changed what it shows.
        unsafe { SendMessageW(panel.hwnd(), WM_SIZE, None, None) };
        let edit = panel.reply();
        assert_eq!(text(edit), reply, "the whole reply is in the edit");
        let mut metrics = TEXTMETRICW::default();
        unsafe {
            let dc = GetDC(Some(edit));
            let font = SendMessageW(edit, WM_GETFONT, None, None);
            let old = SelectObject(dc, HGDIOBJ(font.0 as *mut _));
            assert!(GetTextMetricsW(dc, &mut metrics).as_bool());
            SelectObject(dc, old);
            ReleaseDC(Some(edit), dc);
        }
        let first = unsafe { SendMessageW(edit, EM_GETFIRSTVISIBLELINE, None, None) }.0;
        unsafe { SendMessageW(edit, WM_VSCROLL, Some(WPARAM(SB_LINEDOWN.0 as usize)), None) };
        let after = unsafe { SendMessageW(edit, EM_GETFIRSTVISIBLELINE, None, None) }.0;
        let (_, reply_height) = client(edit);
        close(window);
        assert!(
            reply_height >= metrics.tmHeight,
            "the reply is {reply_height}px high for a {}px line",
            metrics.tmHeight
        );
        assert!(
            after > first,
            "the reply does not scroll: line {first} stays {after}"
        );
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
            log.begin(n, Some("notes - Notepad"), at(), now);
            log.end(
                n,
                Ending {
                    request: &format!("task {n}"),
                    ..Ending::of(End::Done, &format!("Done: task {n}."))
                },
                now,
            );
        }
        assert_eq!(log.len(), RECENT_LIMIT, "only ten runs are kept");
        let ids: Vec<u64> = log.recent().map(|run| run.id).collect();
        assert_eq!(ids, [12, 11, 10, 9, 8, 7, 6, 5, 4, 3], "newest first");
        assert_eq!(
            log.shown().map(|run| run.id),
            Some(12),
            "the newest is shown"
        );
        // Clicking an older one shows it, with its header, steps and reply.
        log.show(5);
        let shown = log.shown().expect("a shown run");
        assert_eq!(shown.id, 5);
        assert_eq!(shown.request, "task 5");
        assert_eq!(shown.ending, "Done: task 5.");
    }

    #[test]
    fn an_ended_run_keeps_no_word_of_the_notes_whole_or_cut() {
        let now = Instant::now();
        let runs = Runs::without_words_of(|| vec!["My case is Wisteriacrescent".to_owned()]);
        let mut log = runs.lock();
        log.begin(1, Some("Wisteriacrescent - Editor"), at(), now);
        log.preview("Step 1: Clicking \"Refresh the list ---- Wiste…\"");
        let live = log.shown().expect("a shown run");
        assert_eq!(live.target.as_deref(), Some("Wisteriacrescent - Editor"));
        assert_eq!(
            live.steps[0].action,
            "Clicking \"Refresh the list ---- Wiste…\""
        );
        log.end(
            1,
            Ending {
                request: "open Wisteriacrescent",
                reply: Some("The window Plan ---- Wiste… is open."),
                ..Ending::of(End::Done, "Sent to \"Wisteriacrescent\".")
            },
            now,
        );
        let kept = log.shown().expect("a shown run");
        assert!(!format!("{kept:?}").contains("Wist"), "{kept:#?}");
        assert_eq!(kept.target.as_deref(), Some("[from your notes] - Editor"));
        assert_eq!(kept.steps[0].state, StepState::Skipped);
        assert_eq!(kept.ending, "Sent to \"[from your notes]\".");

        // A new task closes the open run, which then keeps none either.
        log.begin(2, Some("Wisteriacrescent - Editor"), at(), now);
        log.begin(3, Some("Recipes - Editor"), at(), now);
        log.show(2);
        let closed = log.shown().expect("a shown run");
        assert_eq!(closed.target.as_deref(), Some("[from your notes] - Editor"));
        log.end(3, Ending::of(End::Done, "Sent to \"Refresh\"."), now);
        log.show(3);
        let plain = log.shown().expect("a shown run");
        assert_eq!(plain.target.as_deref(), Some("Recipes - Editor"));
        assert_eq!(plain.ending, "Sent to \"Refresh\".");
    }

    #[test]
    fn a_line_masked_before_it_is_kept_keeps_its_marks() {
        let now = Instant::now();
        let runs = Runs::without_words_of(|| vec!["My notes: Wisteria".to_owned()]);
        let mut log = runs.lock();
        log.begin(1, None, at(), now);
        log.end(
            1,
            Ending::of(End::Done, "Done: [from your notes] is open."),
            now,
        );
        assert_eq!(
            log.shown().expect("a shown run").ending,
            "Done: [from your notes] is open."
        );
    }

    #[test]
    fn the_run_view_shows_each_step_live() {
        let now = Instant::now();
        let mut log = RunLog::default();
        log.begin(7, Some("notes - Notepad"), at(), now);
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
        // A note about the run is its own row, and the step stays running.
        log.entry(&Entry::note("the Save dialog opened"));
        let shown = log.shown().expect("a shown run");
        assert_eq!(shown.steps.len(), 3, "{:?}", shown.steps);
        assert_eq!(shown.steps[1].state, StepState::Running);
        assert_eq!(shown.steps[2].state, StepState::Note);
        log.entry(&step_entry(StepOutcome::Unmatched));
        let shown = log.shown().expect("a shown run");
        assert_eq!(shown.steps.len(), 3, "{:?}", shown.steps);
        assert_eq!(shown.steps[1].state, StepState::Failed);
        // The end leaves nothing running.
        log.end(
            7,
            Ending {
                reply: Some("Saved."),
                ..Ending::of(End::Done, "Done: saved.")
            },
            now,
        );
        let shown = log.shown().expect("a shown run");
        assert!(
            shown
                .steps
                .iter()
                .all(|step| step.state != StepState::Running)
        );
    }

    #[test]
    fn an_approval_shows_as_waiting_not_as_a_control() {
        let now = Instant::now();
        let mut log = RunLog::default();
        log.begin(3, None, at(), now);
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
            shown
                .steps
                .iter()
                .all(|step| step.state != StepState::Waiting),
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
        assert!(
            summary.chars().count() > 120,
            "the reply is longer than the cut"
        );
        let mut log = RunLog::default();
        log.begin(4, None, at(), now);
        log.end(
            4,
            Ending {
                request: &remembered_instruction("type SECRET-7731 into the box", &typed),
                reply: Some(&mask_noted(&typed.hide(&summary), &noted)),
                ..Ending::of(
                    End::Done,
                    &mask_noted(&typed.hide(&format!("Done: {summary}")), &noted),
                )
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

    /// The header and the recent list draw a run's `request`, so no run may hold
    /// the instruction: it can carry a recipient, a typed value or a note's word
    /// that only the planner can mask. It says "Working…" until those masked
    /// facts arrive at the end.
    #[test]
    fn live_and_retained_requests_never_show_unmasked_words() {
        use crate::activity_log::{HIDDEN_TEXT, NOTE_TEXT, mask_noted, remembered_instruction};
        let now = Instant::now();
        let recipient = "bob@example.com";
        let secret = "SECRET-7731";
        let place = "Wisteria Crescent";
        let instruction = format!("send the draft to {recipient} and type {secret} at {place}");
        // The maskers the planner ends a run with: both values were typed, and the
        // place is a word of the user's notes.
        let mut typed = Typed::default();
        for value in [recipient, secret] {
            typed.note(Some(&Operation::SetValue(value.into())));
        }
        let noted = [place.to_owned()];
        let masked = mask_noted(&remembered_instruction(&instruction, &typed), &noted);
        let safe = |request: &str| {
            [recipient, secret, place]
                .iter()
                .all(|word| !request.contains(word))
        };
        let mut log = RunLog::default();
        // What the tray does on dispatch, on the accepted words, and on the first
        // preview of a typed request.
        log.begin(7, Some("Compose"), at(), now);
        log.ensure(7, Some("Compose"), at(), now);
        log.preview(&format!("Step 1 of 2: Typing \"{secret}\" into \"Name\""));
        // Immediately after dispatch: the live header and every retained row.
        let shown = log.shown().expect("a run for the request");
        assert_eq!(shown.request, WORKING_REQUEST, "the live header");
        assert!(
            safe(&shown.request),
            "the live header shows a word: {shown:?}"
        );
        assert!(
            shown.steps.iter().all(|step| !step.action.contains(secret)),
            "a live row shows the value: {:?}",
            shown.steps
        );
        assert!(
            log.recent().all(|run| safe(&run.request)),
            "a retained run shows a word"
        );
        // At the end, the planner's masked request is what the header and the
        // recent list show.
        log.end(
            7,
            Ending {
                request: &masked,
                ..Ending::of(End::Done, "Done: sent.")
            },
            now,
        );
        let shown = log.shown().expect("still shown");
        assert_eq!(shown.request, masked, "the masked facts are shown");
        assert!(safe(&shown.request), "{}", shown.request);
        assert_ne!(shown.request, WORKING_REQUEST, "the facts replace it");
        // A voice task's run starts on accepted words: it too keeps no words,
        // and shows its masked facts when they come.
        let spoken = "type PINEAPPLE-42 at Wisteria Crescent";
        let mut typed = Typed::default();
        typed.note(Some(&Operation::SetValue("PINEAPPLE-42".into())));
        let masked = mask_noted(&remembered_instruction(spoken, &typed), &noted);
        log.ensure(8, Some("Compose"), at(), now);
        let shown = log.shown().expect("the voice run");
        assert_eq!(shown.request, WORKING_REQUEST, "the accepted words");
        assert!(
            !shown.request.contains("PINEAPPLE-42") && !shown.request.contains(place),
            "the accepted words are kept: {shown:?}"
        );
        log.end(
            8,
            Ending {
                request: &masked,
                ..Ending::of(End::Done, "Done: typed.")
            },
            now,
        );
        let shown = log.shown().expect("still shown");
        assert_eq!(shown.request, masked);
        assert!(shown.request.contains(HIDDEN_TEXT), "{}", shown.request);
        assert!(shown.request.contains(NOTE_TEXT), "{}", shown.request);
        // An ending with no facts keeps the neutral request, never the words.
        log.ensure(9, Some("Compose"), at(), now);
        log.end(
            9,
            Ending::of(End::Problem, "Howl could not start the command."),
            now,
        );
        let shown = log.shown().expect("the run with no facts");
        assert_eq!(shown.request, WORKING_REQUEST, "no facts, no request");
        assert!(
            log.recent()
                .all(|run| safe(&run.request) && !run.request.contains("PINEAPPLE-42")),
            "every retained request is safe"
        );
    }

    #[test]
    fn a_stop_after_the_end_does_not_change_the_run() {
        let now = Instant::now();
        let mut log = RunLog::default();
        log.begin(9, None, at(), now);
        log.end(
            9,
            Ending {
                reply: Some("Opened."),
                ..Ending::of(End::Done, "Done: opened.")
            },
            now,
        );
        // A Stop drains after the ending: the finished run keeps its ending.
        log.end(9, Ending::of(End::Stopped, "Stopped."), now);
        let shown = log.shown().expect("a shown run");
        assert_eq!(shown.end, End::Done);
        assert_eq!(shown.ending, "Done: opened.");
        assert_eq!(shown.reply.as_deref(), Some("Opened."));
    }

    #[test]
    fn the_panels_parts_scale_and_never_overlap() {
        use crate::models_picker::scale;
        for dpi in [96, 120, 144] {
            for (width, height) in [(720, 300), (720, 480), (960, 600)] {
                let (width, height) = (scale(dpi, width), scale(dpi, height));
                let layout = layout(
                    width,
                    height,
                    dpi,
                    Content {
                        recent: RECENT_LIMIT,
                        ..Default::default()
                    },
                );
                let inside = |rect: Rect| {
                    rect.left >= 0
                        && rect.top >= 0
                        && rect.right <= width
                        && rect.bottom <= height
                        && rect.left <= rect.right
                        && rect.top <= rect.bottom
                };
                for (name, rect) in [
                    ("header", layout.header),
                    ("request", layout.request),
                    ("meta", layout.meta),
                    ("time", layout.time),
                    ("stop", layout.stop),
                    ("steps", layout.steps),
                    ("ending", layout.ending),
                    ("reply_label", layout.reply_label),
                    ("reply", layout.reply),
                    ("recent_title", layout.recent_title),
                ] {
                    assert!(inside(rect), "{name} {rect:?} at {dpi} dpi");
                }
                assert!(
                    layout
                        .rows
                        .iter()
                        .all(|row| inside(*row) && row.bottom <= layout.steps.bottom)
                );
                assert!(layout.recent.iter().all(|row| inside(*row)));
                // The header's parts never overlap.
                assert!(layout.request.right <= layout.stop.left);
                assert!(layout.request.bottom <= layout.meta.top);
                assert!(layout.meta.bottom <= layout.time.top);
                assert!(layout.time.bottom <= layout.header.bottom);
                // Down the run column in order.
                assert!(layout.header.bottom <= layout.steps.top);
                assert!(layout.steps.bottom <= layout.ending.top);
                assert!(layout.ending.bottom <= layout.reply_label.top);
                assert!(layout.reply_label.bottom <= layout.reply.top);
                // The reply is real, and the recent column is beside it.
                if height >= scale(dpi, 480) {
                    assert!(
                        layout.reply.height() >= scale(dpi, REPLY_MIN),
                        "the reply is {} high at {dpi} dpi",
                        layout.reply.height()
                    );
                    assert!(!layout.rows.is_empty(), "at least one step row fits");
                    assert!(!layout.recent.is_empty(), "recent rows fit");
                }
                assert!(layout.reply.right <= layout.recent_title.left);
                for pair in layout.recent.windows(2) {
                    assert!(pair[0].bottom <= pair[1].top);
                }
            }
        }
    }

    #[test]
    fn the_smallest_home_still_shows_a_step_or_waiting_row() {
        for (width, height, dpi) in [(720, 480, 96), (1008, 681, 144)] {
            let home =
                crate::app_window::layout(width, height, dpi, crate::app_window::Section::Home);
            let panel = layout(
                home.content.width(),
                home.content.height(),
                dpi,
                Content {
                    recent: RECENT_LIMIT,
                    steps: 1,
                    ending: false,
                    hint: false,
                },
            );
            assert!(
                !panel.rows.is_empty(),
                "{width}x{height} at {dpi} dpi: no live or waiting row: {:?}",
                panel.steps
            );
        }
    }

    #[test]
    fn an_approved_step_counts_once_and_only_after_it_runs() {
        use crate::activity_log::Answer;
        let now = Instant::now();
        let mut log = RunLog::default();
        log.begin(2, Some("Form"), SystemTime::now(), now);
        log.waiting(true);
        log.waiting(false);
        log.entry(&Entry::answered(
            "fill in the form".into(),
            "Name (edit)".into(),
            "type".into(),
            Answer::Approved,
            30,
        ));
        let before = log.shown().expect("the run").done_steps();
        log.preview("Step 1 of 1: Typing into Name");
        log.entry(&Entry::window_step(
            "fill in the form".into(),
            "Name (edit)".into(),
            "type".into(),
            StepOutcome::Completed(Verification::Verified),
            true,
        ));
        let run = log.shown().expect("the run");
        assert_eq!(
            (before, run.done_steps(), run.step_count()),
            (0, 1, 1),
            "a yes is not a done step, and the step it approved counts once: {:#?}",
            run.steps
        );
    }

    #[test]
    fn a_live_preview_never_shows_the_value_it_will_type() {
        let now = Instant::now();
        let mut log = RunLog::default();
        log.begin(1, None, at(), now);
        // The pill's own previews, as the planner sends them.
        log.preview("Step 1 of 2: Typing \"SECRET-7731\" into \"Name\"");
        let row = &log.shown().expect("a shown run").steps[0];
        assert!(!row.action.contains("SECRET-7731"), "{row:?}");
        assert!(
            !row.action.contains("Name"),
            "no prose after the value: {row:?}"
        );
        log.preview("Step 2 of 2: Adding \"SECRET-7731\" to \"Subject\"");
        let row = &log.shown().expect("a shown run").steps[0];
        assert!(!row.action.contains("SECRET-7731"), "{row:?}");
        // A value with a quote of its own cannot leak its tail.
        log.preview("Step 2 of 2: Typing \"a \"b\" c\" into \"Subject\"");
        let row = &log.shown().expect("a shown run").steps[0];
        assert_eq!(row.action, "Typing into a control", "{row:?}");
        // A preview with no value is kept whole.
        log.preview("Step 3 of 3: Clicking \"Send\"");
        let row = &log.shown().expect("a shown run").steps[0];
        assert_eq!(row.action, "Clicking \"Send\"");
    }

    #[test]
    fn a_go_after_a_preview_keeps_one_step() {
        let now = Instant::now();
        let mut log = RunLog::default();
        log.begin(1, None, at(), now);
        log.preview("Step 1: Clicking Save - Go, Skip or Stop?");
        log.entry(&Entry::preview_go());
        log.preview("Step 1: Clicking Save");
        log.entry(&step_entry(StepOutcome::Completed(Verification::Verified)));
        log.end(1, Ending::of(End::Done, "Saved"), now);
        let run = log.shown().expect("the run");
        assert_eq!(
            run.step_count(),
            1,
            "one action, not a skipped twin: {:#?}",
            run.steps
        );
    }

    #[test]
    fn all_ten_recent_runs_have_a_row_at_the_default_size() {
        let home = crate::app_window::layout(960, 600, 96, crate::app_window::Section::Home);
        let panel = layout(
            home.content.width(),
            home.content.height(),
            96,
            Content {
                recent: RECENT_LIMIT,
                ..Default::default()
            },
        );
        assert_eq!(
            panel.recent.len(),
            RECENT_LIMIT,
            "the oldest kept run has no row and the recent column cannot scroll"
        );
    }

    #[test]
    fn the_clock_shows_minutes_and_hours() {
        assert_eq!(clock(Duration::from_secs(7)), "0:07");
        assert_eq!(clock(Duration::from_secs(62)), "1:02");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
    }
}
