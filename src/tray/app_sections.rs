// The Activity log and Settings sections of the app window: what they paint, what
// their clicks do, and the one timer that keeps the log view fresh. Their model and
// layout are in `log_view`; this is only the window's part of them.

use super::*;
use crate::log_view::{
    self, ANSWERS_NEVER_LOGGED, CLEAR_LOG, Command, EMPTY_LOG, Ending, LogHit, NO_MATCH, OPEN_LOG,
    Row, SEARCH_HINT, SHORTCUT, SHOW_ALL,
};

/// The app window's timer that watches the log file: its own window's id space.
pub const TIMER: usize = 1;
/// How often the open Activity section looks at the log file.
const TICK_MS: u32 = 1_000;
/// One wheel notch scrolls this many pixels.
const WHEEL_STEP: i32 = 48;

impl App {
    /// Make the sections' child controls: the search box, hidden until Activity.
    pub(super) fn create_sections(&mut self, parent: HWND, instance: HINSTANCE) {
        unsafe {
            self.search = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                PCWSTR::null(),
                WS_CHILD | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                0,
                0,
                0,
                0,
                Some(parent),
                Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                    SEARCH_ID as *mut _,
                )),
                Some(instance),
                None,
            )
            .unwrap_or_default();
            SendMessageW(
                self.search,
                windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                Some(WPARAM(self.fonts.body.0 as usize)),
                Some(LPARAM(1)),
            );
            // "Search" waits in the empty box, even while it has the caret.
            SendMessageW(
                self.search,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(wide(SEARCH_HINT).as_ptr() as isize)),
            );
        }
    }

    /// Put the search box on the Activity page, and hide it elsewhere.
    pub(super) fn layout_sections(&self) {
        let layout = self.log_layout();
        let shown = self.section == Section::ActivityLog;
        unsafe {
            let _ = ShowWindow(self.search, if shown { SW_SHOW } else { SW_HIDE });
            if shown {
                MoveWindow(
                    self.search,
                    layout.search_edit.left,
                    layout.search_edit.top,
                    layout.search_edit.width(),
                    layout.search_edit.height(),
                    true,
                )
                .ok();
            }
        }
    }

    /// The Activity page's layout for the current client.
    fn log_layout(&self) -> log_view::LogLayout {
        let mut client = RECT::default();
        let _ = unsafe { GetClientRect(self.window, &mut client) };
        let page = layout(client.right, client.bottom, self.dpi, Section::ActivityLog).content;
        log_view::log_layout(
            page,
            self.dpi,
            &self.sections.log.requests,
            &self.sections.filter,
            self.sections.selected,
            self.sections.log_scroll,
        )
    }

    /// The Settings page's layout for the current client.
    fn settings_layout(&self) -> log_view::SettingsLayout {
        let mut client = RECT::default();
        let _ = unsafe { GetClientRect(self.window, &mut client) };
        let page = layout(client.right, client.bottom, self.dpi, Section::Settings).content;
        log_view::settings_layout(page, self.dpi, self.sections.settings_scroll)
    }

    pub(super) fn paint_activity(&self, hdc: HDC) {
        let layout = self.log_layout();
        let s = |value: i32| scale(self.dpi, value);
        let pad = s(16);
        for (ending, rect) in &layout.filters {
            let on = self.sections.filter.ending == *ending;
            if on {
                round_fill(hdc, *rect, INK, s(4));
            } else {
                frame(hdc, *rect, LINE, s(4));
            }
            draw(
                hdc,
                self.fonts.small,
                if on { WHITE } else { INK_2 },
                *rect,
                ending.map_or("All", Ending::word),
                SINGLE | V_CENTER | CENTER,
            );
        }
        frame(hdc, layout.search, LINE, s(4));
        self.paint_action(hdc, layout.open, OPEN_LOG);
        self.paint_action(hdc, layout.clear, CLEAR_LOG);
        if let Some((message, show_all)) = layout.empty {
            let text = if self.sections.log.requests.is_empty() {
                EMPTY_LOG
            } else {
                NO_MATCH
            };
            draw(hdc, self.fonts.body, INK_2, message, text, WORD_BREAK);
            if !self.sections.log.requests.is_empty() {
                frame(hdc, show_all, LINE, s(4));
                draw(
                    hdc,
                    self.fonts.small,
                    INK,
                    show_all,
                    SHOW_ALL,
                    SINGLE | V_CENTER | CENTER,
                );
            }
        }
        let saved = unsafe { SaveDC(hdc) };
        unsafe {
            IntersectClipRect(
                hdc,
                layout.list.left,
                layout.list.top,
                layout.list.right,
                layout.list.bottom,
            );
        }
        for row in &layout.rows {
            let request = &self.sections.log.requests[row.request];
            let head = row.head;
            if row.body.is_some() {
                fill(hdc, head, SUNK);
            }
            let mark = Rect {
                left: head.left + pad,
                top: head.top + s(10),
                right: head.left + pad + s(10),
                bottom: head.top + s(22),
            };
            chevron(hdc, mark, row.body.is_some(), s(1).max(1), INK_3);
            let time = Rect {
                left: mark.right + s(8),
                right: mark.right + s(8) + s(84),
                ..head
            };
            draw(
                hdc,
                self.fonts.mono,
                INK_3,
                time,
                &request.time(),
                SINGLE | V_CENTER,
            );
            let ending = Rect {
                left: head.right - pad - s(64),
                right: head.right - pad,
                ..head
            };
            draw(
                hdc,
                self.fonts.small,
                ending_color(request.ending()),
                ending,
                request.ending().word(),
                SINGLE | V_CENTER | RIGHT,
            );
            draw(
                hdc,
                self.fonts.body,
                INK,
                Rect {
                    left: time.right + s(8),
                    right: ending.left - s(8),
                    ..head
                },
                request.label(),
                SINGLE | V_CENTER | END_ELLIPSIS,
            );
            if let Some(body) = &row.body {
                let half = (body.header.bottom - body.header.top) / 2;
                draw(
                    hdc,
                    self.fonts.strong,
                    INK,
                    Rect {
                        bottom: body.header.top + half,
                        ..body.header
                    },
                    request.label(),
                    SINGLE | END_ELLIPSIS,
                );
                draw(
                    hdc,
                    self.fonts.small,
                    INK_2,
                    Rect {
                        top: body.header.top + half,
                        ..body.header
                    },
                    &format!(
                        "{} · {} · {}",
                        request.ending().word(),
                        request.time(),
                        if request.lines.len() == 1 {
                            "1 line".to_owned()
                        } else {
                            format!("{} lines", request.lines.len())
                        }
                    ),
                    SINGLE | END_ELLIPSIS,
                );
                for (line, rect) in request.inspector().iter().zip(&body.lines) {
                    draw(hdc, self.fonts.mono, INK_2, *rect, line, WORD_BREAK);
                }
                draw(
                    hdc,
                    self.fonts.small,
                    INK_3,
                    body.note,
                    ANSWERS_NEVER_LOGGED,
                    SINGLE,
                );
            }
        }
        unsafe {
            let _ = RestoreDC(hdc, saved);
        }
    }

    fn paint_action(&self, hdc: HDC, rect: Rect, words: &str) {
        let s = |value: i32| scale(self.dpi, value);
        frame(hdc, rect, LINE, s(4));
        draw(
            hdc,
            self.fonts.small,
            INK,
            rect,
            words,
            SINGLE | V_CENTER | CENTER,
        );
    }

    pub(super) fn paint_settings(&self, hdc: HDC) {
        let layout = self.settings_layout();
        let s = |value: i32| scale(self.dpi, value);
        let pad = s(16);
        let saved = unsafe { SaveDC(hdc) };
        unsafe {
            IntersectClipRect(
                hdc,
                layout.view.left,
                layout.view.top,
                layout.view.right,
                layout.view.bottom,
            );
        }
        for row in &layout.rows {
            let rect = row.rect;
            fill(
                hdc,
                Rect {
                    top: rect.bottom - 1,
                    left: rect.left + pad,
                    right: rect.right - pad,
                    bottom: rect.bottom,
                },
                LINE_2,
            );
            // Room for the switch or the keycaps at the right.
            let text_right = rect.right - pad - s(68);
            let title = Rect {
                left: rect.left + pad,
                top: rect.top + s(10),
                right: text_right,
                bottom: rect.top + s(30),
            };
            draw(hdc, self.fonts.strong, INK, title, row.row.title(), SINGLE);
            let detail = Rect {
                top: title.bottom + s(4),
                bottom: rect.bottom - s(10),
                ..title
            };
            draw(
                hdc,
                self.fonts.small,
                INK_2,
                detail,
                row.row.detail(),
                WORD_BREAK,
            );
            match row.row {
                Row::Toggle(toggle) => {
                    let track = row.switch.expect("a toggle's switch");
                    let on = self.sections.options.get(toggle);
                    let words = Rect {
                        left: track.left - s(40),
                        right: track.left - s(8),
                        ..track
                    };
                    draw(
                        hdc,
                        self.fonts.small,
                        if on { INK } else { INK_3 },
                        words,
                        if on { "On" } else { "Off" },
                        SINGLE | V_CENTER | RIGHT,
                    );
                    paint_switch(hdc, track, on, s);
                }
                Row::Notes => {
                    let link = row.link.expect("the Notes link");
                    draw(
                        hdc,
                        self.fonts.small,
                        ACCENT,
                        link,
                        "Notes…",
                        SINGLE | V_CENTER | RIGHT,
                    );
                }
                Row::Shortcut => {
                    let mut right = rect.right - pad;
                    for key in SHORTCUT.iter().rev() {
                        let width = s(7) * key.chars().count() as i32 + s(14);
                        let cap = Rect {
                            left: right - width,
                            top: rect.top + s(10),
                            right,
                            bottom: rect.top + s(30),
                        };
                        round_fill(hdc, cap, SURFACE, s(3));
                        frame(hdc, cap, LINE, s(3));
                        draw(
                            hdc,
                            self.fonts.tiny,
                            INK_2,
                            cap,
                            key,
                            SINGLE | V_CENTER | CENTER,
                        );
                        right = cap.left - s(4);
                    }
                }
            }
        }
        unsafe {
            let _ = RestoreDC(hdc, saved);
        }
    }

    /// A click in either section: the tray command it sends, if any.
    pub(super) fn click_sections(&mut self, x: i32, y: i32) -> Option<Command> {
        let mut sent = None;
        let mut changed = false;
        match self.section {
            Section::ActivityLog => {
                let layout = self.log_layout();
                match log_view::log_hit(&layout, x, y) {
                    Some(LogHit::Filter(ending)) => {
                        if self.sections.filter.ending != ending {
                            self.sections.filter.ending = ending;
                            self.sections.log_scroll.offset = 0;
                            changed = true;
                        }
                    }
                    Some(LogHit::Row(request)) => {
                        self.sections.selected = (self.sections.selected != Some(request))
                            .then_some(request);
                        changed = true;
                    }
                    Some(LogHit::ShowAll) => {
                        self.sections.filter = log_view::Filter::default();
                        unsafe {
                            let _ = SetWindowTextW(self.search, PCWSTR::null());
                        };
                        changed = true;
                    }
                    Some(hit @ (LogHit::OpenLog | LogHit::ClearLog)) => {
                        sent = hit.command();
                    }
                    None => {}
                }
            }
            Section::Settings => {
                let layout = self.settings_layout();
                if let Some(hit) = log_view::settings_hit(&layout, x, y) {
                    sent = Some(hit.command());
                }
            }
            Section::Home | Section::Models => {}
        }
        if changed {
            unsafe {
                let _ = InvalidateRect(Some(self.window), None, true);
            }
        }
        sent
    }

    /// A wheel notch over either section: whether the page moved.
    pub(super) fn wheel_sections(&mut self, delta: i32) -> bool {
        let moved = match self.section {
            Section::ActivityLog => {
                let layout = self.log_layout();
                self.sections.log_scroll.wheel(
                    delta,
                    scale(self.dpi, WHEEL_STEP),
                    layout.content_height,
                    layout.list.height(),
                )
            }
            Section::Settings => {
                let layout = self.settings_layout();
                self.sections.settings_scroll.wheel(
                    delta,
                    scale(self.dpi, WHEEL_STEP),
                    layout.content_height,
                    layout.view.height(),
                )
            }
            Section::Home | Section::Models => false,
        };
        if moved {
            unsafe {
                let _ = InvalidateRect(Some(self.window), None, false);
            }
        }
        moved
    }

    /// The search box changed: the list filters on its text.
    pub(super) fn search_changed(&mut self) {
        self.sections.filter.query = text(self.search);
        self.sections.log_scroll.offset = 0;
        unsafe {
            let _ = InvalidateRect(Some(self.window), None, true);
        }
    }

    /// Enter in the search box belongs to it, not to Run.
    pub(super) fn search_key(&self, msg: &MSG) -> bool {
        msg.message == WM_KEYDOWN
            && msg.wParam.0 == windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN.0 as usize
            && unsafe { GetFocus() } == self.search
    }

    /// The window was opened: reread the log and arm its timer if it shows.
    pub(super) fn opened(&mut self) {
        self.sections.log.reload();
        self.arm_timer();
    }

    /// The Activity section was entered, or left: its timer runs only there.
    pub(super) fn section_changed(&mut self) {
        if self.section == Section::ActivityLog {
            self.sections.log.reload();
        }
        self.arm_timer();
    }

    fn arm_timer(&mut self) {
        unsafe {
            if self.section == Section::ActivityLog && IsWindowVisible(self.window).as_bool() {
                let _ = SetTimer(Some(self.window), TIMER, TICK_MS, None);
            } else {
                let _ = KillTimer(Some(self.window), TIMER);
            }
        }
    }

    /// The log timer: reread the file when it changed, and repaint only then. It
    /// never takes focus nor brings the window forward.
    pub(super) fn tick(&mut self) {
        if self.section != Section::ActivityLog
            || !unsafe { IsWindowVisible(self.window) }.as_bool()
        {
            unsafe {
                let _ = KillTimer(Some(self.window), TIMER);
            }
            return;
        }
        if self.sections.log.reload() {
            unsafe {
                let _ = InvalidateRect(Some(self.window), None, false);
            }
        }
    }
}

fn ending_color(ending: Ending) -> COLORREF {
    match ending {
        Ending::Done => GREEN_INK,
        Ending::Stopped => INK_2,
        Ending::NeedsYou => AMBER_INK,
        Ending::Failed => ACCENT,
    }
}

/// A small chevron: right when closed, down when open.
fn chevron(hdc: HDC, rect: Rect, open: bool, width: i32, color: COLORREF) {
    unsafe {
        let pen = CreatePen(PS_SOLID, width, color);
        let old = SelectObject(hdc, HGDIOBJ(pen.0));
        let (left, top, right, bottom) = if open {
            ((rect.left + 1), (rect.top + 4), (rect.right - 1), (rect.bottom - 2))
        } else {
            ((rect.left + 3), (rect.top), (rect.right - 3), (rect.bottom))
        };
        let middle = (top + bottom) / 2;
        let _ = MoveToEx(hdc, left, top, None);
        let _ = LineTo(hdc, (left + right) / 2, middle);
        let _ = LineTo(hdc, right, top);
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

/// A switch: a pill track with a round knob at the on or off end.
fn paint_switch(hdc: HDC, track: Rect, on: bool, s: impl Fn(i32) -> i32) {
    round_fill(hdc, track, if on { ACCENT } else { LINE }, track.height());
    let knob = track.height() - s(4);
    let left = if on {
        track.right - s(2) - knob
    } else {
        track.left + s(2)
    };
    round_fill(
        hdc,
        Rect {
            left,
            top: track.top + s(2),
            right: left + knob,
            bottom: track.top + s(2) + knob,
        },
        SURFACE,
        knob,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    /// Dispatch the messages the queue holds, as the tray's loop would.
    fn pump() {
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

    fn client(window: AppWindow) -> (i32, i32) {
        let mut rect = RECT::default();
        let _ = unsafe { GetClientRect(window.hwnd(), &mut rect) };
        (rect.right, rect.bottom)
    }

    /// A click in the middle of `rect`, as the mouse sends it.
    fn click(window: AppWindow, rect: Rect) {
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

    #[test]
    fn the_search_box_sends_enter_to_itself_not_to_run() {
        let window = AppWindow::create(Events::default(), 96, None).expect("the app window");
        window.open();
        let edit = window.search();
        assert!(!edit.is_invalid(), "the search box is made");
        unsafe {
            let _ = SetFocus(Some(edit));
        }
        let enter = MSG {
            hwnd: edit,
            message: WM_KEYDOWN,
            wParam: WPARAM(windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN.0 as usize),
            lParam: LPARAM(0),
            ..Default::default()
        };
        let other = MSG {
            message: WM_KEYDOWN,
            ..enter
        };
        // Only Enter, and only while the box has focus, is taken from Run.
        let taken = with_app(window, |app| app.search_key(&enter));
        unsafe {
            let _ = SetFocus(Some(window.command()));
        }
        let elsewhere = with_app(window, |app| app.search_key(&enter));
        let not_enter = with_app(window, |app| app.search_key(&other));
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert!(taken, "Enter in the search box is the box's");
        assert!(!elsewhere, "Enter in the command box still runs");
        assert!(!not_enter);
    }

    /// A log file with one request, under a folder of its own.
    fn temp_log(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("howl-sections-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("activity.log");
        std::fs::write(
            &path,
            format!(
                "{}\n2026-12-19T19:09:12Z | instruction: click Save | control: Save | action: click | result: done | approval: not needed\n",
                crate::activity_log::HEADER
            ),
        )
        .unwrap();
        path
    }

    /// The Activity page's layout for this window.
    fn log_layout_of(window: AppWindow) -> log_view::LogLayout {
        let (width, height) = client(window);
        let page = layout(width, height, 96, Section::ActivityLog).content;
        let text = std::fs::read_to_string(
            app_of(window.hwnd())
                .and_then(|app| app.try_borrow().ok().map(|app| app.sections.log.path.clone()))
                .flatten()
                .expect("the log's path"),
        )
        .unwrap_or_default();
        let requests = log_view::requests(&text);
        log_view::log_layout(page, 96, &requests, &Default::default(), None, Default::default())
    }

    #[test]
    fn the_activity_section_refreshes_without_taking_focus() {
        let path = temp_log("refresh");
        let window =
            AppWindow::create(Events::default(), 96, Some(path.clone())).expect("the app window");
        window.open();
        let (width, height) = client(window);
        click(window, layout(width, height, 96, Section::Home).nav[1].1);
        pump();
        // What has focus and the front before the log changes.
        let foreground = unsafe { GetForegroundWindow() };
        let focus = unsafe { GetFocus() };
        // Validate first, so only the new line can dirty the window.
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ValidateRect(Some(window.hwnd()), None);
        }
        std::fs::write(
            &path,
            format!(
                "{}\n2026-12-19T19:10:12Z | instruction: type hello | control: box | action: type | result: done | approval: not needed\n",
                std::fs::read_to_string(&path).unwrap().trim_end()
            ),
        )
        .unwrap();
        // A real timer tick: the timer is the window's, so waiting gets its message.
        std::thread::sleep(std::time::Duration::from_millis(1_200));
        pump();
        let mut update = RECT::default();
        let dirty = unsafe {
            windows::Win32::Graphics::Gdi::GetUpdateRect(window.hwnd(), Some(&mut update), false)
        }
        .as_bool();
        let after_foreground = unsafe { GetForegroundWindow() };
        let after_focus = unsafe { GetFocus() };
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert!(dirty, "the new line asked for a repaint");
        assert_eq!(foreground, after_foreground, "the refresh brought nothing forward");
        assert_eq!(focus, after_focus, "the refresh took no focus");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn open_log_file_and_clear_log_send_the_trays_own_commands() {
        let path = temp_log("commands");
        let events = Events::default();
        let window =
            AppWindow::create(events.clone(), 96, Some(path.clone())).expect("the app window");
        window.open();
        let (width, height) = client(window);
        click(window, layout(width, height, 96, Section::Home).nav[1].1);
        pump();
        // Opening recaptured the target; that is not these clicks'.
        let _ = events.take();
        let layout = log_layout_of(window);
        click(window, layout.open);
        assert_eq!(
            events.take(),
            [Event::Command(Command::OpenLog)],
            "Open log file is the tray's own item"
        );
        let before = std::fs::read_to_string(&path).unwrap();
        click(window, layout.clear);
        assert_eq!(
            events.take(),
            [Event::Command(Command::ClearLog)],
            "Clear asks through the tray's own question"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "nothing is deleted without the question"
        );
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Runs `act` on the window's app, as the window procedure would.
    fn with_app<T>(window: AppWindow, act: impl FnOnce(&App) -> T) -> T {
        let app = app_of(window.hwnd()).expect("the app");
        let app = app.try_borrow().expect("not painting");
        act(&app)
    }
}
