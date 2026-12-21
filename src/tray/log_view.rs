//! The Activity log and Settings sections of the app window: their model and layout,
//! as plain data and arithmetic, so they are tested on every platform. The window
//! that paints them is in `app_window`'s `log_panel`.
//!
//! The activity view is built from the log file alone, which is already masked when
//! it is written (`activity_log`): nothing here can unmask it, and nothing here holds
//! typed or spoken words or note text.

use crate::models_picker::{Rect, scale, wrapped_lines};

/// A gap in the log's timestamps that starts a new request on its own.
pub const REQUEST_GAP_SECS: u64 = 300;

const TOOLBAR: i32 = 24;
const SEARCH_ROW: i32 = 26;
const GAP_ROW: i32 = 8;
const CHIP_GAP: i32 = 6;
const ROW_HEIGHT: i32 = 32;
const ROW_GAP: i32 = 2;
const INSPECTOR_HEADER: i32 = 36;
const INSPECTOR_LINE: i32 = 16;
const INSPECTOR_NOTE: i32 = 22;
const INSPECTOR_PAD: i32 = 10;
const SWITCH_WIDTH: i32 = 36;
const SWITCH_HEIGHT: i32 = 18;
const SETTING_PAD: i32 = 10;
const SETTING_TITLE: i32 = 20;
const SETTING_DETAIL: i32 = 18;
/// An average character's width, for reserving room before anything is drawn.
const TEXT: i32 = 7;

fn row(left: i32, top: i32, right: i32, height: i32) -> Rect {
    Rect {
        left,
        top,
        right,
        bottom: top + height,
    }
}

/// One line of the log file, as written, with its fields split out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// The timestamp as written (`2026-12-16T05:12:03Z`).
    pub stamp: String,
    /// The same time in seconds since the epoch, when it parses.
    pub at: Option<u64>,
    /// The whole line, exactly as the file holds it.
    pub text: String,
    /// The instruction field, when the line has all six fields.
    pub instruction: Option<String>,
    pub control: String,
    pub action: String,
    pub result: String,
    pub approval: String,
}

/// One request: the lines of the log written for it, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub lines: Vec<Line>,
}

impl Request {
    /// The masked request the row shows: its first real instruction.
    pub fn label(&self) -> &str {
        self.lines
            .iter()
            .filter_map(|line| line.instruction.as_deref())
            .find(|instruction| *instruction != "-")
            .unwrap_or("-")
    }

    /// How the request ended: the worst of its lines, so a note written after a
    /// stopped or failed run never turns it into a done one - but a wait that a
    /// later line shows the outcome of no longer counts, since the person
    /// answered it and its step ran.
    pub fn ending(&self) -> Ending {
        self.lines
            .iter()
            .enumerate()
            .filter(|(index, _)| !self.settled(*index))
            .map(|(_, line)| ending_of(line))
            .fold(Ending::Done, Ending::worst)
    }

    /// Whether the line at `index` is a wait a later line of this request shows
    /// the outcome of.
    fn settled(&self, index: usize) -> bool {
        ending_of(&self.lines[index]) == Ending::NeedsYou
            && self.lines[index + 1..].iter().any(executed)
    }

    /// The request's first time, as the file wrote it: `19:09:12 UTC`.
    pub fn time(&self) -> String {
        let Some(line) = self.lines.first() else {
            return String::new();
        };
        match line.stamp.get(11..19) {
            Some(time) => format!("{time} UTC"),
            None => line.stamp.clone(),
        }
    }

    /// The request's exact log lines, as the file holds them.
    pub fn inspector(&self) -> Vec<String> {
        self.lines.iter().map(|line| line.text.clone()).collect()
    }
}

/// Whether a line shows a step's own outcome: an execution's result. A wait is
/// not one, nor is the approval that lets a step run (approving is not running),
/// nor a note that belongs to no step.
fn executed(line: &Line) -> bool {
    let step = line
        .instruction
        .as_deref()
        .is_some_and(|instruction| instruction != "-");
    step && ending_of(line) != Ending::NeedsYou
}

/// How one line ended a request.
fn ending_of(line: &Line) -> Ending {
    let result = line.result.as_str();
    let approval = line.approval.as_str();
    if result.starts_with("failed")
        || result.starts_with("blocked")
        || result.starts_with("not started")
        || matches!(
            result,
            "could not act" | "no matching control" | "the window could not be read"
        )
        || result.starts_with("refused")
        || result == "did not finish"
    {
        return Ending::Failed;
    }
    // A wait, and the approval that answers it: approving is not running, so
    // the answer is not an outcome either - only a later line settles it.
    if matches!(
        result,
        "waiting for your approval"
            | "will run"
            | "more than one control matched, asked which"
            | "not run, it needs your screen"
            | "paused, needs your screen"
    ) {
        return Ending::NeedsYou;
    }
    if result.contains("stopped")
        || result.starts_with("canceled")
        || result.starts_with("declined")
        || result.contains("skipped")
        || approval.contains("stopped by you")
        || result.starts_with("paused")
    {
        return Ending::Stopped;
    }
    Ending::Done
}

/// How a request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Done,
    Stopped,
    NeedsYou,
    Failed,
}

impl Ending {
    pub const ALL: [Ending; 4] = [
        Ending::Done,
        Ending::Stopped,
        Ending::NeedsYou,
        Ending::Failed,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Ending::Done => "Done",
            Ending::Stopped => "Stopped",
            Ending::NeedsYou => "Needs you",
            Ending::Failed => "Failed",
        }
    }

    /// How bad the ending is, for [`Ending::worst`]: Failed over Stopped over
    /// Needs you over Done.
    fn rank(self) -> u8 {
        match self {
            Ending::Done => 0,
            Ending::NeedsYou => 1,
            Ending::Stopped => 2,
            Ending::Failed => 3,
        }
    }

    /// The worse of two endings.
    fn worst(self, other: Ending) -> Ending {
        if other.rank() > self.rank() {
            other
        } else {
            self
        }
    }
}

/// What the log page shows: an ending (all of them when `None`) and a search.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub ending: Option<Ending>,
    pub query: String,
}

/// Whether `request` passes `filter`. The search reads only the masked text the
/// file holds, never anything else.
pub fn matches(request: &Request, filter: &Filter) -> bool {
    if let Some(ending) = filter.ending
        && request.ending() != ending
    {
        return false;
    }
    let query = filter.query.trim().to_lowercase();
    query.is_empty()
        || request
            .lines
            .iter()
            .any(|line| line.text.to_lowercase().contains(&query))
}

/// The indices of the requests `filter` keeps, the newest first as the page lists
/// them.
pub fn visible(requests: &[Request], filter: &Filter) -> Vec<usize> {
    requests
        .iter()
        .enumerate()
        .filter(|(_, request)| matches(request, filter))
        .map(|(index, _)| index)
        .rev()
        .collect()
}

/// A command the sections send to the tray, which runs the tray menu's own path for
/// it: the same setter, the same question, the same persistence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    PreviewFirst,
    DriveMode,
    HandsFreeMic,
    SpeakReplies,
    Live,
    ClearLog,
    OpenLog,
    Notes,
}

/// The shortcut, shown read-only, key by key.
pub const SHORTCUT: [&str; 3] = ["Ctrl", "Alt", "Space"];

/// One Settings switch, in the order the section shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    PreviewFirst,
    DriveMode,
    HandsFreeMic,
    SpeakReplies,
    Live,
}

impl Toggle {
    #[cfg_attr(not(test), allow(dead_code))]
    pub const ALL: [Toggle; 5] = [
        Toggle::PreviewFirst,
        Toggle::DriveMode,
        Toggle::HandsFreeMic,
        Toggle::SpeakReplies,
        Toggle::Live,
    ];

    /// The tray menu item this switch is: flipping it runs that item's own code.
    pub fn command(self) -> Command {
        match self {
            Toggle::PreviewFirst => Command::PreviewFirst,
            Toggle::DriveMode => Command::DriveMode,
            Toggle::HandsFreeMic => Command::HandsFreeMic,
            Toggle::SpeakReplies => Command::SpeakReplies,
            Toggle::Live => Command::Live,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Toggle::PreviewFirst => "Preview first",
            Toggle::DriveMode => "Drive mode",
            Toggle::HandsFreeMic => "Hands-free mic",
            Toggle::SpeakReplies => "Speak replies",
            Toggle::Live => "Live",
        }
    }

    /// The one line under the title, as the preview words it.
    pub fn detail(self) -> &'static str {
        match self {
            Toggle::PreviewFirst => {
                "Show each step and wait for Go on the Stop bar. No answer counts as Stop."
            }
            Toggle::DriveMode => "Type in front, key by key, instead of working in the background.",
            Toggle::HandsFreeMic => "Keep the mic open. Speak, or press Esc twice to close it.",
            Toggle::SpeakReplies => {
                "Say \u{201c}Done.\u{201d}, \u{201c}Stopped.\u{201d} and questions out loud."
            }
            Toggle::Live => {
                "Hands-free and speaks replies. Ends by itself after ten minutes of quiet."
            }
        }
    }
}

/// The tray's switch states, as the section shows them: one snapshot, so the menu
/// and the section can never disagree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub preview_first: bool,
    pub drive_mode: bool,
    pub hands_free: bool,
    pub speak_replies: bool,
    pub live: bool,
}

impl Options {
    pub fn get(self, toggle: Toggle) -> bool {
        match toggle {
            Toggle::PreviewFirst => self.preview_first,
            Toggle::DriveMode => self.drive_mode,
            Toggle::HandsFreeMic => self.hands_free,
            Toggle::SpeakReplies => self.speak_replies,
            Toggle::Live => self.live,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set(&mut self, toggle: Toggle, on: bool) {
        match toggle {
            Toggle::PreviewFirst => self.preview_first = on,
            Toggle::DriveMode => self.drive_mode = on,
            Toggle::HandsFreeMic => self.hands_free = on,
            Toggle::SpeakReplies => self.speak_replies = on,
            Toggle::Live => self.live = on,
        }
    }
}

/// One row of the Settings page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Toggle(Toggle),
    Notes,
    Shortcut,
}

impl Row {
    pub const ALL: [Row; 7] = [
        Row::Toggle(Toggle::PreviewFirst),
        Row::Toggle(Toggle::DriveMode),
        Row::Toggle(Toggle::HandsFreeMic),
        Row::Toggle(Toggle::SpeakReplies),
        Row::Toggle(Toggle::Live),
        Row::Notes,
        Row::Shortcut,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Row::Toggle(toggle) => toggle.title(),
            Row::Notes => "Notes for the planner",
            Row::Shortcut => "Shortcut",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Row::Toggle(toggle) => toggle.detail(),
            Row::Notes => {
                "Background, never commands. They stay on this PC and go to a cloud model only while one is on."
            }
            Row::Shortcut => "Tap to type, hold to talk.",
        }
    }

    /// What a click sends, or `None` for a read-only row.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn command(self) -> Option<Command> {
        match self {
            Row::Toggle(toggle) => Some(toggle.command()),
            Row::Notes => Some(Command::Notes),
            Row::Shortcut => None,
        }
    }
}

/// The words on the Activity page, as the preview has them.
pub const SEARCH_HINT: &str = "Search";
pub const OPEN_LOG: &str = "Open log file";
pub const CLEAR_LOG: &str = "Clear log…";
pub const EMPTY_LOG: &str = "The log is empty. New runs appear here as Howl works.";
pub const NO_MATCH: &str = "No runs match this filter.";
pub const SHOW_ALL: &str = "Show all";
pub const ANSWERS_NEVER_LOGGED: &str = "Your answers are never logged.";

/// A list's scroll position, in pixels, with the part of a wheel notch not yet used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scroll {
    pub offset: i32,
    pub rest: i32,
}

impl Scroll {
    /// `offset`, kept between the top and the last full page.
    pub fn clamped(self, content: i32, viewport: i32) -> i32 {
        self.offset.clamp(0, (content - viewport).max(0))
    }

    /// Scroll by a wheel `delta`, one `step` per notch: whether the position moved.
    pub fn wheel(&mut self, delta: i32, step: i32, content: i32, viewport: i32) -> bool {
        let before = self.clamped(content, viewport);
        let lines = crate::models_picker::wheel_lines(delta, &mut self.rest, step);
        self.offset = (before - lines).clamp(0, (content - viewport).max(0));
        self.offset != before
    }
}

/// Where the Activity page's parts go, in physical pixels: the toolbar, the search
/// box, the actions, and the rows with their inspectors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLayout {
    /// The filter chips: All, then each ending.
    pub filters: Vec<(Option<Ending>, Rect)>,
    /// The search box's frame.
    pub search: Rect,
    /// Where the search edit goes inside the frame.
    pub search_edit: Rect,
    pub open: Rect,
    pub clear: Rect,
    pub list: Rect,
    pub rows: Vec<RowLayout>,
    pub content_height: i32,
    pub scroll: i32,
    /// When nothing is shown: the message and the "Show all" button.
    pub empty: Option<(Rect, Rect)>,
}

/// One request's row, and its inspector when it is the selected one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowLayout {
    /// The index into the requests the layout was given.
    pub request: usize,
    /// The row itself: time, request and ending.
    pub head: Rect,
    pub body: Option<InspectorLayout>,
}

/// The open row's detail: the run header, each exact log line, and the privacy note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectorLayout {
    pub header: Rect,
    pub lines: Vec<Rect>,
    pub note: Rect,
}

/// Lay the Activity page out inside `content` for `requests`, as `filter` keeps them
/// and with `selected` (an index into `requests`) open.
pub fn log_layout(
    content: Rect,
    dpi: i32,
    requests: &[Request],
    filter: &Filter,
    selected: Option<usize>,
    scroll: Scroll,
) -> LogLayout {
    let s = |value: i32| scale(dpi, value);
    let pad = s(16);
    // The filter chips, All first, then one per ending.
    let mut filters = Vec::new();
    let mut left = content.left;
    for ending in std::iter::once(None).chain(Ending::ALL.map(Some)) {
        let word = ending.map_or("All", Ending::word);
        let width = s(TEXT) * word.chars().count() as i32 + s(18);
        filters.push((ending, row(left, content.top, left + width, s(TOOLBAR))));
        left += width + s(CHIP_GAP);
    }
    // The search box, then the two actions, on the next line.
    let action = |text: &str| s(TEXT) * text.chars().count() as i32 + s(16);
    let actions_top = content.top + s(TOOLBAR) + s(GAP_ROW);
    let clear = row(
        (content.right - action(CLEAR_LOG)).max(content.left),
        actions_top,
        content.right,
        s(SEARCH_ROW),
    );
    let open = row(
        (clear.left - s(8) - action(OPEN_LOG)).max(content.left),
        actions_top,
        (clear.left - s(8)).max(content.left),
        s(SEARCH_ROW),
    );
    let search = row(
        content.left,
        actions_top,
        (open.left - s(8)).max(content.left),
        s(SEARCH_ROW),
    );
    let search_edit = inset(search, s(8), s(4));
    let list = Rect {
        left: content.left,
        top: search.bottom + s(10),
        right: content.right,
        bottom: content.bottom.max(search.bottom + s(10)),
    };
    // Each kept request's height: its row, and its inspector when open.
    let text_width = (list.width() - 2 * pad).max(s(40));
    let visible = visible(requests, filter);
    let mut heights = Vec::new();
    for &index in &visible {
        let mut height = s(ROW_HEIGHT) + s(ROW_GAP);
        if selected == Some(index) {
            height += s(INSPECTOR_HEADER) + s(INSPECTOR_PAD) + s(INSPECTOR_PAD);
            for line in &requests[index].lines {
                height += wrapped_lines(dpi, text_width, &line.text) * s(INSPECTOR_LINE);
            }
            height += s(INSPECTOR_NOTE);
        }
        heights.push(height);
    }
    let content_height: i32 = heights.iter().sum();
    let scroll = scroll.clamped(content_height, list.height());
    let mut top = list.top - scroll;
    let mut rows = Vec::new();
    for (position, &index) in visible.iter().enumerate() {
        let rect = Rect {
            left: list.left,
            top,
            right: list.right,
            bottom: top + heights[position],
        };
        top = rect.bottom;
        // Only what shows in the list: the rest is clipped away.
        if rect.bottom <= list.top || rect.top >= list.bottom {
            continue;
        }
        let head = Rect {
            bottom: rect.top + s(ROW_HEIGHT),
            ..rect
        };
        let body = (selected == Some(index)).then(|| {
            let header = row(
                list.left + pad,
                head.bottom,
                list.right - pad,
                s(INSPECTOR_HEADER),
            );
            let mut line_top = header.bottom + s(INSPECTOR_PAD);
            let lines: Vec<Rect> = requests[index]
                .lines
                .iter()
                .map(|line| {
                    let height = wrapped_lines(dpi, text_width, &line.text) * s(INSPECTOR_LINE);
                    let rect = row(list.left + pad, line_top, list.right - pad, height);
                    line_top += height;
                    rect
                })
                .collect();
            let note = row(
                list.left + pad,
                line_top + s(INSPECTOR_PAD) / 2,
                list.right - pad,
                s(INSPECTOR_NOTE),
            );
            InspectorLayout {
                header,
                lines,
                note,
            }
        });
        rows.push(RowLayout {
            request: index,
            head,
            body,
        });
    }
    let empty = visible.is_empty().then(|| {
        let message = row(list.left + pad, list.top, list.right - pad, s(40));
        let show_all = row(
            list.left + pad,
            message.bottom,
            list.left + pad + s(80),
            s(28),
        );
        (message, show_all)
    });
    LogLayout {
        filters,
        search,
        search_edit,
        open,
        clear,
        list,
        rows,
        content_height,
        scroll,
        empty,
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

/// What a click on the Activity page does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogHit {
    /// Pick a filter; `None` is All.
    Filter(Option<Ending>),
    OpenLog,
    ClearLog,
    /// Open or close this request's inspector.
    Row(usize),
    /// The "Show all" button of the empty state.
    ShowAll,
}

impl LogHit {
    /// The tray command a hit sends, if it sends one. A filter or a row stays in
    /// the window.
    pub fn command(self) -> Option<Command> {
        match self {
            LogHit::OpenLog => Some(Command::OpenLog),
            LogHit::ClearLog => Some(Command::ClearLog),
            LogHit::Filter(_) | LogHit::Row(_) | LogHit::ShowAll => None,
        }
    }
}

/// What a point on the Activity page hits.
pub fn log_hit(layout: &LogLayout, x: i32, y: i32) -> Option<LogHit> {
    for (ending, rect) in &layout.filters {
        if rect.contains(x, y) {
            return Some(LogHit::Filter(*ending));
        }
    }
    if layout.open.contains(x, y) {
        return Some(LogHit::OpenLog);
    }
    if layout.clear.contains(x, y) {
        return Some(LogHit::ClearLog);
    }
    if let Some((message, show_all)) = layout.empty {
        if show_all.contains(x, y) {
            return Some(LogHit::ShowAll);
        }
        if message.contains(x, y) {
            return None;
        }
    }
    if layout.list.contains(x, y) {
        for row in &layout.rows {
            if row.head.contains(x, y) {
                return Some(LogHit::Row(row.request));
            }
        }
    }
    None
}

/// Where the Settings page's rows go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsLayout {
    /// The page the rows show in.
    pub view: Rect,
    pub rows: Vec<SettingsRowLayout>,
    pub content_height: i32,
    pub scroll: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsRowLayout {
    pub row: Row,
    pub rect: Rect,
    /// The switch's track, for a toggle row.
    pub switch: Option<Rect>,
    /// The Notes link, for the Notes row.
    pub link: Option<Rect>,
}

/// Lay the Settings page out inside `content`.
pub fn settings_layout(content: Rect, dpi: i32, scroll: Scroll) -> SettingsLayout {
    let s = |value: i32| scale(dpi, value);
    let pad = s(16);
    let detail_width = (content.width() - 2 * pad - s(SWITCH_WIDTH) - s(32)).max(s(40));
    let mut heights = Vec::new();
    for row in Row::ALL {
        heights.push(
            s(SETTING_PAD)
                + s(SETTING_TITLE)
                + s(4)
                + wrapped_lines(dpi, detail_width, row.detail()) * s(SETTING_DETAIL)
                + s(SETTING_PAD),
        );
    }
    let content_height: i32 = heights.iter().sum();
    let scroll = scroll.clamped(content_height, content.height());
    let mut top = content.top - scroll;
    let mut rows = Vec::new();
    for (position, setting) in Row::ALL.into_iter().enumerate() {
        let rect = Rect {
            left: content.left,
            top,
            right: content.right,
            bottom: top + heights[position],
        };
        top = rect.bottom;
        let control_top = rect.top + s(SETTING_PAD);
        let switch = matches!(setting, Row::Toggle(_)).then(|| {
            row(
                rect.right - pad - s(SWITCH_WIDTH),
                control_top + s(1),
                rect.right - pad,
                s(SWITCH_HEIGHT),
            )
        });
        let link = (setting == Row::Notes).then(|| {
            row(
                rect.right - pad - s(64),
                control_top,
                rect.right - pad,
                s(SETTING_TITLE),
            )
        });
        rows.push(SettingsRowLayout {
            row: setting,
            rect,
            switch,
            link,
        });
    }
    SettingsLayout {
        view: content,
        rows,
        content_height,
        scroll,
    }
}

/// What a click on the Settings page does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsHit {
    Toggle(Toggle),
    Notes,
}

impl SettingsHit {
    pub fn command(self) -> Command {
        match self {
            SettingsHit::Toggle(toggle) => toggle.command(),
            SettingsHit::Notes => Command::Notes,
        }
    }
}

/// What a point on the Settings page hits.
pub fn settings_hit(layout: &SettingsLayout, x: i32, y: i32) -> Option<SettingsHit> {
    if !layout.view.contains(x, y) {
        return None;
    }
    for row in &layout.rows {
        if !row.rect.contains(x, y) {
            continue;
        }
        return match row.row {
            Row::Toggle(toggle) => Some(SettingsHit::Toggle(toggle)),
            Row::Notes => Some(SettingsHit::Notes),
            Row::Shortcut => None,
        };
    }
    None
}

/// The log as the window shows it: the file's requests, reread only when the file
/// changes, so a repaint never parses the same text twice.
#[derive(Clone, Debug, Default)]
pub struct LogState {
    pub path: Option<std::path::PathBuf>,
    pub requests: Vec<Request>,
    /// The size and time of the text last read.
    stamp: Option<(u64, Option<std::time::SystemTime>)>,
}

impl LogState {
    pub fn new(path: Option<std::path::PathBuf>) -> Self {
        Self {
            path,
            requests: Vec::new(),
            stamp: None,
        }
    }

    /// How many requests the log holds.
    pub fn count(&self) -> usize {
        self.requests.len()
    }

    /// Reread the file if it changed since the last read, and say whether it did.
    /// A missing or unreadable file reads as empty; a half-written last line is
    /// left out.
    pub fn reload(&mut self) -> bool {
        let Some(path) = &self.path else {
            return false;
        };
        let stamp = std::fs::metadata(path)
            .ok()
            .map(|meta| (meta.len(), meta.modified().ok()));
        if stamp == self.stamp && self.stamp.is_some() {
            return false;
        }
        let text = std::fs::read_to_string(path).unwrap_or_default();
        // A line the writer is still appending waits for its newline.
        let text = match text.rfind('\n') {
            Some(end) => &text[..=end],
            None => "",
        };
        self.requests = requests(text);
        self.stamp = stamp;
        true
    }
}

/// Everything the two sections remember between paints.
#[derive(Clone, Debug, Default)]
pub struct Sections {
    pub log: LogState,
    pub log_scroll: Scroll,
    pub settings_scroll: Scroll,
    pub filter: Filter,
    /// The request whose inspector is open, by its index in `log.requests`.
    pub selected: Option<usize>,
    /// The tray's switch states, pushed to the window so the menu and the
    /// section show the same thing.
    pub options: Options,
}

/// The log file's lines, grouped by request: a new request starts when the
/// instruction field differs from the line before, when the gap between their
/// timestamps is over [`REQUEST_GAP_SECS`], or when the time goes backwards. A line
/// that carries no instruction of its own (a note, or a line that does not parse)
/// stays with the request before it.
pub fn requests(text: &str) -> Vec<Request> {
    let mut requests: Vec<Request> = Vec::new();
    // The last instruction of the request being built, ignoring its notes.
    let mut last: Option<String> = None;
    for line in text.lines().filter_map(parse_line) {
        let split = match requests.last() {
            None => true,
            Some(request) => starts_request(
                &line,
                request.lines.last().expect("a line"),
                last.as_deref(),
            ),
        };
        if split {
            requests.push(Request::default());
            last = None;
        }
        let request = requests.last_mut().expect("a request");
        request.lines.push(line);
        if let Some(instruction) = request
            .lines
            .last()
            .and_then(|line| line.instruction.as_deref())
            && instruction != "-"
        {
            last = Some(instruction.to_owned());
        }
    }
    requests
}

/// Whether `line` begins a new request after `previous`: a gap over
/// [`REQUEST_GAP_SECS`] or time going backwards does it, and so does a real
/// instruction that differs from `last`, the request's last one (a note carries no
/// instruction of its own and never begins a request).
fn starts_request(line: &Line, previous: &Line, last: Option<&str>) -> bool {
    if let (Some(now), Some(before)) = (line.at, previous.at)
        && (now < before || now - before > REQUEST_GAP_SECS)
    {
        return true;
    }
    match (line.instruction.as_deref(), last) {
        (Some(now), Some(before)) if now != "-" => now != before,
        _ => false,
    }
}

/// One line as the file writes it (`{ts} | instruction: ... | control: ... | action:
/// ... | result: ... | approval: ...`), or the line kept whole with what could be read.
fn parse_line(raw: &str) -> Option<Line> {
    let mut fields = raw.split(" | ");
    let stamp = fields.next()?.to_owned();
    let at = seconds(&stamp);
    let rest: Vec<&str> = fields.collect();
    // A header or any other line that is neither stamped nor entry-shaped is not a line.
    if at.is_none() && rest.len() < 5 {
        return None;
    }
    let mut line = Line {
        stamp,
        at,
        text: raw.to_owned(),
        instruction: None,
        control: String::new(),
        action: String::new(),
        result: String::new(),
        approval: String::new(),
    };
    if rest.len() >= 5 {
        let field = |text: &str, name: &str| {
            text.strip_prefix(name)
                .map_or_else(|| text.to_owned(), str::to_owned)
        };
        line.instruction = rest[0].strip_prefix("instruction: ").map(str::to_owned);
        line.control = field(rest[1], "control: ");
        line.action = field(rest[2], "action: ");
        line.result = field(rest[3], "result: ");
        line.approval = field(rest[4], "approval: ");
    }
    Some(line)
}

/// `2026-12-16T05:12:03Z`, as [`crate::activity_log::timestamp`] writes it, in
/// seconds since the epoch.
fn seconds(stamp: &str) -> Option<u64> {
    let bytes = stamp.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return None;
    }
    let number = |range: std::ops::Range<usize>| stamp.get(range)?.parse::<u64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let days = days_from_civil(year as i64, month as u32, day as u32);
    u64::try_from(days)
        .ok()?
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + minute * 60 + second)
}

/// Days since 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's algorithm),
/// the inverse of `activity_log::civil_from_days`.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = (i64::from(month) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A log file with its header and one line per entry: (time, instruction, result).
    fn log(entries: &[(&str, &str, &str)]) -> String {
        let mut text = format!("{}\n", crate::activity_log::HEADER);
        for (stamp, instruction, result) in entries {
            text.push_str(&format!(
                "{stamp} | instruction: {instruction} | control: a button | action: click | result: {result} | approval: not needed\n"
            ));
        }
        text
    }

    #[test]
    fn the_activity_section_groups_lines_by_request() {
        // The same instruction with a 200 s gap: one request.
        let one = log(&[
            ("2026-12-19T19:09:12Z", "click Save", "done"),
            ("2026-12-19T19:12:32Z", "click Save", "done"),
        ]);
        assert_eq!(requests(&one).len(), 1, "a slow step stays one request");
        // Two different instructions 5 s apart: two requests.
        let two = log(&[
            ("2026-12-19T19:09:12Z", "click Save", "done"),
            ("2026-12-19T19:09:17Z", "type hello", "done"),
        ]);
        assert_eq!(requests(&two).len(), 2, "two quick commands stay separate");
        // The same instruction with a 400 s gap: two requests.
        let late = log(&[
            ("2026-12-19T19:09:12Z", "click Save", "done"),
            ("2026-12-19T19:15:52Z", "click Save", "done"),
        ]);
        assert_eq!(requests(&late).len(), 2, "a late answer starts nothing new");
        // A timestamp that goes backwards: two requests.
        let backwards = log(&[
            ("2026-12-19T19:09:12Z", "click Save", "done"),
            ("2026-12-19T19:09:10Z", "click Save", "done"),
        ]);
        assert_eq!(requests(&backwards).len(), 2, "time went backwards");
        // A note stays with its request, and the request after it starts fresh.
        let noted = log(&[
            ("2026-12-19T19:09:12Z", "click Save", "done"),
            ("2026-12-19T19:09:13Z", "-", "stopped by you"),
            ("2026-12-19T19:10:31Z", "type hello", "done"),
        ]);
        let groups = requests(&noted);
        assert_eq!(groups.len(), 2, "the note did not begin one");
        assert_eq!(groups[0].lines.len(), 2, "the note stays with its request");
        assert_eq!(groups[1].lines.len(), 1);
        // A header alone holds no request.
        assert_eq!(
            requests(&format!("{}\n", crate::activity_log::HEADER)).len(),
            0
        );
    }

    /// One masked line as the file writes it.
    fn masked(stamp: &str, instruction: &str, result: &str, approval: &str) -> String {
        format!(
            "{stamp} | instruction: {instruction} | control: a button | action: click | result: {result} | approval: {approval}"
        )
    }

    #[test]
    fn the_inspector_shows_only_masked_lines() {
        use crate::activity_log::{Typed, hide_noted};
        // What the user typed and what a note held, through the log's own maskers.
        let secret = "SECRET-7731";
        let note = "SyntheticOrchid";
        let typed = Typed::default();
        let masked_step = typed.hide_with(&format!("type {secret} into Notes"), Some(secret));
        assert!(
            !masked_step.contains(secret),
            "precondition: the masker hides it"
        );
        let masked_note = hide_noted(&format!("open {note}"), &[note.to_owned()]);
        assert!(
            !masked_note.contains(note),
            "precondition: the masker hides it"
        );
        let text = format!(
            "{}\n{}\n",
            masked("2026-12-19T19:09:12Z", &masked_step, "done", "not needed"),
            masked("2026-12-19T19:09:14Z", &masked_note, "done", "not needed"),
        );

        let all = requests(&text);
        let shown: Vec<String> = all.iter().flat_map(Request::inspector).collect();
        assert!(!shown.is_empty(), "the inspector shows the request's lines");
        for line in &shown {
            assert!(
                !line.contains(secret),
                "the typed secret is not shown: {line}"
            );
            assert!(!line.contains(note), "the note word is not shown: {line}");
        }
        assert!(
            shown
                .iter()
                .any(|line| line.contains("[typed text hidden]"))
        );
        assert!(shown.iter().any(|line| line.contains("[from your notes]")));
        // Exactly the file's lines, in order, not a reformatted copy.
        let file: Vec<&str> = text.lines().collect();
        assert_eq!(shown, file);
    }

    #[test]
    fn search_filters_masked_text_only() {
        let secret = "SECRET-7731";
        let typed = crate::activity_log::Typed::default();
        let masked_step = typed.hide_with(&format!("type {secret} into Notes"), Some(secret));
        let text = format!(
            "{}\n{}\n",
            masked("2026-12-19T19:09:12Z", &masked_step, "done", "not needed"),
            masked("2026-12-19T19:09:14Z", "click Save", "done", "not needed"),
        );
        let all = requests(&text);
        assert_eq!(all.len(), 2, "precondition: two requests");
        // The typed secret is nowhere in the masked text, so searching finds nothing.
        let secret_search = Filter {
            ending: None,
            query: secret.to_owned(),
        };
        assert!(visible(&all, &secret_search).is_empty());
        // The mask it was replaced with is there, and finds its request.
        let mask_search = Filter {
            ending: None,
            query: "[typed text hidden]".to_owned(),
        };
        assert_eq!(visible(&all, &mask_search), [0]);
        // Case does not matter.
        let save = Filter {
            ending: None,
            query: "save".to_owned(),
        };
        assert_eq!(visible(&all, &save), [1]);
    }

    #[test]
    fn the_ending_word_comes_from_the_last_line() {
        let cases: &[(&str, &str, Ending)] = &[
            ("done", "not needed", Ending::Done),
            ("sent, no change confirmed", "not needed", Ending::Done),
            (
                "waiting for your approval",
                "asked first (Send)",
                Ending::NeedsYou,
            ),
            (
                "not run, it needs your screen",
                "not needed",
                Ending::NeedsYou,
            ),
            ("could not act", "not needed", Ending::Failed),
            ("blocked", "not needed", Ending::Failed),
            (
                "failed at step 2: the window it needs is not open",
                "not needed",
                Ending::Failed,
            ),
            ("stopped before acting", "not needed", Ending::Stopped),
            (
                "canceled, nothing was run",
                "declined by you",
                Ending::Stopped,
            ),
            (
                "canceled, nothing was run",
                "stopped by you, counted as no",
                Ending::Stopped,
            ),
            (
                "skipped by you in preview, nothing was run",
                "not needed",
                Ending::Stopped,
            ),
        ];
        for (result, approval, ending) in cases {
            let text = format!(
                "{}\n",
                masked("2026-12-19T19:09:12Z", "click Save", result, approval)
            );
            let request = requests(&text).remove(0);
            assert_eq!(request.ending(), *ending, "{result} / {approval}");
            assert_eq!(request.ending().word(), ending.word());
        }
        // A note at the end decides too: a request stopped by the user is Stopped,
        // though its last step said done.
        let text = format!(
            "{}\n{}\n",
            masked("2026-12-19T19:09:12Z", "click Save", "done", "not needed"),
            masked("2026-12-19T19:09:13Z", "-", "stopped by you", "-"),
        );
        assert_eq!(requests(&text).remove(0).ending(), Ending::Stopped);
    }

    #[test]
    fn a_wait_counts_until_the_step_it_asked_about_runs() {
        let request = |lines: &[(&str, &str, &str)]| {
            let text: String = lines
                .iter()
                .map(|(instruction, result, approval)| {
                    masked("2026-12-19T19:09:12Z", instruction, result, approval) + "\n"
                })
                .collect();
            requests(&text).remove(0)
        };
        let ask = (
            "click delete draft",
            "waiting for your approval",
            "asked first (Delete)",
        );
        let note = ("-", "Live off", "-");
        // A line: its instruction, result and approval.
        type LogLine<'a> = (&'a str, &'a str, &'a str);
        let cases: &[(&str, &[LogLine], Ending)] = &[
            ("an unanswered wait", &[ask], Ending::NeedsYou),
            (
                "approval alone is not execution",
                &[ask, ("click delete draft", "will run", "approved by you")],
                Ending::NeedsYou,
            ),
            (
                "a bare approval is not execution",
                &[("click delete draft", "will run", "approved by you")],
                Ending::NeedsYou,
            ),
            (
                "approved then skipped",
                &[
                    ask,
                    ("click delete draft", "will run", "approved by you"),
                    (
                        "click delete draft",
                        "skipped by you in preview, nothing was run",
                        "not needed",
                    ),
                ],
                Ending::Stopped,
            ),
            (
                "approved and done",
                &[
                    ask,
                    ("click delete draft", "will run", "approved by you"),
                    ("click delete draft", "done", "approved by you"),
                ],
                Ending::Done,
            ),
            (
                "a declined wait",
                &[
                    ask,
                    (
                        "click delete draft",
                        "canceled, nothing was run",
                        "declined by you",
                    ),
                ],
                Ending::Stopped,
            ),
            ("a note after a wait", &[ask, note], Ending::NeedsYou),
            (
                "a failure after a wait",
                &[
                    ask,
                    ("click delete draft", "could not act", "approved by you"),
                ],
                Ending::Failed,
            ),
            (
                "a stop after a wait",
                &[ask, ("-", "stopped by you", "-")],
                Ending::Stopped,
            ),
            (
                "a failure survives a note",
                &[("click Save", "could not act", "not needed"), note],
                Ending::Failed,
            ),
            (
                "a stop survives a done step",
                &[
                    ("click Save", "done", "not needed"),
                    ("-", "stopped by you", "-"),
                ],
                Ending::Stopped,
            ),
        ];
        for (name, lines, ending) in cases {
            assert_eq!(request(lines).ending(), *ending, "{name}");
        }
    }

    #[test]
    fn the_row_time_is_the_files_own_time_in_utc() {
        let text = format!(
            "{}\n",
            masked("2026-12-19T19:09:12Z", "click Save", "done", "not needed")
        );
        assert_eq!(requests(&text)[0].time(), "19:09:12 UTC");
    }

    #[test]
    fn the_settings_section_rows_are_the_trays_own() {
        // The brief's order, with the preview's titles.
        assert_eq!(
            Row::ALL.map(Row::title),
            [
                "Preview first",
                "Drive mode",
                "Hands-free mic",
                "Speak replies",
                "Live",
                "Notes for the planner",
                "Shortcut",
            ]
        );
        // Each switch sends the tray menu's own command.
        assert_eq!(
            Toggle::ALL.map(Toggle::command),
            [
                Command::PreviewFirst,
                Command::DriveMode,
                Command::HandsFreeMic,
                Command::SpeakReplies,
                Command::Live,
            ]
        );
        // Notes is a link to the tray's own item; the shortcut is read-only.
        assert_eq!(Row::Notes.command(), Some(Command::Notes));
        assert_eq!(Row::Shortcut.command(), None);
        assert_eq!(SHORTCUT, ["Ctrl", "Alt", "Space"]);
        assert_eq!(Row::Shortcut.detail(), "Tap to type, hold to talk.");
        // Every row has its words, and a switch row's detail is not empty.
        for row in Row::ALL {
            assert!(!row.title().is_empty(), "{row:?}");
            assert!(!row.detail().is_empty(), "{row:?}");
        }
    }

    #[test]
    fn a_settings_value_survives_the_push_and_matches_the_menu() {
        // Each switch is its own value: setting one never moves another.
        let mut options = Options::default();
        for toggle in Toggle::ALL {
            assert!(!options.get(toggle), "{toggle:?} starts off");
            options.set(toggle, true);
            assert!(options.get(toggle), "{toggle:?} is on");
            for other in Toggle::ALL {
                assert_eq!(
                    options.get(other),
                    other == toggle,
                    "{toggle:?} set, {other:?} read"
                );
            }
            options.set(toggle, false);
        }
    }

    fn content() -> Rect {
        Rect {
            left: 0,
            top: 0,
            right: 800,
            bottom: 400,
        }
    }

    fn one_request(stamp: &str, instruction: &str) -> Request {
        requests(&format!(
            "{}\n",
            masked(stamp, instruction, "done", "not needed")
        ))
        .remove(0)
    }

    fn center(rect: Rect) -> (i32, i32) {
        ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2)
    }

    fn many(count: usize) -> Vec<Request> {
        (0..count)
            .map(|index| {
                one_request(
                    &format!("2026-12-19T19:{:02}:12Z", index % 60),
                    &format!("click button {index}"),
                )
            })
            .collect()
    }

    #[test]
    fn the_log_layout_stays_inside_the_page_and_scrolls() {
        let requests = many(40);
        let layout = log_layout(
            content(),
            96,
            &requests,
            &Filter::default(),
            None,
            Scroll::default(),
        );
        assert!(!layout.rows.is_empty());
        assert!(
            layout.rows.len() < requests.len(),
            "the rest need scrolling"
        );
        for row in &layout.rows {
            assert!(row.head.left >= layout.list.left && row.head.right <= layout.list.right);
            assert!(row.head.bottom > layout.list.top && row.head.top < layout.list.bottom);
        }
        assert!(
            layout.list.top > layout.filters[0].1.bottom,
            "below the chips"
        );
        assert!(
            layout.search.bottom <= layout.list.top,
            "search above the list"
        );
        // The actions sit on the search's row, never over it.
        assert!(layout.search.right <= layout.open.left);
        assert!(layout.open.right <= layout.clear.left);
        // Scrolled to the end, the last row is reached and nothing overshoots.
        let end = log_layout(
            content(),
            96,
            &requests,
            &Filter::default(),
            None,
            Scroll {
                offset: i32::MAX,
                rest: 0,
            },
        );
        assert_eq!(end.scroll, (end.content_height - end.list.height()).max(0));
        assert_eq!(end.rows.last().unwrap().request, 0, "the oldest is last");
        // A wheel notch moves down and up, and stops at the top.
        let mut scroll = Scroll::default();
        assert!(scroll.wheel(-120, 48, end.content_height, end.list.height()));
        assert!(scroll.offset > 0);
        assert!(scroll.wheel(120, 48, end.content_height, end.list.height()));
        assert_eq!(scroll.offset, 0);
    }

    #[test]
    fn the_open_inspector_sits_below_its_row() {
        let requests = many(3);
        let closed = log_layout(
            content(),
            96,
            &requests,
            &Filter::default(),
            None,
            Scroll::default(),
        );
        let open = log_layout(
            content(),
            96,
            &requests,
            &Filter::default(),
            Some(0),
            Scroll::default(),
        );
        let position = open
            .rows
            .iter()
            .position(|row| row.request == 0)
            .expect("the selected request is listed");
        let row = &open.rows[position];
        let body = row.body.as_ref().expect("the selected row is open");
        assert!(body.header.top >= row.head.bottom, "header under the row");
        assert!(body.lines[0].top >= body.header.bottom, "lines under it");
        for pair in body.lines.windows(2) {
            assert!(pair[0].bottom <= pair[1].top);
        }
        assert!(body.note.top >= body.lines.last().unwrap().bottom);
        if let Some(next) = open.rows.get(position + 1) {
            assert!(body.note.bottom <= next.head.top, "before the next row");
        }
        assert!(
            open.content_height > closed.content_height,
            "the inspector adds height"
        );
        assert!(closed.rows.iter().all(|row| row.body.is_none()));
    }

    #[test]
    fn the_settings_layout_rows_fit_and_scroll() {
        let layout = settings_layout(content(), 96, Scroll::default());
        assert_eq!(layout.rows.len(), Row::ALL.len());
        for (row, want) in layout.rows.iter().zip(Row::ALL) {
            assert_eq!(row.row, want);
            assert!(row.rect.left >= content().left && row.rect.right <= content().right);
        }
        for pair in layout.rows.windows(2) {
            assert!(pair[0].rect.bottom <= pair[1].rect.top);
        }
        // Every toggle has its switch inside its row; Notes has its link; the
        // shortcut row has neither (it is read-only).
        for row in &layout.rows {
            match row.row {
                Row::Toggle(_) => {
                    let switch = row.switch.expect("a switch");
                    assert!(switch.top >= row.rect.top && switch.bottom <= row.rect.bottom);
                    assert!(switch.right <= row.rect.right);
                    assert!(row.link.is_none());
                }
                Row::Notes => assert!(row.link.is_some() && row.switch.is_none()),
                Row::Shortcut => assert!(row.link.is_none() && row.switch.is_none()),
            }
        }
        // A short page scrolls to the last row.
        let short = Rect {
            right: 800,
            bottom: 200,
            ..content()
        };
        let scrolled = settings_layout(
            short,
            96,
            Scroll {
                offset: i32::MAX,
                rest: 0,
            },
        );
        assert!(scrolled.content_height > short.height());
        assert_eq!(scrolled.scroll, scrolled.content_height - short.height());
        // Scrolled to the end, the last row ends at the page's bottom.
        assert_eq!(scrolled.rows.last().unwrap().rect.bottom, short.bottom);
    }

    #[test]
    fn clear_log_from_the_section_asks_first_and_keeps_by_default() {
        let requests = many(2);
        let layout = log_layout(
            content(),
            96,
            &requests,
            &Filter::default(),
            None,
            Scroll::default(),
        );
        // The section's Clear is the tray's own Clear command, the one path that
        // asks first (a Yes/No question whose default button is Keep log) and
        // clears only on Yes. Nothing in this model can touch the file itself.
        assert_eq!(
            log_hit(&layout, center(layout.clear).0, center(layout.clear).1),
            Some(LogHit::ClearLog)
        );
        assert_eq!(LogHit::ClearLog.command(), Some(Command::ClearLog));
        // Open is the tray's own item too.
        assert_eq!(
            log_hit(&layout, center(layout.open).0, center(layout.open).1),
            Some(LogHit::OpenLog)
        );
        assert_eq!(LogHit::OpenLog.command(), Some(Command::OpenLog));
    }

    #[test]
    fn a_settings_click_hits_its_switch_and_the_shortcut_hits_nothing() {
        let layout = settings_layout(content(), 96, Scroll::default());
        for row in &layout.rows {
            let (x, y) = center(row.rect);
            let hit = settings_hit(&layout, x, y);
            match row.row {
                Row::Toggle(toggle) => {
                    assert_eq!(hit, Some(SettingsHit::Toggle(toggle)));
                    assert_eq!(hit.unwrap().command(), toggle.command());
                }
                Row::Notes => assert_eq!(hit, Some(SettingsHit::Notes)),
                Row::Shortcut => assert_eq!(hit, None, "read-only"),
            }
        }
        // A row scrolled above the page is not hit there.
        let short = Rect {
            left: 0,
            top: 100,
            right: 800,
            bottom: 300,
        };
        let scrolled = settings_layout(
            short,
            96,
            Scroll {
                offset: i32::MAX,
                rest: 0,
            },
        );
        let first = scrolled.rows[0].rect;
        assert!(
            first.bottom < short.top,
            "precondition: the first row is scrolled away"
        );
        assert_eq!(
            settings_hit(
                &scrolled,
                (first.left + first.right) / 2,
                (first.top + first.bottom) / 2
            ),
            None
        );
        // The filters hit their chips.
        let requests = many(2);
        let layout = log_layout(
            content(),
            96,
            &requests,
            &Filter::default(),
            None,
            Scroll::default(),
        );
        for (ending, rect) in &layout.filters {
            let (x, y) = center(*rect);
            assert_eq!(log_hit(&layout, x, y), Some(LogHit::Filter(*ending)));
        }
        // And a row head opens that request.
        let first = layout.rows[0].request;
        let (x, y) = center(layout.rows[0].head);
        assert_eq!(log_hit(&layout, x, y), Some(LogHit::Row(first)));
    }

    /// A path under the temp folder that no test shares.
    fn scratch(name: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "howl-log-view-{name}-{}-{}.log",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn the_log_rereads_only_when_the_file_changes() {
        let path = scratch("reload");
        std::fs::write(
            &path,
            format!(
                "{}\n",
                masked("2026-12-19T19:09:12Z", "click Save", "done", "not needed")
            ),
        )
        .unwrap();
        let mut state = LogState::new(Some(path.clone()));
        assert!(state.reload(), "the first read");
        assert_eq!(state.requests.len(), 1);
        assert_eq!(state.count(), 1);
        assert!(!state.reload(), "nothing changed, nothing read");
        std::fs::write(
            &path,
            format!(
                "{}\n{}\n",
                masked("2026-12-19T19:09:12Z", "click Save", "done", "not needed"),
                masked("2026-12-19T19:10:12Z", "type hello", "done", "not needed")
            ),
        )
        .unwrap();
        assert!(state.reload(), "a new line");
        assert_eq!(state.requests.len(), 2);
        // A half-written last line is not shown.
        std::fs::write(
            &path,
            format!(
                "{}\n2026-12-19T19:11:00Z | instruction: half",
                masked("2026-12-19T19:09:12Z", "click Save", "done", "not needed")
            ),
        )
        .unwrap();
        assert!(state.reload());
        assert!(
            state
                .requests
                .iter()
                .flat_map(|request| &request.lines)
                .all(|line| !line.text.contains("half")),
            "the half-written line waits for its newline"
        );
        // No path: no log, and no panic.
        let mut none = LogState::new(None);
        assert!(!none.reload());
        assert!(none.requests.is_empty());
        std::fs::remove_file(&path).unwrap();
    }
}
