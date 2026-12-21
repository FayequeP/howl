//! The Howl app window: what the tray wolf opens on a left click. A sidebar of
//! sections, Home's command box and status, and the Models picker, which is the
//! same component the Models window hosts. The run view follows in D3-2.
//!
//! The model and layout here are plain data and arithmetic, so they are tested
//! on every platform; the window itself is in [`ui`].

use crate::models_picker::{Rect, View, scale, wrapped_lines};
use howlpc::overlay::contract::WolfState;

/// The window's size at 96 dpi when it first opens.
pub const WINDOW_WIDTH: i32 = 960;
pub const WINDOW_HEIGHT: i32 = 600;
/// It is never made smaller than this, so the command row stays usable.
pub const MIN_WIDTH: i32 = 720;
pub const MIN_HEIGHT: i32 = 480;
/// The sidebar is this wide at 96 dpi.
pub const SIDEBAR: i32 = 208;
const PAGE_PAD: i32 = 24;
const NAV_PAD: i32 = 8;
const NAV_ROW: i32 = 36;
const NAV_GAP: i32 = 2;
const FOOTER: i32 = 96;
const HEADING: i32 = 28;
const LEAD: i32 = 20;
/// One line of the lead at 96 dpi.
const LEAD_LINE: i32 = 18;
const COMMAND_ROW: i32 = 36;
const RUN_WIDTH: i32 = 84;
const TALK_WIDTH: i32 = 132;
const GAP: i32 = 8;
const HINT: i32 = 20;
const STATUS: i32 = 64;

/// The sidebar's sections, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Home,
    ActivityLog,
    Models,
    Settings,
}

impl Section {
    pub const ALL: [Section; 4] = [
        Section::Home,
        Section::ActivityLog,
        Section::Models,
        Section::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::Home => "Home",
            Section::ActivityLog => "Activity log",
            Section::Models => "Models",
            Section::Settings => "Settings",
        }
    }

    /// The line under the heading: what the section is for.
    pub fn lead(self) -> &'static str {
        match self {
            Section::Home => {
                "Ask Howl to do something in the app in front, or ask about what it shows. It works in the background."
            }
            Section::ActivityLog => {
                "Each run as it was written down on this PC. Typed text and note words are replaced, and Howl's answers are not kept."
            }
            Section::Models => {
                "Pick what plans tasks with several steps. Single commands always use Howl's own rules."
            }
            Section::Settings => "These change how Howl works. Safety questions stay on.",
        }
    }
}

/// The wolf's state as one word, so the status reads without colour.
pub fn word(wolf: WolfState) -> &'static str {
    match wolf {
        WolfState::Idle => "Ready",
        WolfState::Listening => "Listening",
        WolfState::Working | WolfState::Targeting => "Working",
        WolfState::Asking => "Waiting for you",
        WolfState::Done => "Done",
        WolfState::NotConfirmed => "Not confirmed",
        WolfState::Stopped => "Stopped",
        WolfState::Error => "Problem",
    }
}

/// What the tray last showed, as the window shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// One word for the state, from [`word`].
    pub word: &'static str,
    /// The hint in full, as the overlay shows it.
    pub line: String,
    /// A request is running: Esc twice stops it.
    pub running: bool,
    /// The title of the window a typed command acts in.
    pub target: Option<String>,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            word: "Ready",
            line: String::new(),
            running: false,
            target: None,
        }
    }
}

impl Status {
    /// The line under the word: never blank.
    pub fn line(&self) -> &str {
        if self.line.is_empty() {
            "Nothing is running."
        } else {
            &self.line
        }
    }

    /// The window a typed command acts in, in the user's words.
    pub fn target_line(&self) -> String {
        match &self.target {
            Some(title) => format!("Acting in {title}"),
            None => "Acting in no app window. Howl can open one.".to_owned(),
        }
    }

    /// What the stop hint says while a request runs.
    pub fn stop_hint(&self) -> Option<&'static str> {
        self.running.then_some("Esc twice stops it")
    }
}

/// The one model a task will use, as the sidebar footer shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelLine {
    pub name: String,
    /// "Nothing leaves this PC" or "Goes online".
    pub badge: &'static str,
    /// Whether nothing leaves this PC with the model.
    pub private: bool,
}

/// The badge for a model: its own words, wherever it is shown.
pub fn badge(private: bool) -> &'static str {
    if private {
        crate::models_picker::PRIVATE
    } else {
        crate::models_picker::GOES_ONLINE
    }
}

impl ModelLine {
    /// From the picker's in-use line.
    pub fn of(in_use: &crate::models_picker::InUse) -> Self {
        Self {
            name: in_use.name.clone(),
            badge: badge(in_use.private),
            private: in_use.private,
        }
    }
}

/// The sidebar's model line, from the picker's own in-use line: one source of
/// truth, so the window and the picker can never disagree.
#[cfg_attr(not(test), allow(dead_code))]
pub fn model_line(picker: &View) -> ModelLine {
    ModelLine::of(&picker.in_use())
}

fn row(left: i32, top: i32, right: i32, height: i32) -> Rect {
    Rect {
        left,
        top,
        right,
        bottom: top + height,
    }
}

/// Where everything in the window goes, in physical pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub sidebar: Rect,
    /// Each section's row, in order.
    pub nav: Vec<(Section, Rect)>,
    pub footer: Rect,
    pub main: Rect,
    /// The main area inset by its padding.
    pub page: Rect,
    pub heading: Rect,
    pub lead: Rect,
    /// The command box's edit, and the two buttons beside it.
    pub command: Rect,
    pub run: Rect,
    pub talk: Rect,
    pub hints: Rect,
    /// Home's status card.
    pub status: Option<Rect>,
    /// The rest of the page: the picker, a placeholder or the run view.
    pub content: Rect,
}

/// Lay the window out for a client of `width` by `height` at `dpi`.
pub fn layout(width: i32, height: i32, dpi: i32, section: Section) -> Layout {
    let s = |value: i32| scale(dpi, value);
    let sidebar = Rect {
        left: 0,
        top: 0,
        right: s(SIDEBAR).min(width),
        bottom: height,
    };
    let mut nav = Vec::new();
    let mut top = s(NAV_PAD);
    for section in Section::ALL {
        nav.push((
            section,
            row(s(NAV_PAD), top, sidebar.right - s(NAV_PAD), s(NAV_ROW)),
        ));
        top += s(NAV_ROW) + s(NAV_GAP);
    }
    let footer_top = (height - s(FOOTER)).max(top + s(NAV_PAD));
    let footer = Rect {
        left: 0,
        top: footer_top,
        right: sidebar.right,
        bottom: height,
    };
    let main = Rect {
        left: sidebar.right,
        top: 0,
        right: width,
        bottom: height,
    };
    let page = Rect {
        left: main.left + s(PAGE_PAD),
        top: s(PAGE_PAD),
        right: (main.right - s(PAGE_PAD)).max(main.left + s(PAGE_PAD)),
        bottom: (main.bottom - s(PAGE_PAD)).max(main.top + s(PAGE_PAD)),
    };
    let heading = row(page.left, page.top, page.right, s(HEADING));
    // The lead is drawn wrapped, so its room follows from the words it holds:
    // one line, plus a line for each the text needs at this width and DPI.
    let lead_lines = wrapped_lines(dpi, page.width(), section.lead()).max(1);
    let lead = row(
        page.left,
        heading.bottom,
        page.right,
        s(LEAD) + (lead_lines - 1) * s(LEAD_LINE),
    );
    let command_top = lead.bottom + s(12);
    let talk = row(
        (page.right - s(TALK_WIDTH)).max(page.left),
        command_top,
        page.right,
        s(COMMAND_ROW),
    );
    let run = row(
        (talk.left - s(GAP) - s(RUN_WIDTH)).max(page.left),
        command_top,
        (talk.left - s(GAP)).max(page.left),
        s(COMMAND_ROW),
    );
    let command = row(
        page.left,
        command_top,
        (run.left - s(GAP)).max(page.left),
        s(COMMAND_ROW),
    );
    let hints = row(page.left, command.bottom + s(GAP), page.right, s(HINT));
    let (status, content_top) = if section == Section::Home {
        let status = row(page.left, hints.bottom + s(16), page.right, s(STATUS));
        (Some(status), status.bottom + s(16))
    } else {
        (None, lead.bottom + s(12))
    };
    let content = Rect {
        left: page.left,
        top: content_top.min(page.bottom),
        right: page.right,
        bottom: page.bottom,
    };
    Layout {
        sidebar,
        nav,
        footer,
        main,
        page,
        heading,
        lead,
        command,
        run,
        talk,
        hints,
        status,
        content,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use howlpc::llm::{LocalSettings, catalog::CATALOG, install::OnDisk};

    fn downloaded() -> OnDisk {
        OnDisk {
            runtime: true,
            model: true,
        }
    }

    #[test]
    fn the_sidebar_model_line_matches_the_picker() {
        let local_on = View {
            local: LocalSettings {
                enabled: true,
                model: CATALOG[0].name.to_owned(),
            },
            on_disk: vec![downloaded(); CATALOG.len()],
            ..View::default()
        };
        // A model on this PC: its name, and nothing leaves the PC.
        let line = model_line(&local_on);
        assert_eq!(line.name, CATALOG[0].name);
        assert_eq!(line.badge, "Nothing leaves this PC");
        assert!(line.private);
        assert_eq!(line.badge, local_on.privacy(), "the picker's own words");

        // A cloud provider: its model, and it goes online.
        let cloud = View {
            settings: howlpc::brain::models::ModelSettings::OpenAiCompatible {
                base_url: "https://api.openai.com/v1".to_owned(),
                model: "gpt-5-mini".to_owned(),
            },
            ..local_on.clone()
        };
        let line = model_line(&cloud);
        assert_eq!(line.name, "gpt-5-mini");
        assert_eq!(line.badge, "Goes online");
        assert!(!line.private);
        assert_eq!(line.badge, cloud.privacy());

        // Nothing on: the picker says Off, and so does the sidebar.
        let off = View::default();
        assert_eq!(model_line(&off).name, "Off");
        assert_eq!(model_line(&off).badge, "Nothing leaves this PC");

        // An unreadable models.json runs nothing, and the sidebar says the same.
        let broken = View {
            settings_error: true,
            ..local_on
        };
        assert_eq!(model_line(&broken).name, broken.in_use().name);
    }

    #[test]
    fn the_app_layout_scales_with_dpi_and_stays_inside_the_window() {
        for dpi in [96, 120, 144] {
            let (width, height) = (scale(dpi, WINDOW_WIDTH), scale(dpi, WINDOW_HEIGHT));
            for section in Section::ALL {
                let layout = layout(width, height, dpi, section);
                let inside = |rect: Rect| {
                    rect.left >= 0
                        && rect.top >= 0
                        && rect.right <= width
                        && rect.bottom <= height
                        && rect.left <= rect.right
                        && rect.top <= rect.bottom
                };
                for (name, rect) in [
                    ("sidebar", layout.sidebar),
                    ("footer", layout.footer),
                    ("main", layout.main),
                    ("page", layout.page),
                    ("heading", layout.heading),
                    ("lead", layout.lead),
                    ("command", layout.command),
                    ("run", layout.run),
                    ("talk", layout.talk),
                    ("hints", layout.hints),
                    ("content", layout.content),
                ] {
                    assert!(inside(rect), "{name} {rect:?} at {dpi} dpi");
                }
                assert!(layout.nav.iter().all(|(_, rect)| inside(*rect)));
                if let Some(status) = layout.status {
                    assert!(inside(status));
                    assert!(status.top >= layout.hints.bottom);
                }
                // The three controls never overlap and the field keeps room.
                assert!(layout.command.right <= layout.run.left);
                assert!(layout.run.right <= layout.talk.left);
                assert!(layout.command.width() > scale(dpi, 100), "at {dpi} dpi");
                // Rows go down the sidebar in order, above the footer.
                for pair in layout.nav.windows(2) {
                    assert!(pair[0].1.bottom <= pair[1].1.top);
                }
                assert!(layout.nav.last().unwrap().1.bottom <= layout.footer.top);
                assert!(layout.content.top >= layout.lead.bottom);
            }
            // Scaling: the sidebar is its 96-dpi width in this DPI.
            assert_eq!(
                layout(width, height, dpi, Section::Home).sidebar.right,
                scale(dpi, SIDEBAR)
            );
        }
    }

    #[test]
    fn the_activity_privacy_line_shows_in_full_at_each_scale() {
        let lead = Section::ActivityLog.lead();
        for dpi in [96, 120, 144] {
            let window = layout(
                scale(dpi, WINDOW_WIDTH),
                scale(dpi, WINDOW_HEIGHT),
                dpi,
                Section::ActivityLog,
            );
            let width = window.lead.width();
            let lines = wrapped_lines(dpi, width, lead);
            assert!(lines > 1, "one line of {width} px holds it at {dpi} dpi");
            assert!(
                lines * scale(dpi, LEAD_LINE) <= window.lead.height(),
                "{lines} lines do not fit {:?} at {dpi} dpi",
                window.lead
            );
            // Every word is narrower than a line, so wrapping never cuts one.
            let per_line = (width / scale(dpi, 8)).max(1) as usize;
            assert!(
                lead.split_whitespace()
                    .all(|word| word.chars().count() <= per_line),
                "a word is cut at {dpi} dpi"
            );
        }
    }

    #[test]
    fn a_short_window_keeps_the_footer_below_the_rows() {
        // A window shorter than the sidebar wants: rows and footer may not overlap.
        let layout = layout(720, 300, 96, Section::Home);
        assert!(layout.nav.last().unwrap().1.bottom <= layout.footer.top);
        assert_eq!(layout.footer.bottom, 300);
        assert!(layout.content.bottom <= layout.page.bottom);
    }

    #[test]
    fn the_models_page_keeps_the_in_use_line_and_what_is_sent_at_the_minimum_size() {
        for dpi in [96, 120, 144] {
            let window = layout(
                scale(dpi, MIN_WIDTH),
                scale(dpi, MIN_HEIGHT),
                dpi,
                Section::Models,
            );
            let content = window.content;
            let picker = crate::models_picker::layout(
                content.right - content.left,
                content.bottom - content.top,
                dpi,
                &View::default(),
                0,
            );
            assert!(
                picker.in_use.bottom > picker.in_use.top,
                "the in-use line is drawn at {dpi}"
            );
            assert!(
                picker.in_use.bottom <= picker.actions.top,
                "the in-use line stays above the buttons and links at {dpi}"
            );
            assert!(
                picker.actions.bottom <= picker.detail.bottom,
                "the buttons and the links fit at {dpi}"
            );
            assert!(
                picker
                    .fields
                    .iter()
                    .all(|(_, field)| field.bottom <= picker.actions.top),
                "the fields stay above them at {dpi}"
            );
        }
    }

    #[test]
    fn the_status_reads_without_colour_and_the_target_is_in_words() {
        let ready = Status::default();
        assert_eq!(ready.word, "Ready");
        assert_eq!(ready.line(), "Nothing is running.");
        assert_eq!(ready.stop_hint(), None);
        assert_eq!(
            ready.target_line(),
            "Acting in no app window. Howl can open one."
        );
        let running = Status {
            word: word(WolfState::Working),
            line: "Step 2 of 4: Choose 'Save as'".to_owned(),
            running: true,
            target: Some("notes - Notepad".to_owned()),
        };
        assert_eq!(running.word, "Working");
        assert_eq!(running.line(), "Step 2 of 4: Choose 'Save as'");
        assert_eq!(running.stop_hint(), Some("Esc twice stops it"));
        assert_eq!(running.target_line(), "Acting in notes - Notepad");
        // Every wolf state has its own word, and all of them are distinct.
        let words = [
            WolfState::Idle,
            WolfState::Listening,
            WolfState::Working,
            WolfState::Targeting,
            WolfState::Asking,
            WolfState::Done,
            WolfState::NotConfirmed,
            WolfState::Stopped,
            WolfState::Error,
        ]
        .map(word);
        assert_eq!(words[2], words[3], "working and targeting are both working");
        let distinct: std::collections::HashSet<_> = words.iter().collect();
        assert_eq!(distinct.len(), 8, "{words:?}");
    }
}

#[cfg(all(windows, test))]
pub use ui::RUN_ID;
#[cfg(windows)]
pub use ui::{AppWindow, Event, Events};

#[cfg(windows)]
#[allow(unsafe_code)]
mod ui {
    // The sections' window code lives in its own file, included as a child of
    // this module so it sees the window's own state and helpers.
    mod sections {
        include!("app_sections.rs");
    }

    use super::*;
    use crate::{models_picker, models_window, run_view, wolf};
    use std::{cell::RefCell, mem::size_of, rc::Rc};
    use windows::{
        Win32::{
            Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
            Graphics::Gdi::{
                Arc, BeginPaint, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
                CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
                CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH, DeleteDC, DeleteObject,
                DrawTextW, Ellipse, EndPaint, FW_NORMAL, FW_SEMIBOLD, FillRect, GetDC,
                GetMonitorInfoW, GetStockObject, HBRUSH, HDC, HFONT, HGDIOBJ, IntersectClipRect,
                InvalidateRect, LineTo, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
                MoveToEx, NULL_BRUSH, NULL_PEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID,
                ReleaseDC, RestoreDC, RoundRect, SRCCOPY, SaveDC, SelectObject, SetBkMode,
                SetTextColor, TRANSPARENT, WHITE_BRUSH,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                Controls::{DRAWITEMSTRUCT, EM_LIMITTEXT, ODS_FOCUS, ODS_SELECTED, WM_MOUSELEAVE},
                Input::KeyboardAndMouse::{
                    GetFocus, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
                },
                WindowsAndMessaging::{
                    BN_CLICKED, BS_OWNERDRAW, CREATESTRUCTW, CallWindowProcW, CreateWindowExW,
                    DC_HASDEFID, DM_GETDEFID, DefWindowProcW, EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS,
                    ES_AUTOHSCROLL, GA_ROOT, GWLP_USERDATA, GWLP_WNDPROC, GetAncestor,
                    GetClientRect, GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW,
                    ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, IDCANCEL, IDI_APPLICATION, IDOK,
                    IsIconic, IsWindowVisible, KillTimer, LoadCursorW, LoadIconW, MINMAXINFO, MSG,
                    MoveWindow, RegisterClassExW, SM_CXICON, SM_CXSMICON, SW_HIDE, SW_RESTORE,
                    SW_SHOW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
                    SetWindowTextW, ShowWindow, WA_ACTIVE, WA_CLICKACTIVE, WINDOW_EX_STYLE,
                    WINDOW_STYLE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLOREDIT,
                    WM_DRAWITEM, WM_ERASEBKGND, WM_GETFONT, WM_GETMINMAXINFO, WM_KEYDOWN,
                    WM_KILLFOCUS, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE,
                    WM_NCDESTROY, WM_PAINT, WM_PRINT, WM_PRINTCLIENT, WM_SETCURSOR, WM_SETFOCUS,
                    WM_SETICON, WM_SETTEXT, WM_SIZE, WM_TIMER, WNDCLASSEXW, WNDPROC, WS_CAPTION,
                    WS_CHILD, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_TABSTOP,
                    WS_THICKFRAME, WS_VISIBLE,
                },
            },
        },
        core::{PCWSTR, w},
    };

    /// The command box's edit and the two buttons beside it.
    pub const COMMAND_ID: usize = 181;
    pub const RUN_ID: usize = 182;
    pub const TALK_ID: usize = 183;
    /// The Activity page's search box.
    pub const SEARCH_ID: usize = 190;

    const CLASS: PCWSTR = w!("HowlAppWindow");

    const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
        COLORREF(r | (g << 8) | (b << 16))
    }
    // The brand palette (assets/brand/README.md) with the preview's warm neutrals.
    const INK: COLORREF = rgb(0x1F, 0x1E, 0x22);
    const INK_2: COLORREF = rgb(0x55, 0x52, 0x5B);
    const INK_3: COLORREF = rgb(0x6E, 0x6A, 0x75);
    const SURFACE: COLORREF = rgb(0xFF, 0xFF, 0xFF);
    const BG: COLORREF = rgb(0xF7, 0xF5, 0xF2);
    const SUNK: COLORREF = rgb(0xF1, 0xEE, 0xEA);
    const HOVER: COLORREF = rgb(0xED, 0xEA, 0xE6);
    const ACCENT: COLORREF = rgb(0xB4, 0x46, 0x1B);
    const ACCENT_DOWN: COLORREF = rgb(0x96, 0x37, 0x11);
    const SIGNAL: COLORREF = rgb(0xCC, 0x51, 0x20);
    const AMBER: COLORREF = rgb(0xF2, 0xB3, 0x3D);
    const GREEN: COLORREF = rgb(0x2F, 0x8A, 0x57);
    const GREEN_INK: COLORREF = rgb(0x1E, 0x6A, 0x41);
    const AMBER_INK: COLORREF = rgb(0x7A, 0x52, 0x00);
    const SLATE: COLORREF = rgb(0x77, 0x73, 0x7F);
    const LINE: COLORREF = rgb(0xE4, 0xE2, 0xDF);
    const LINE_2: COLORREF = rgb(0xED, 0xEB, 0xE8);
    const WHITE: COLORREF = rgb(0xFF, 0xFF, 0xFF);

    const CENTER: u32 = 0x01;
    const RIGHT: u32 = 0x02;
    const V_CENTER: u32 = 0x04;
    const WORD_BREAK: u32 = 0x10;
    const SINGLE: u32 = 0x20;
    const NO_PREFIX: u32 = 0x800;
    /// `DT_END_ELLIPSIS`: the text ends in "…" where it was cut. (0x4000 is
    /// `DT_PATH_ELLIPSIS`, which cuts a path in the middle and leaves plain text
    /// clipped mid-letter.)
    const END_ELLIPSIS: u32 = 0x8000;

    /// What the app window tells the tray.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Event {
        /// Run this text as the small command box runs it.
        Run(String),
        /// Start or release push-to-talk.
        Talk,
        /// The user came back to this window: the window that was in front
        /// before it (0 when none is known) is the target now.
        Recapture(isize),
        /// Run the tray menu's own command for this, as its menu item would.
        Command(crate::log_view::Command),
    }

    /// The queue between the app window and the tray, on the one UI thread.
    #[derive(Clone, Default)]
    pub struct Events {
        queue: Rc<RefCell<Vec<Event>>>,
    }

    impl Events {
        /// Everything the window has asked for since the last call, in order.
        pub fn take(&self) -> Vec<Event> {
            std::mem::take(&mut self.queue.borrow_mut())
        }

        fn push(&self, event: Event) {
            self.queue.borrow_mut().push(event);
        }
    }

    /// The app window's handle. The window itself lives in its `GWLP_USERDATA`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct AppWindow {
        window: HWND,
    }

    impl AppWindow {
        /// Make the window, hidden. It is shown only when the user opens it.
        /// `log` is the activity log file the sections read, if there is one, and
        /// `runs` is the run view's one store.
        pub fn create(
            events: Events,
            dpi: i32,
            log: Option<std::path::PathBuf>,
            runs: std::sync::Arc<run_view::Runs>,
        ) -> Option<Self> {
            unsafe {
                let instance: HINSTANCE = GetModuleHandleW(None).ok()?.into();
                // The wolf, as the tray icon has it, in both caption sizes.
                let icon = |size: i32| {
                    wolf::load_icon(wolf::tray_icon_name(wolf::light_taskbar()), size)
                        .or_else(|| LoadIconW(None, IDI_APPLICATION).ok())
                        .unwrap_or_default()
                };
                let big = icon(GetSystemMetrics(SM_CXICON));
                let small = icon(GetSystemMetrics(SM_CXSMICON));
                let class = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    hIcon: big,
                    hIconSm: small,
                    hCursor: LoadCursorW(None, IDC_ARROW).ok()?,
                    hbrBackground: HBRUSH(GetStockObject(NULL_BRUSH).0),
                    lpszClassName: CLASS,
                    ..Default::default()
                };
                let _ = RegisterClassExW(&class);
                let mut app = App::new(dpi, runs)?;
                app.sections.log = crate::log_view::LogState::new(log);
                let state = Box::new(State {
                    events,
                    app: RefCell::new(app),
                });
                let pointer = Box::into_raw(state);
                let style = WINDOW_STYLE(
                    WS_CAPTION.0
                        | WS_SYSMENU.0
                        | WS_MINIMIZEBOX.0
                        | WS_MAXIMIZEBOX.0
                        | WS_THICKFRAME.0,
                );
                let mut frame = RECT {
                    right: scale(dpi, WINDOW_WIDTH),
                    bottom: scale(dpi, WINDOW_HEIGHT),
                    ..Default::default()
                };
                // A standard top-level window: a caption with the icon, a taskbar
                // button and an Alt+Tab entry.
                let ex = WINDOW_EX_STYLE(0);
                let _ = windows::Win32::UI::WindowsAndMessaging::AdjustWindowRectEx(
                    &mut frame, style, false, ex,
                );
                let (mut width, mut height) = (frame.right - frame.left, frame.bottom - frame.top);
                let mut work = RECT::default();
                let placed = windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
                    windows::Win32::UI::WindowsAndMessaging::SPI_GETWORKAREA,
                    0,
                    Some((&mut work as *mut RECT).cast()),
                    windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
                .is_ok();
                let (x, y) = if placed {
                    // Never larger than the work area it opens in.
                    width = width.min(work.right - work.left);
                    height = height.min(work.bottom - work.top);
                    models_window::place(
                        [work.left, work.top, work.right, work.bottom],
                        width,
                        height,
                    )
                } else {
                    (0, 0)
                };
                match CreateWindowExW(
                    ex,
                    CLASS,
                    w!("Howl"),
                    style,
                    x,
                    y,
                    width,
                    height,
                    None,
                    None,
                    Some(instance),
                    Some(pointer as *mut _),
                ) {
                    Ok(window) => {
                        // The caption's icons on the window too: WM_GETICON and the
                        // taskbar read them from here, not from the class.
                        for (which, icon) in [(ICON_BIG, big), (ICON_SMALL, small)] {
                            SendMessageW(
                                window,
                                WM_SETICON,
                                Some(WPARAM(which as usize)),
                                Some(LPARAM(icon.0 as isize)),
                            );
                        }
                        Some(AppWindow { window })
                    }
                    Err(_) => {
                        drop(Box::from_raw(pointer));
                        None
                    }
                }
            }
        }

        pub fn hwnd(self) -> HWND {
            self.window
        }

        /// Show and bring to the front. Only the user's own click calls this.
        pub fn open(self) {
            unsafe {
                let show = if IsIconic(self.window).as_bool() {
                    SW_RESTORE
                } else {
                    SW_SHOW
                };
                let _ = ShowWindow(self.window, show);
                let _ = SetForegroundWindow(self.window);
                if let Some(app) = app_of(self.window)
                    && let Ok(mut app) = app.try_borrow_mut()
                {
                    app.opened();
                    app.focus_section();
                }
            }
        }

        /// Show the Home page, where the runs are: Details asks for one.
        pub fn show_home(self) {
            if let Some(app) = app_of(self.window)
                && let Ok(mut app) = app.try_borrow_mut()
            {
                app.set_section(Section::Home);
            }
        }

        /// Hide it. Everything it holds is kept for the next open.
        pub fn hide(self) {
            unsafe {
                let _ = ShowWindow(self.window, SW_HIDE);
            }
        }

        #[cfg_attr(not(test), allow(dead_code))]
        pub fn is_visible(self) -> bool {
            unsafe { IsWindowVisible(self.window).as_bool() }
        }

        /// What the tray last showed. Only repaints: never brings the window forward.
        pub fn set_status(self, status: Status) {
            if let Some(app) = app_of(self.window)
                && let Ok(mut app) = app.try_borrow_mut()
            {
                if app.status == status {
                    return;
                }
                app.status = status;
                unsafe {
                    let _ = InvalidateRect(Some(self.window), None, false);
                }
            }
        }

        /// Repaint the run view if a run changed or another second passed. Only
        /// repaints: it never brings the window forward.
        pub fn note_runs(self) {
            let panel = app_of(self.window)
                .and_then(|app| app.try_borrow().ok())
                .and_then(|app| app.run_view);
            if let Some(panel) = panel {
                panel.refresh();
            }
        }

        /// Which section is shown.
        #[cfg(test)]
        pub fn section(self) -> Option<Section> {
            app_of(self.window).and_then(|app| app.try_borrow().ok().map(|app| app.section))
        }

        /// What the window shows, for a test or the render harness.
        #[cfg_attr(not(test), allow(dead_code))]
        pub fn status(self) -> Option<Status> {
            app_of(self.window).and_then(|app| app.try_borrow().ok().map(|app| app.status.clone()))
        }

        /// The Home page's run view, for tests.
        #[cfg(test)]
        pub fn run_view(self) -> Option<run_view::Panel> {
            app_of(self.window)
                .and_then(|app| app.try_borrow().ok())
                .and_then(|app| app.run_view)
        }

        /// The embedded picker, for tests.
        #[cfg(test)]
        pub fn picker(self) -> HWND {
            app_of(self.window)
                .and_then(|app| app.try_borrow().ok().map(|app| app.picker))
                .unwrap_or_default()
        }

        /// What the Settings switches show, pushed from the tray.
        pub fn set_options(self, options: crate::log_view::Options) {
            if let Some(app) = app_of(self.window)
                && let Ok(mut app) = app.try_borrow_mut()
                && app.sections.options != options
            {
                app.sections.options = options;
                unsafe {
                    let _ = InvalidateRect(Some(self.window), None, false);
                }
            }
        }

        /// The switches as the section shows them, for tests.
        #[cfg(test)]
        pub fn options(self) -> Option<crate::log_view::Options> {
            app_of(self.window)
                .and_then(|app| app.try_borrow().ok().map(|app| app.sections.options))
        }

        /// The Activity page's search box, for tests.
        #[cfg(test)]
        pub fn search(self) -> HWND {
            app_of(self.window)
                .and_then(|app| app.try_borrow().ok().map(|app| app.search))
                .unwrap_or_default()
        }

        /// The command box's edit, for tests.
        #[cfg(test)]
        pub fn command(self) -> HWND {
            app_of(self.window)
                .and_then(|app| app.try_borrow().ok().map(|app| app.command))
                .unwrap_or_default()
        }

        /// Tab, Enter and the picker's keys, before the window's own handling.
        pub fn dialog_message(self, msg: &MSG) -> bool {
            let (search, picker) = app_of(self.window)
                .and_then(|app| {
                    app.try_borrow()
                        .ok()
                        .map(|app| (app.search_key(msg), app.picker))
                })
                .unwrap_or_default();
            if search {
                return true;
            }
            !picker.is_invalid() && models_picker::dialog_message(picker, msg)
        }
    }

    struct Fonts {
        heading: HFONT,
        strong: HFONT,
        body: HFONT,
        small: HFONT,
        tiny: HFONT,
        button: HFONT,
        mono: HFONT,
    }

    impl Drop for Fonts {
        fn drop(&mut self) {
            unsafe {
                for font in [
                    self.heading,
                    self.strong,
                    self.body,
                    self.small,
                    self.tiny,
                    self.button,
                    self.mono,
                ] {
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
            }
        }
    }

    fn font(dpi: i32, size: i32, weight: i32, face: PCWSTR) -> HFONT {
        unsafe {
            CreateFontW(
                -scale(dpi, size),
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
        }
    }

    struct App {
        window: HWND,
        dpi: i32,
        fonts: Fonts,
        section: Section,
        status: Status,
        command: HWND,
        run: HWND,
        talk: HWND,
        picker: HWND,
        /// The Home page's run view, its own child window.
        run_view: Option<run_view::Panel>,
        /// The runs it shows.
        runs: std::sync::Arc<run_view::Runs>,
        /// The Activity page's search box, hidden in the other sections.
        search: HWND,
        /// What the Activity log and Settings sections remember between paints.
        sections: crate::log_view::Sections,
        hover: Option<Section>,
        leaving: bool,
    }

    impl App {
        fn new(dpi: i32, runs: std::sync::Arc<run_view::Runs>) -> Option<Self> {
            Some(Self {
                window: HWND::default(),
                dpi,
                fonts: Fonts {
                    heading: font(dpi, 20, FW_SEMIBOLD.0 as i32, w!("Segoe UI")),
                    strong: font(dpi, 14, FW_SEMIBOLD.0 as i32, w!("Segoe UI")),
                    body: font(dpi, 14, FW_NORMAL.0 as i32, w!("Segoe UI")),
                    small: font(dpi, 13, FW_NORMAL.0 as i32, w!("Segoe UI")),
                    tiny: font(dpi, 12, FW_NORMAL.0 as i32, w!("Segoe UI")),
                    button: font(dpi, 14, FW_SEMIBOLD.0 as i32, w!("Segoe UI")),
                    mono: font(dpi, 12, FW_NORMAL.0 as i32, w!("Consolas")),
                },
                section: Section::Home,
                status: Status::default(),
                command: HWND::default(),
                run: HWND::default(),
                talk: HWND::default(),
                picker: HWND::default(),
                run_view: None,
                runs,
                search: HWND::default(),
                sections: crate::log_view::Sections::default(),
                hover: None,
                leaving: false,
            })
        }

        fn layout(&self) -> Layout {
            let mut client = RECT::default();
            let _ = unsafe { GetClientRect(self.window, &mut client) };
            layout(client.right, client.bottom, self.dpi, self.section)
        }

        fn set_section(&mut self, section: Section) {
            if self.section == section {
                return;
            }
            self.section = section;
            self.layout_children();
            self.section_changed();
            self.focus_section();
            unsafe {
                let _ = InvalidateRect(Some(self.window), None, true);
            }
        }

        fn layout_children(&self) {
            let layout = self.layout();
            let s = |value: i32| scale(self.dpi, value);
            unsafe {
                MoveWindow(
                    self.command,
                    layout.command.left + s(8),
                    layout.command.top + s(7),
                    (layout.command.width() - s(16)).max(0),
                    s(22),
                    true,
                )
                .ok();
                MoveWindow(
                    self.run,
                    layout.run.left,
                    layout.run.top,
                    layout.run.width(),
                    layout.run.height(),
                    true,
                )
                .ok();
                MoveWindow(
                    self.talk,
                    layout.talk.left,
                    layout.talk.top,
                    layout.talk.width(),
                    layout.talk.height(),
                    true,
                )
                .ok();
                if let Some(panel) = self.run_view {
                    let shown = self.section == Section::Home;
                    panel.show(shown);
                    if shown {
                        panel.place(layout.content);
                    }
                }
                // The command row belongs to Home: in the other sections the page's
                // own content starts where it would be, so it is hidden, not covered.
                let home = self.section == Section::Home;
                for control in [self.command, self.run, self.talk] {
                    let _ = ShowWindow(control, if home { SW_SHOW } else { SW_HIDE });
                }
                self.layout_sections();
                if !self.picker.is_invalid() {
                    let shown = self.section == Section::Models;
                    let _ = ShowWindow(self.picker, if shown { SW_SHOW } else { SW_HIDE });
                    if shown {
                        MoveWindow(
                            self.picker,
                            layout.content.left,
                            layout.content.top,
                            layout.content.width(),
                            layout.content.height(),
                            true,
                        )
                        .ok();
                    }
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
            self.paint_sidebar(hdc);
            self.paint_page(hdc);
        }

        fn paint_sidebar(&self, hdc: HDC) {
            let layout = self.layout();
            let s = |value: i32| scale(self.dpi, value);
            fill(hdc, layout.sidebar, BG);
            fill(
                hdc,
                Rect {
                    left: layout.sidebar.right - 1,
                    top: 0,
                    right: layout.sidebar.right,
                    bottom: layout.sidebar.bottom,
                },
                LINE_2,
            );
            for (section, rect) in &layout.nav {
                let selected = *section == self.section;
                if selected {
                    round_fill(hdc, *rect, SURFACE, s(4));
                    frame(hdc, *rect, LINE_2, s(4));
                    round_fill(
                        hdc,
                        Rect {
                            left: rect.left,
                            top: rect.top + s(10),
                            right: rect.left + s(3),
                            bottom: rect.bottom - s(10),
                        },
                        ACCENT,
                        s(2),
                    );
                } else if self.hover == Some(*section) {
                    round_fill(hdc, *rect, HOVER, s(4));
                }
                let color = if selected { INK } else { INK_2 };
                let icon = Rect {
                    left: rect.left + s(12),
                    top: rect.top + s(10),
                    right: rect.left + s(28),
                    bottom: rect.top + s(26),
                };
                self.paint_icon(hdc, *section, icon, color);
                let counted = *section == Section::ActivityLog;
                draw(
                    hdc,
                    if selected {
                        self.fonts.strong
                    } else {
                        self.fonts.body
                    },
                    color,
                    Rect {
                        left: rect.left + s(36),
                        right: rect.right - if counted { s(36) } else { s(8) },
                        ..*rect
                    },
                    section.title(),
                    SINGLE | V_CENTER | END_ELLIPSIS,
                );
                if counted && !self.sections.log.requests.is_empty() {
                    draw(
                        hdc,
                        self.fonts.small,
                        INK_3,
                        Rect {
                            left: rect.right - s(36),
                            right: rect.right - s(10),
                            ..*rect
                        },
                        &self.sections.log.count().to_string(),
                        SINGLE | V_CENTER | RIGHT,
                    );
                }
            }
            self.paint_footer(hdc, layout.footer);
        }

        fn paint_footer(&self, hdc: HDC, footer: Rect) {
            let s = |value: i32| scale(self.dpi, value);
            fill(
                hdc,
                Rect {
                    left: footer.left,
                    top: footer.top,
                    right: footer.right,
                    bottom: footer.top + 1,
                },
                LINE_2,
            );
            let line = ModelLine::of(&models_window::in_use_now());
            let left = footer.left + s(16);
            let right = footer.right - s(12);
            let mut top = footer.top + s(10);
            draw(
                hdc,
                self.fonts.small,
                INK_2,
                row(left, top, right, s(16)),
                "Model in use",
                SINGLE,
            );
            top += s(17);
            draw(
                hdc,
                self.fonts.strong,
                INK,
                row(left, top, right, s(18)),
                &line.name,
                SINGLE | END_ELLIPSIS,
            );
            top += s(20);
            self.paint_badge(hdc, row(left, top, right, s(16)), &line);
        }

        /// The lock or cloud and its words, as the picker's in-use line has them.
        fn paint_badge(&self, hdc: HDC, rect: Rect, line: &ModelLine) {
            let s = |value: i32| scale(self.dpi, value);
            let private = line.private;
            let color = if private { GREEN_INK } else { AMBER_INK };
            let icon = Rect {
                left: rect.left,
                top: rect.top + s(2),
                right: rect.left + s(13),
                bottom: rect.top + s(15),
            };
            unsafe {
                let pen = CreatePen(PS_SOLID, s(1).max(1), color);
                let old = SelectObject(hdc, HGDIOBJ(pen.0));
                let empty = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                if private {
                    let _ = RoundRect(
                        hdc,
                        icon.left + s(3),
                        icon.top + s(6),
                        icon.right - s(3),
                        icon.bottom,
                        s(2),
                        s(2),
                    );
                    let _ = Arc(
                        hdc,
                        icon.left + s(4),
                        icon.top + s(1),
                        icon.right - s(4),
                        icon.top + s(9),
                        icon.right - s(4),
                        icon.top + s(5),
                        icon.left + s(4),
                        icon.top + s(5),
                    );
                } else {
                    let _ = RoundRect(
                        hdc,
                        icon.left,
                        icon.top + s(7),
                        icon.right,
                        icon.bottom,
                        s(4),
                        s(4),
                    );
                    let _ = Ellipse(
                        hdc,
                        icon.left + s(3),
                        icon.top + s(1),
                        icon.left + s(11),
                        icon.top + s(9),
                    );
                }
                SelectObject(hdc, empty);
                SelectObject(hdc, old);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
            draw(
                hdc,
                self.fonts.small,
                color,
                Rect {
                    left: rect.left + s(17),
                    ..rect
                },
                line.badge,
                SINGLE | V_CENTER,
            );
        }

        /// The section's icon in outline: a house, log lines, a chip, sliders.
        fn paint_icon(&self, hdc: HDC, section: Section, rect: Rect, color: COLORREF) {
            let s = |value: i32| scale(self.dpi, value);
            let (left, top) = (rect.left, rect.top);
            let at = |x: i32, y: i32| (left + s(x), top + s(y));
            unsafe {
                let pen = CreatePen(PS_SOLID, s(1).max(1), color);
                let old = SelectObject(hdc, HGDIOBJ(pen.0));
                let empty = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                match section {
                    Section::Home => {
                        let (x, y) = at(2, 7);
                        let (x2, y2) = at(14, 7);
                        let _ = MoveToEx(hdc, x, y, None);
                        let (mx, my) = at(8, 2);
                        let _ = LineTo(hdc, mx, my);
                        let _ = LineTo(hdc, x2, y2);
                        let (wl, wt) = at(4, 7);
                        let (wr, wb) = at(12, 14);
                        let _ = MoveToEx(hdc, wl, wt, None);
                        let _ = LineTo(hdc, wl, wb);
                        let _ = LineTo(hdc, wr, wb);
                        let _ = LineTo(hdc, wr, wt);
                        let (dl, dt) = at(7, 10);
                        let (dr, db) = at(9, 14);
                        let _ = MoveToEx(hdc, dl, dt, None);
                        let _ = LineTo(hdc, dr, dt);
                        let _ = LineTo(hdc, dr, db);
                    }
                    Section::ActivityLog => {
                        for row in [4, 8, 12] {
                            let (x, y) = at(5, row);
                            let (x2, _) = at(14, row);
                            let _ = MoveToEx(hdc, x, y, None);
                            let _ = LineTo(hdc, x2, y);
                            let (dx, dy) = at(2, row);
                            let _ = Ellipse(hdc, dx, dy - s(1), dx + s(1), dy);
                        }
                    }
                    Section::Models => {
                        let (x, y) = at(3, 3);
                        let (x2, y2) = at(13, 13);
                        let _ = RoundRect(hdc, x, y, x2, y2, s(2), s(2));
                        let (ix, iy) = at(6, 6);
                        let (ix2, iy2) = at(10, 10);
                        let _ = RoundRect(hdc, ix, iy, ix2, iy2, s(1), s(1));
                        for (a, b, c, d) in [
                            (7, 0, 7, 3),
                            (9, 0, 9, 3),
                            (7, 13, 7, 16),
                            (9, 13, 9, 16),
                            (0, 7, 3, 7),
                            (0, 9, 3, 9),
                            (13, 7, 16, 7),
                            (13, 9, 16, 9),
                        ] {
                            let (p, q) = at(a, b);
                            let (p2, q2) = at(c, d);
                            let _ = MoveToEx(hdc, p, q, None);
                            let _ = LineTo(hdc, p2, q2);
                        }
                    }
                    Section::Settings => {
                        for (row, knob) in [(5, 10), (9, 5), (13, 12)] {
                            let (x, y) = at(2, row);
                            let (x2, _) = at(14, row);
                            let _ = MoveToEx(hdc, x, y, None);
                            let _ = LineTo(hdc, x2, y);
                            let (kx, ky) = at(knob, row - 2);
                            let _ = Ellipse(hdc, kx, ky, kx + s(4), ky + s(4));
                        }
                    }
                }
                SelectObject(hdc, empty);
                SelectObject(hdc, old);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
        }

        fn paint_page(&self, hdc: HDC) {
            let layout = self.layout();
            let s = |value: i32| scale(self.dpi, value);
            draw(
                hdc,
                self.fonts.heading,
                INK,
                layout.heading,
                self.section.title(),
                SINGLE | V_CENTER,
            );
            draw(
                hdc,
                self.fonts.body,
                INK_2,
                layout.lead,
                self.section.lead(),
                WORD_BREAK,
            );
            match self.section {
                Section::ActivityLog => self.paint_activity(hdc),
                Section::Settings => self.paint_settings(hdc),
                Section::Home => {
                    let focused = unsafe { GetFocus() } == self.command;
                    let edge = if focused { ACCENT } else { INK_3 };
                    frame(hdc, layout.command, edge, s(4));
                    fill(
                        hdc,
                        Rect {
                            left: layout.command.left,
                            top: layout.command.bottom - s(2),
                            right: layout.command.right,
                            bottom: layout.command.bottom,
                        },
                        edge,
                    );
                    let hints = format!(
                        "{} · Ctrl+Alt+Space: tap to type, hold to talk",
                        self.status.target_line()
                    );
                    draw(
                        hdc,
                        self.fonts.small,
                        INK_2,
                        layout.hints,
                        &hints,
                        SINGLE | END_ELLIPSIS,
                    );
                    if let Some(status) = layout.status {
                        self.paint_status(hdc, status);
                    }
                }
                Section::Models => {}
            }
        }

        fn paint_status(&self, hdc: HDC, rect: Rect) {
            let s = |value: i32| scale(self.dpi, value);
            round_fill(hdc, rect, SUNK, s(8));
            let circle = Rect {
                left: rect.left + s(12),
                top: rect.top + s(12),
                right: rect.left + s(36),
                bottom: rect.top + s(36),
            };
            let color = match self.status.word {
                "Done" => GREEN,
                "Working" | "Listening" => SIGNAL,
                "Waiting for you" | "Not confirmed" => AMBER,
                "Stopped" | "Problem" => INK,
                _ => SLATE,
            };
            unsafe {
                let brush = CreateSolidBrush(color);
                let old = SelectObject(hdc, HGDIOBJ(brush.0));
                let pen = SelectObject(hdc, GetStockObject(NULL_PEN));
                let _ = Ellipse(hdc, circle.left, circle.top, circle.right, circle.bottom);
                SelectObject(hdc, pen);
                SelectObject(hdc, old);
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
            let glyph = match self.status.word {
                "Done" => "✓",
                "Working" => "▶",
                "Listening" => "●",
                "Waiting for you" => "?",
                "Not confirmed" => "!",
                "Stopped" => "■",
                "Problem" => "!",
                _ => "○",
            };
            draw(
                hdc,
                self.fonts.tiny,
                if matches!(self.status.word, "Waiting for you" | "Not confirmed") {
                    INK
                } else {
                    WHITE
                },
                circle,
                glyph,
                SINGLE | V_CENTER | CENTER,
            );
            let left = circle.right + s(12);
            draw(
                hdc,
                self.fonts.strong,
                INK,
                row(left, rect.top + s(10), rect.right - s(12), s(20)),
                self.status.word,
                SINGLE | V_CENTER,
            );
            draw(
                hdc,
                self.fonts.small,
                INK_2,
                row(left, rect.top + s(32), rect.right - s(12), s(20)),
                self.status.line(),
                SINGLE | END_ELLIPSIS,
            );
            if let Some(hint) = self.status.stop_hint() {
                draw(
                    hdc,
                    self.fonts.small,
                    ACCENT,
                    row(left, rect.top + s(32), rect.right - s(12), s(20)),
                    hint,
                    SINGLE | V_CENTER | RIGHT,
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
            let s = |value: i32| scale(self.dpi, value);
            let hdc = button.hDC;
            let pressed = button.itemState.0 & ODS_SELECTED.0 != 0;
            let focus = button.itemState.0 & ODS_FOCUS.0 != 0;
            match button.CtlID as usize {
                RUN_ID => {
                    round_fill(hdc, rect, if pressed { ACCENT_DOWN } else { ACCENT }, s(4));
                    draw(
                        hdc,
                        self.fonts.button,
                        WHITE,
                        inset(rect, s(8), 0),
                        "Run",
                        SINGLE | V_CENTER | CENTER,
                    );
                }
                TALK_ID => {
                    round_fill(hdc, rect, SURFACE, s(4));
                    frame(hdc, rect, LINE, s(4));
                    draw(
                        hdc,
                        self.fonts.button,
                        INK,
                        inset(rect, s(8), 0),
                        "Push to talk",
                        SINGLE | V_CENTER | CENTER,
                    );
                }
                _ => {}
            }
            if focus {
                focus_ring(hdc, rect, self.dpi);
            }
        }
    }

    struct State {
        events: Events,
        app: RefCell<App>,
    }

    fn app_of<'a>(window: HWND) -> Option<&'a RefCell<App>> {
        let pointer = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
        unsafe { pointer.as_ref().map(|state| &state.app) }
    }

    fn state_of<'a>(window: HWND) -> Option<&'a State> {
        let pointer = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
        unsafe { pointer.as_ref() }
    }

    fn text(window: HWND) -> String {
        unsafe {
            let mut buffer = vec![
                0u16;
                windows::Win32::UI::WindowsAndMessaging::GetWindowTextLengthW(window).max(0)
                    as usize
                    + 1
            ];
            let len = windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(window, &mut buffer)
                .max(0) as usize;
            String::from_utf16_lossy(&buffer[..len])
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
                WM_NCCREATE => {
                    let create = &*(lparam.0 as *const CREATESTRUCTW);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
                    if let Some(state) = state_of(hwnd)
                        && let Ok(mut app) = state.app.try_borrow_mut()
                    {
                        app.window = hwnd;
                    }
                    return DefWindowProcW(hwnd, message, wparam, lparam);
                }
                WM_CREATE => {
                    if let Some(state) = state_of(hwnd)
                        && let Ok(mut app) = state.app.try_borrow_mut()
                    {
                        let instance = GetModuleHandleW(None).unwrap_or_default().into();
                        app.command = CreateWindowExW(
                            Default::default(),
                            w!("EDIT"),
                            PCWSTR::null(),
                            WS_CHILD
                                | WS_VISIBLE
                                | WS_TABSTOP
                                | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                            0,
                            0,
                            0,
                            0,
                            Some(hwnd),
                            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                                COMMAND_ID as *mut _,
                            )),
                            Some(instance),
                            None,
                        )
                        .unwrap_or_default();
                        SendMessageW(
                            app.command,
                            windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                            Some(WPARAM(app.fonts.body.0 as usize)),
                            Some(LPARAM(1)),
                        );
                        SendMessageW(app.command, EM_LIMITTEXT, Some(WPARAM(512)), None);
                        app.run = create_button(hwnd, instance, RUN_ID, app.fonts.button);
                        app.talk = create_button(hwnd, instance, TALK_ID, app.fonts.button);
                        app.create_sections(hwnd, instance);
                        let layout = app.layout();
                        app.picker =
                            models_window::embed(hwnd, layout.content, app.dpi).unwrap_or_default();
                        app.run_view = run_view::Panel::create(
                            hwnd,
                            layout.content,
                            app.dpi,
                            app.runs.clone(),
                        );
                        app.layout_children();
                    }
                }
                WM_SIZE => {
                    if let Some(state) = state_of(hwnd)
                        && let Ok(app) = state.app.try_borrow()
                    {
                        app.layout_children();
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                }
                WM_GETMINMAXINFO => {
                    if let Some(state) = state_of(hwnd)
                        && let Ok(app) = state.app.try_borrow()
                    {
                        let info = &mut *(lparam.0 as *mut MINMAXINFO);
                        let mut monitor = MONITORINFO {
                            cbSize: size_of::<MONITORINFO>() as u32,
                            ..Default::default()
                        };
                        let mut work = RECT::default();
                        if GetMonitorInfoW(
                            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
                            &mut monitor,
                        )
                        .as_bool()
                        {
                            work = monitor.rcWork;
                        }
                        // The minimum, but never bigger than the screen it opens on.
                        info.ptMinTrackSize.x =
                            scale(app.dpi, MIN_WIDTH).min((work.right - work.left).max(1));
                        info.ptMinTrackSize.y =
                            scale(app.dpi, MIN_HEIGHT).min((work.bottom - work.top).max(1));
                        return LRESULT(0);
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
                    if let Some(app) = app_of(hwnd)
                        && let Ok(app) = app.try_borrow()
                    {
                        app.paint(memory, client);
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
                WM_PRINTCLIENT => {
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    if let Some(app) = app_of(hwnd)
                        && let Ok(app) = app.try_borrow()
                    {
                        app.paint(HDC(wparam.0 as *mut _), client);
                    }
                }
                WM_PRINT => return DefWindowProcW(hwnd, message, wparam, lparam),
                WM_DRAWITEM => {
                    let draw = &*(lparam.0 as *const DRAWITEMSTRUCT);
                    if let Some(app) = app_of(hwnd)
                        && let Ok(app) = app.try_borrow()
                    {
                        app.draw_button(draw);
                    }
                    return LRESULT(1);
                }
                DM_GETDEFID => {
                    // Enter in the box is the Run button's, as in the small box -
                    // but only while Home's command row shows. Elsewhere Enter
                    // gets no default button, so it can run nothing hidden.
                    let home = state_of(hwnd)
                        .and_then(|state| state.app.try_borrow().ok())
                        .is_some_and(|app| app.section == Section::Home);
                    if home {
                        return LRESULT(((DC_HASDEFID as isize) << 16) | RUN_ID as isize);
                    }
                }
                WM_COMMAND => {
                    let id = wparam.0 & 0xffff;
                    let code = (wparam.0 >> 16) as u32;
                    if let Some(state) = state_of(hwnd) {
                        if id == COMMAND_ID && (code == EN_SETFOCUS || code == EN_KILLFOCUS) {
                            let _ = InvalidateRect(Some(hwnd), None, true);
                        } else if id == SEARCH_ID && code == EN_CHANGE {
                            if let Ok(mut app) = state.app.try_borrow_mut() {
                                app.search_changed();
                            }
                        } else if (id == RUN_ID || id == IDOK.0 as usize)
                            && code == BN_CLICKED
                            && state
                                .app
                                .try_borrow()
                                .is_ok_and(|app| app.section == Section::Home)
                        {
                            let text = text_of(state).trim().to_owned();
                            if !text.is_empty() {
                                state.events.push(Event::Run(text));
                            }
                        } else if id == TALK_ID && code == BN_CLICKED {
                            state.events.push(Event::Talk);
                        } else if id == IDCANCEL.0 as usize
                            && let Ok(app) = state.app.try_borrow()
                            && !app.status.running
                        {
                            let _ = ShowWindow(hwnd, SW_HIDE);
                        }
                    }
                }
                WM_KEYDOWN => {
                    if wparam.0 == windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE.0 as usize
                        && let Some(state) = state_of(hwnd)
                        && let Ok(app) = state.app.try_borrow()
                        && !app.status.running
                    {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                }
                WM_CLOSE => {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                WM_ACTIVATE => {
                    let _ = InvalidateRect(Some(hwnd), None, true);
                    let code = (wparam.0 & 0xffff) as u32;
                    if (code == WA_ACTIVE || code == WA_CLICKACTIVE)
                        && let Some(state) = state_of(hwnd)
                    {
                        // Typing after coming back acts in the window the user
                        // left, not in the one from the tray click.
                        state.events.push(Event::Recapture(lparam.0));
                        // The caret goes back where it was, or to the box.
                        if let Ok(app) = state.app.try_borrow() {
                            let focus = GetFocus();
                            let inside = !focus.is_invalid() && GetAncestor(focus, GA_ROOT) == hwnd;
                            if !inside {
                                app.focus_section();
                            }
                        }
                    }
                }
                WM_SETFOCUS | WM_KILLFOCUS => {
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
                WM_MOUSEMOVE => {
                    let (x, y) = point(lparam);
                    if let Some(state) = state_of(hwnd)
                        && let Ok(mut app) = state.app.try_borrow_mut()
                    {
                        let layout = app.layout();
                        let hover = layout
                            .nav
                            .iter()
                            .find(|(_, rect)| rect.contains(x, y))
                            .map(|(section, _)| *section);
                        if app.hover != hover {
                            app.hover = hover;
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        if hover.is_some() && !app.leaving {
                            app.leaving = true;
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
                    if let Some(state) = state_of(hwnd)
                        && let Ok(mut app) = state.app.try_borrow_mut()
                    {
                        app.leaving = false;
                        app.hover = None;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                WM_LBUTTONDOWN => {
                    let (x, y) = point(lparam);
                    if let Some(state) = state_of(hwnd)
                        && let Ok(mut app) = state.app.try_borrow_mut()
                    {
                        let layout = app.layout();
                        let section = layout
                            .nav
                            .iter()
                            .find(|(_, rect)| rect.contains(x, y))
                            .map(|(section, _)| *section);
                        if let Some(section) = section {
                            app.set_section(section);
                        } else if let Some(command) = app.click_sections(x, y) {
                            state.events.push(Event::Command(command));
                        }
                    }
                }
                WM_MOUSEWHEEL => {
                    // The high word of wparam is the wheel's distance.
                    let delta = ((wparam.0 >> 16) & 0xffff) as u16 as i16 as i32;
                    if let Some(state) = state_of(hwnd)
                        && let Ok(mut app) = state.app.try_borrow_mut()
                    {
                        app.wheel_sections(delta);
                    }
                }
                WM_TIMER => {
                    if wparam.0 == sections::TIMER
                        && let Some(state) = state_of(hwnd)
                        && let Ok(mut app) = state.app.try_borrow_mut()
                    {
                        app.tick();
                    }
                }
                WM_SETCURSOR => {
                    let hand = state_of(hwnd)
                        .and_then(|state| {
                            state.app.try_borrow().ok().map(|app| app.hover.is_some())
                        })
                        .unwrap_or(false);
                    let cursor = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW })
                        .unwrap_or_default();
                    windows::Win32::UI::WindowsAndMessaging::SetCursor(Some(cursor));
                    return LRESULT(1);
                }
                WM_CTLCOLOREDIT => {
                    let hdc = HDC(wparam.0 as *mut _);
                    SetTextColor(hdc, INK);
                    SetBkMode(hdc, TRANSPARENT);
                    return LRESULT(GetStockObject(WHITE_BRUSH).0 as isize);
                }
                WM_NCDESTROY => {
                    let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    if pointer != 0 {
                        drop(Box::from_raw(pointer as *mut State));
                    }
                }
                _ => return DefWindowProcW(hwnd, message, wparam, lparam),
            }
            LRESULT(0)
        }
    }

    fn text_of(state: &State) -> String {
        state
            .app
            .try_borrow()
            .ok()
            .map(|app| text(app.command))
            .unwrap_or_default()
    }

    fn create_button(parent: HWND, instance: HINSTANCE, id: usize, font: HFONT) -> HWND {
        unsafe {
            let button = CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                0,
                0,
                0,
                0,
                Some(parent),
                Some(windows::Win32::UI::WindowsAndMessaging::HMENU(id as *mut _)),
                Some(instance),
                None,
            )
            .unwrap_or_default();
            SendMessageW(
                button,
                windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            button
        }
    }

    fn point(lparam: LPARAM) -> (i32, i32) {
        let x = (lparam.0 & 0xffff) as u16 as i16 as i32;
        let y = ((lparam.0 >> 16) & 0xffff) as u16 as i16 as i32;
        (x, y)
    }

    fn row(left: i32, top: i32, right: i32, height: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom: top + height,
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

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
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
        unsafe {
            let brush = CreateSolidBrush(color);
            let old = SelectObject(hdc, HGDIOBJ(brush.0));
            let pen = SelectObject(hdc, GetStockObject(NULL_PEN));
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

    fn frame(hdc: HDC, rect: Rect, color: COLORREF, radius: i32) {
        unsafe {
            let pen = CreatePen(PS_SOLID, 1, color);
            let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
            let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            let _ = RoundRect(
                hdc,
                rect.left,
                rect.top,
                rect.right,
                rect.bottom,
                radius,
                radius,
            );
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
        unsafe {
            let pen = CreatePen(PS_SOLID, 2, ACCENT);
            let old = SelectObject(hdc, HGDIOBJ(pen.0));
            let empty = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            let inset = scale(dpi, 3);
            let _ = RoundRect(
                hdc,
                rect.left + inset,
                rect.top + inset,
                rect.right - inset,
                rect.bottom - inset,
                scale(dpi, 8),
                scale(dpi, 8),
            );
            SelectObject(hdc, empty);
            SelectObject(hdc, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    #[cfg(test)]
    mod ellipsis {
        #[test]
        fn a_label_that_does_not_fit_ends_in_an_ellipsis() {
            // 0x4000 is DT_PATH_ELLIPSIS: it shortens a path and leaves plain
            // text clipped mid-letter, with no "…". The end ellipsis is 0x8000.
            assert_eq!(
                super::END_ELLIPSIS,
                windows::Win32::Graphics::Gdi::DT_END_ELLIPSIS.0
            );
        }
    }
}

#[cfg(all(windows, test))]
#[allow(unsafe_code)]
mod ui_tests {
    use super::ui::{AppWindow, Events};
    use super::*;
    use crate::models_window;
    use std::path::PathBuf;
    use windows::Win32::{
        Foundation::{LPARAM, RECT, WPARAM},
        Graphics::Gdi::{RDW_ALLCHILDREN, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow},
        UI::{
            Input::KeyboardAndMouse::VK_UP,
            WindowsAndMessaging::{
                GetClientRect, SendMessageW, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN,
            },
        },
    };

    /// Dispatch the messages the queue holds, as the tray's loop would.
    pub(super) fn pump() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
        };
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn open(dpi: i32) -> AppWindow {
        open_with_log(dpi, None)
    }

    fn open_with_log(dpi: i32, log: Option<PathBuf>) -> AppWindow {
        let window = AppWindow::create(
            Events::default(),
            dpi,
            log,
            std::sync::Arc::new(crate::run_view::Runs::default()),
        )
        .expect("the app window");
        window.open();
        window
    }

    pub(super) fn client(window: AppWindow) -> (i32, i32) {
        let mut rect = RECT::default();
        let _ = unsafe { GetClientRect(window.hwnd(), &mut rect) };
        (rect.right, rect.bottom)
    }

    /// A click in the middle of `rect`, as the mouse sends it.
    pub(super) fn click(window: AppWindow, rect: Rect) {
        let x = (rect.left + rect.right) / 2;
        let y = (rect.top + rect.bottom) / 2;
        let packed = ((y as isize) << 16) | (x as isize & 0xffff);
        unsafe {
            SendMessageW(
                window.hwnd(),
                WM_LBUTTONDOWN,
                Some(WPARAM(0)),
                Some(LPARAM(packed)),
            );
        }
    }

    fn models_row(window: AppWindow) -> Rect {
        let (width, height) = client(window);
        layout(width, height, 96, Section::Home).nav[2].1
    }

    #[test]
    fn closing_and_reopening_keeps_the_window_state() {
        let window = open(96);
        let status = Status {
            word: "Working",
            line: "Step 2 of 4: Choose 'Save as'".to_owned(),
            running: true,
            target: Some("notes - Notepad".to_owned()),
        };
        window.set_status(status.clone());
        click(window, models_row(window));
        assert_eq!(window.section(), Some(Section::Models));
        let picker = window.picker();
        assert!(!picker.is_invalid(), "the Models page hosts the picker");

        // The close button hides it, and everything stays.
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert!(!window.is_visible(), "closed");
        window.open();
        assert!(window.is_visible(), "opened again");
        assert_eq!(
            window.section(),
            Some(Section::Models),
            "the section stayed"
        );
        assert_eq!(window.status(), Some(status), "the status stayed");
        assert_eq!(
            window.picker(),
            picker,
            "the picker is the same window, not remade"
        );
    }

    #[test]
    fn the_embedded_picker_is_the_models_windows_own() {
        let window = open(96);
        let picker = window.picker();
        assert!(!picker.is_invalid(), "the Models page hosts the picker");
        // A known row, as the Models window's own test starts, so Up always moves.
        models_window::set_picked_now(crate::models_picker::Item::Off);
        crate::models_picker::focus_list(picker);
        let before = models_window::picked_now().expect("the shared models state");
        // The list's own key handling, as a user presses Up in the embedded list.
        unsafe {
            SendMessageW(
                picker,
                WM_KEYDOWN,
                Some(WPARAM(VK_UP.0 as usize)),
                Some(LPARAM(0)),
            );
        }
        let after = models_window::picked_now().expect("the shared models state");
        assert_ne!(
            before, after,
            "the embedded picker changed the one shared state"
        );
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
    }

    #[test]
    fn the_app_windows_command_box_runs_on_enter() {
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::{SetFocus, VK_RETURN},
            WindowsAndMessaging::{IsDialogMessageW, MSG, SetWindowTextW},
        };
        let events = Events::default();
        let window = AppWindow::create(
            events.clone(),
            96,
            None,
            std::sync::Arc::new(crate::run_view::Runs::default()),
        )
        .expect("the app window");
        window.open();
        let edit = window.command();
        let msg = MSG {
            hwnd: edit,
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_RETURN.0 as usize),
            lParam: LPARAM(0),
            ..Default::default()
        };
        // Opening activated the window: those events are not Enter's.
        let _ = events.take();
        let handled = unsafe {
            let _ = SetWindowTextW(edit, windows::core::w!("hello"));
            let _ = SetFocus(Some(edit));
            // The tray's keyboard(): the window's own handling first, then the dialog's.
            window.dialog_message(&msg) || IsDialogMessageW(window.hwnd(), &msg).as_bool()
        };
        pump();
        // Activation also asks for a target recapture; Enter's own event is the Run.
        let runs: Vec<Event> = events
            .take()
            .into_iter()
            .filter(|event| matches!(event, Event::Run(_)))
            .collect();
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert!(handled, "the dialog handles Enter in the box");
        assert_eq!(
            runs,
            vec![Event::Run("hello".into())],
            "Enter runs the command, as Run does"
        );
    }

    #[test]
    fn enter_in_reply_never_submits_a_home_draft() {
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::{GetFocus, SetFocus, VK_RETURN, VK_TAB},
            WindowsAndMessaging::{IsDialogMessageW, MSG, SetWindowTextW},
        };
        let events = Events::default();
        let runs = std::sync::Arc::new(crate::run_view::Runs::default());
        let window =
            AppWindow::create(events.clone(), 96, None, runs.clone()).expect("the app window");
        window.open();
        {
            let now = std::time::Instant::now();
            let mut log = runs.lock();
            log.begin(1, None, std::time::SystemTime::now(), now);
            log.end(
                1,
                crate::run_view::Ending::of(crate::run_view::End::Done, "A full reply."),
                now,
            );
        }
        window.note_runs();
        let reply = window.run_view().expect("the run panel").reply();
        // Opening queued its own events: only what the keys do is checked.
        let _ = events.take();
        let press = |hwnd, key: u16| {
            let msg = MSG {
                hwnd,
                message: WM_KEYDOWN,
                wParam: WPARAM(key as usize),
                ..Default::default()
            };
            unsafe {
                let _ =
                    window.dialog_message(&msg) || IsDialogMessageW(window.hwnd(), &msg).as_bool();
            }
            pump();
        };
        unsafe {
            let _ = SetWindowTextW(window.command(), windows::core::w!("old fixture"));
            let _ = SetFocus(Some(reply));
            assert_eq!(GetFocus(), reply, "the read-only reply has the focus");
        }
        press(reply, VK_RETURN.0);
        let queued = events.take();
        assert!(
            !queued.iter().any(|event| matches!(event, Event::Run(_))),
            "Enter in the reply submitted the Home draft: {queued:?}"
        );
        // Tab still enters and leaves the reply.
        unsafe {
            let _ = SetFocus(Some(window.command()));
        }
        let mut reached = false;
        for _ in 0..8 {
            press(unsafe { GetFocus() }, VK_TAB.0);
            reached |= unsafe { GetFocus() } == reply;
            if reached {
                break;
            }
        }
        assert!(reached, "Tab reaches the reply");
        press(reply, VK_TAB.0);
        assert_ne!(unsafe { GetFocus() }, reply, "Tab leaves the reply");
        // Enter in the command box still runs the draft, once.
        unsafe {
            let _ = SetFocus(Some(window.command()));
        }
        press(unsafe { GetFocus() }, VK_RETURN.0);
        let runs: Vec<Event> = events
            .take()
            .into_iter()
            .filter(|event| matches!(event, Event::Run(_)))
            .collect();
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert_eq!(
            runs,
            vec![Event::Run("old fixture".into())],
            "Enter in the command box runs the draft once"
        );
    }

    #[test]
    fn enter_in_settings_does_not_run_the_hidden_command() {
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::{GetFocus, VK_RETURN},
            WindowsAndMessaging::{IsDialogMessageW, MSG, SetWindowTextW},
        };
        let events = Events::default();
        let window = AppWindow::create(events.clone(), 96, None, std::sync::Arc::default())
            .expect("the app window");
        window.open();
        // A command the user ran earlier stays in the box.
        unsafe {
            let _ = SetWindowTextW(
                window.command(),
                windows::core::w!("delete the old invoices"),
            );
        }
        let (width, height) = client(window);
        click(window, layout(width, height, 96, Section::Home).nav[3].1);
        pump();
        let _ = events.take();
        let enter = MSG {
            hwnd: unsafe { GetFocus() },
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_RETURN.0 as usize),
            lParam: LPARAM(0),
            ..Default::default()
        };
        unsafe {
            let _ =
                window.dialog_message(&enter) || IsDialogMessageW(window.hwnd(), &enter).as_bool();
        }
        pump();
        let runs: Vec<Event> = events
            .take()
            .into_iter()
            .filter(|event| matches!(event, Event::Run(_)))
            .collect();
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert!(
            runs.is_empty(),
            "Enter on Settings ran the hidden command box: {runs:?}"
        );
    }

    #[test]
    fn reopening_on_activity_does_not_focus_the_hidden_command_box() {
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::GetFocus, WindowsAndMessaging::IsWindowVisible,
        };
        let window = open(96);
        let (width, height) = client(window);
        click(window, layout(width, height, 96, Section::Home).nav[1].1);
        pump();
        window.hide();
        pump();
        window.open();
        pump();
        let focus = unsafe { GetFocus() };
        let visible = unsafe { IsWindowVisible(focus) }.as_bool();
        let is_command = focus == window.command();
        let search = window.search();
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert!(
            visible,
            "the caret is in a hidden control (command box: {is_command})"
        );
        assert_eq!(
            focus, search,
            "reopening on Activity puts the caret in the search box"
        );
    }

    #[test]
    fn reopening_a_minimized_app_window_restores_it() {
        use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SW_MINIMIZE, ShowWindow};
        let window = open(96);
        unsafe {
            let _ = ShowWindow(window.hwnd(), SW_MINIMIZE);
        }
        assert!(
            unsafe { IsIconic(window.hwnd()) }.as_bool(),
            "precondition: minimized"
        );
        window.open();
        let iconic = unsafe { IsIconic(window.hwnd()) }.as_bool();
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert!(
            !iconic,
            "a tray click shows the window, not a minimized caption"
        );
    }

    #[test]
    fn the_app_window_has_a_standard_caption_with_the_wolf_icon() {
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, ICON_BIG, ICON_SMALL, WM_GETICON, WS_EX_TOOLWINDOW,
        };
        let window = open(96);
        let ex = unsafe { GetWindowLongPtrW(window.hwnd(), GWL_EXSTYLE) } as u32;
        let icon = |which: u32| {
            unsafe {
                SendMessageW(
                    window.hwnd(),
                    WM_GETICON,
                    Some(WPARAM(which as usize)),
                    None,
                )
            }
            .0
        };
        let small = icon(ICON_SMALL);
        let big = icon(ICON_BIG);
        let title = unsafe {
            let mut buffer = [0u16; 64];
            let len =
                windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(window.hwnd(), &mut buffer);
            String::from_utf16_lossy(&buffer[..len.max(0) as usize])
        };
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert_eq!(ex & WS_EX_TOOLWINDOW.0, 0, "a standard top-level window");
        assert!(small != 0, "the small caption carries the wolf icon");
        assert!(big != 0, "so does the big one");
        assert_eq!(title, "Howl");
    }

    #[test]
    fn the_sidebar_model_line_repaints_when_the_model_changes() {
        use windows::Win32::Graphics::Gdi::{GetUpdateRect, ValidateRect};
        let window = open(96);
        click(window, models_row(window));
        pump();
        let (width, height) = client(window);
        let footer = layout(width, height, 96, Section::Models).footer;
        // What the footer paints: the real in-use line, not a helper's guess.
        let before = models_window::in_use_now();
        unsafe {
            let _ = ValidateRect(Some(window.hwnd()), None);
        }
        models_window::set_picked_now(crate::models_picker::Item::Off);
        let after = models_window::in_use_now();
        let mut update = RECT::default();
        let dirty = unsafe { GetUpdateRect(window.hwnd(), Some(&mut update), false) }.as_bool();
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert_eq!(
            models_window::picked_now(),
            Some(crate::models_picker::Item::Off),
            "the shared state changed"
        );
        assert!(dirty, "the footer repaints ({before:?} -> {after:?})");
        assert!(
            update.top <= footer.top && update.bottom >= footer.bottom,
            "the whole footer is in the repaint: {update:?} vs {footer:?}"
        );
    }

    #[test]
    fn the_app_window_opens_inside_the_work_area_at_150() {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowRect, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
            SystemParametersInfoW,
        };
        let window = open(144);
        let mut work = RECT::default();
        let mut frame = RECT::default();
        unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut work as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .expect("work area");
            let _ = GetWindowRect(window.hwnd(), &mut frame);
            SendMessageW(window.hwnd(), WM_CLOSE, None, None);
        }
        assert!(
            frame.left >= work.left
                && frame.top >= work.top
                && frame.right <= work.right
                && frame.bottom <= work.bottom,
            "window {frame:?} spills out of the work area {work:?}"
        );
    }

    #[test]
    #[ignore = "needs the foreground: the Windows CI job runs it with --ignored"]
    fn tab_reaches_the_command_box_and_activation_focuses_it() {
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::{GetFocus, SetFocus, VK_TAB},
            WindowsAndMessaging::{IsDialogMessageW, MSG, SetForegroundWindow},
        };
        let window = open(96);
        pump();
        let edit = window.command();
        let talk = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetDlgItem(
                Some(window.hwnd()),
                super::ui::TALK_ID as i32,
            )
        }
        .expect("the Push to talk button");
        let mut reached = false;
        unsafe {
            let _ = SetFocus(Some(talk));
        }
        for _ in 0..4 {
            let focused = unsafe { GetFocus() };
            let msg = MSG {
                hwnd: focused,
                message: WM_KEYDOWN,
                wParam: WPARAM(VK_TAB.0 as usize),
                lParam: LPARAM(0),
                ..Default::default()
            };
            unsafe {
                let _ = IsDialogMessageW(window.hwnd(), &msg);
            };
            pump();
            reached |= unsafe { GetFocus() } == edit;
        }
        assert!(reached, "Tab reaches the command box");
        // Away to another window, then back: the caret returns to the box.
        unsafe {
            let _ = SetFocus(Some(edit));
        };
        let other = open(96);
        unsafe {
            let _ = SetForegroundWindow(other.hwnd());
        }
        pump();
        unsafe {
            let _ = SetForegroundWindow(window.hwnd());
        }
        pump();
        let back = unsafe { GetFocus() };
        unsafe {
            SendMessageW(other.hwnd(), WM_CLOSE, None, None);
            SendMessageW(window.hwnd(), WM_CLOSE, None, None);
        }
        assert_eq!(back, edit, "coming back puts the caret in the command box");
    }

    /// The log the renders show: four requests, the newest first.
    fn render_log() -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("howl-app-renders-{}.log", std::process::id()));
        let lines = [
            "2026-12-19T19:09:12Z | instruction: click Save in the invoice window | control: Save (button) | action: click | result: done | approval: not needed",
            "2026-12-19T19:09:14Z | instruction: click Save in the invoice window | control: Save (button) | action: click | result: done | approval: not needed",
            "2026-12-19T19:20:02Z | instruction: reply to Ravi: [typed text hidden] | control: Message (edit) | action: type 31 characters (text not logged) | result: done | approval: not needed",
            "2026-12-19T19:20:05Z | instruction: click Send | control: Send (button) | action: click | result: waiting for your approval | approval: asked first (Send)",
            "2026-12-19T19:20:08Z | instruction: click Send | control: Send (button) | action: click | result: canceled, nothing was run | approval: declined by you",
            "2026-12-19T19:20:09Z | instruction: - | control: - | action: - | result: stopped by you | approval: -",
            "2026-12-19T19:24:31Z | instruction: save this as [typed text hidden] in Documents | control: Save as (edit) | action: type 14 characters (text not logged) | result: done | approval: not needed",
        ];
        let _ = std::fs::write(
            &path,
            format!("{}\n{}\n", crate::activity_log::HEADER, lines.join("\n")),
        );
        path
    }

    /// The states the render harness draws: a name and its DPI.
    fn render_states(dir: &std::path::Path) -> std::io::Result<Vec<PathBuf>> {
        std::fs::create_dir_all(dir)?;
        let mut files = Vec::new();
        let log = render_log();
        let mut states = Vec::new();
        for (name, dpi) in [
            ("home-idle", 96),
            ("models", 96),
            ("activity", 96),
            ("settings", 96),
            ("home-idle-125", 120),
            ("models-125", 120),
            ("activity-125", 120),
            ("settings-125", 120),
            ("home-idle-150", 144),
            ("models-150", 144),
            ("activity-150", 144),
            ("settings-150", 144),
        ] {
            states.push((name, dpi));
        }
        for (name, dpi) in states {
            let window = open_with_log(dpi, Some(log.clone()));
            window.set_status(Status {
                word: "Ready",
                line: String::new(),
                running: false,
                target: Some("notes - Notepad".to_owned()),
            });
            let section = if name.starts_with("models") {
                Some(Section::Models)
            } else if name.starts_with("activity") {
                Some(Section::ActivityLog)
            } else if name.starts_with("settings") {
                Some(Section::Settings)
            } else {
                None
            };
            if let Some(section) = section {
                let (width, height) = client(window);
                let nav = layout(width, height, dpi, Section::Home)
                    .nav
                    .into_iter()
                    .find(|(item, _)| *item == section)
                    .expect("a nav row")
                    .1;
                click(window, nav);
            }
            if name.starts_with("activity") {
                // The newest request open, with its inspector.
                let (width, height) = client(window);
                let page = layout(width, height, dpi, Section::ActivityLog).content;
                let text = std::fs::read_to_string(&log).unwrap_or_default();
                let requests = crate::log_view::requests(&text);
                let log_layout = crate::log_view::log_layout(
                    page,
                    dpi,
                    &requests,
                    &crate::log_view::Filter::default(),
                    None,
                    crate::log_view::Scroll::default(),
                );
                if let Some(row) = log_layout.rows.first() {
                    click(window, row.head);
                }
            }
            if name.starts_with("settings") {
                window.set_options(crate::log_view::Options {
                    preview_first: true,
                    drive_mode: false,
                    hands_free: true,
                    speak_replies: true,
                    live: false,
                });
            }
            unsafe {
                // Paint the window and its children now: the test runs no message loop.
                let _ = RedrawWindow(
                    Some(window.hwnd()),
                    None,
                    None,
                    RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN,
                );
            }
            files.push(crate::models_picker::save_window_png(
                window.hwnd(),
                dir,
                name,
            )?);
            unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        }
        Ok(files)
    }

    #[test]
    #[ignore = "renders the app window to PNGs; needs a Windows desktop"]
    fn app_window_renders_each_state_to_png() {
        let dir = PathBuf::from("target/app-window-renders");
        let files = render_states(&dir).expect("render");
        assert_eq!(files.len(), 12, "{files:?}");
        for file in &files {
            let size = std::fs::metadata(file).expect("a written PNG").len();
            assert!(size > 1000, "{} is {size} bytes", file.display());
        }
        // The same state at two DPIs is not the same picture: the layout scales.
        assert_ne!(
            std::fs::read(dir.join("home-idle.png")).unwrap(),
            std::fs::read(dir.join("home-idle-150.png")).unwrap()
        );
    }
}
