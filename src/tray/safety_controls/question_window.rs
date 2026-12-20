//! The Howl-owned approval dialog on a Windows desktop: the question as its title,
//! the exact action, the risk, the model's note and a countdown, with two buttons whose
//! default is No. Enter and Esc always answer No, a click or Space on the Yes button
//! approves, and the countdown running out or a Stop cancels it as No.
//!
//! It replaces the system message box, so it paints its own caption, body and buttons,
//! scales with the system DPI, and opens either as an activating, topmost window (an
//! approval) or as a `WS_EX_NOACTIVATE` tool window (a background job's question).

use super::{
    StopCheck, confirm_caption,
    question::{Button, Dialog, Key, Metrics, Question},
    question_help, seconds_left,
};
use std::{
    mem::size_of,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
            Gdi::{
                BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreatePen,
                CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH, DRAW_TEXT_FORMAT, DT_CALCRECT,
                DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK,
                DeleteObject, DrawTextW, Ellipse, EndPaint, FW_NORMAL, FW_SEMIBOLD, FillRect,
                GetDC, GetStockObject, HDC, HFONT, HOLLOW_BRUSH, InvalidateRect,
                OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, ReleaseDC, RoundRect, SelectObject,
                SetBkMode, SetTextColor, TRANSPARENT,
            },
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED},
            HiDpi::GetDpiForSystem,
            Input::KeyboardAndMouse::{
                EnableWindow, GetKeyState, SetActiveWindow, SetFocus, VK_ESCAPE, VK_RETURN,
                VK_SHIFT, VK_SPACE, VK_TAB,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

/// The dialog's class, shared by the approval and the job question.
pub(super) const CLASS: PCWSTR = w!("HowlPCQuestion");
const TIMER: usize = 1;
const NO_ID: i32 = 7;
const YES_ID: i32 = 6;
/// What a box closed by Esc reports, which the dialog answers as No.
const CANCEL_ID: i32 = 2;

const INK: u32 = 0x1f1e22;
const INK_2: u32 = 0x55525b;
const SURFACE: u32 = 0xffffff;
const BG: u32 = 0xf7f5f2;
const SUNK: u32 = 0xf1eeea;
const LINE: u32 = 0xededed;
const LINE_ON_BG: u32 = 0xe6e4e1;
const AMBER: u32 = 0xf2b33d;
const ACCENT: u32 = 0xb4461b;
const CREAM: u32 = 0xf0ebe4;
const PRESSED_INK: u32 = 0x38363d;
const PRESSED_LIGHT: u32 = 0xe8e4df;

/// The line under the risk: the same words for every question.
const RISK_TAIL: &str = "Howl will not do it unless you say so.";

/// An `0xRRGGBB` colour as GDI's `0x00BBGGRR`.
fn color(rgb: u32) -> u32 {
    ((rgb & 0xff) << 16) | (rgb & 0xff00) | (rgb >> 16)
}

/// The dialog's fonts, made once for its DPI and deleted with it.
struct Fonts {
    title: HFONT,
    body: HFONT,
    bold: HFONT,
    small: HFONT,
    caption: HFONT,
    mono: HFONT,
}

impl Fonts {
    fn create(metrics: &Metrics) -> Self {
        let make = |height: i32, weight: u32, face: PCWSTR| unsafe {
            CreateFontW(
                -height,
                0,
                0,
                0,
                weight as i32,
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
            title: make(metrics.title_font, FW_SEMIBOLD.0, w!("Segoe UI")),
            body: make(metrics.body_font, FW_NORMAL.0, w!("Segoe UI")),
            bold: make(metrics.body_font, FW_SEMIBOLD.0, w!("Segoe UI")),
            small: make(metrics.small_font, FW_NORMAL.0, w!("Segoe UI")),
            caption: make(metrics.caption_font, FW_NORMAL.0, w!("Segoe UI")),
            mono: make(metrics.mono_font, FW_NORMAL.0, w!("Consolas")),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [
            self.title,
            self.body,
            self.bold,
            self.small,
            self.caption,
            self.mono,
        ] {
            let _ = unsafe { DeleteObject(font.into()) };
        }
    }
}

/// Every part of the dialog, in client pixels.
#[derive(Clone, Copy, Debug, Default)]
struct Layout {
    caption: RECT,
    warn: RECT,
    title: RECT,
    action: RECT,
    action_text: RECT,
    reason: RECT,
    risk: RECT,
    note: RECT,
    help: RECT,
    buttons: RECT,
    no: RECT,
    yes: RECT,
    height: i32,
}

impl Layout {
    fn measure(
        metrics: &Metrics,
        fonts: &Fonts,
        question: &Question,
        limit: Option<Duration>,
        dc: HDC,
    ) -> Self {
        unsafe {
            let mut layout = Self {
                caption: RECT {
                    right: metrics.width,
                    bottom: metrics.caption,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut y = metrics.caption + metrics.pad;
            let width = metrics.text_width();
            let title_height = measure(dc, fonts.title, metrics.title_width(), &question.title)
                .clamp(metrics.title_line, 3 * metrics.title_line);
            let mark = metrics.warn;
            layout.warn = RECT {
                left: metrics.pad,
                top: y + (metrics.title_line - mark) / 2,
                right: metrics.pad + mark,
                bottom: y + (metrics.title_line - mark) / 2 + mark,
            };
            layout.title = RECT {
                left: metrics.pad + mark + metrics.gap,
                top: y,
                right: metrics.pad + mark + metrics.gap + metrics.title_width(),
                bottom: y + title_height,
            };
            y += title_height + metrics.gap;
            if let Some(action) = &question.action {
                let height = measure(dc, fonts.mono, metrics.action_width(), action)
                    .clamp(metrics.mono_line, 6 * metrics.mono_line);
                layout.action = RECT {
                    left: metrics.pad,
                    top: y,
                    right: metrics.pad + width,
                    bottom: y + height + 2 * metrics.action_pad,
                };
                layout.action_text = RECT {
                    left: layout.action.left + metrics.action_pad,
                    top: layout.action.top + metrics.action_pad,
                    right: layout.action.right - metrics.action_pad,
                    bottom: layout.action.bottom - metrics.action_pad,
                };
                y = layout.action.bottom + metrics.gap;
            }
            if let Some(reason) = &question.reason {
                let height = measure(dc, fonts.bold, width, reason)
                    .clamp(metrics.body_line, 3 * metrics.body_line);
                layout.reason = RECT {
                    left: metrics.pad,
                    top: y,
                    right: metrics.pad + width,
                    bottom: y + height,
                };
                y += height + 2;
                let height = measure(dc, fonts.body, width, RISK_TAIL)
                    .clamp(metrics.body_line, 2 * metrics.body_line);
                layout.risk = RECT {
                    left: metrics.pad,
                    top: y,
                    right: metrics.pad + width,
                    bottom: y + height,
                };
                y += height + metrics.gap;
            }
            if let Some(note) = &question.note {
                let height = measure(dc, fonts.small, width, note)
                    .clamp(metrics.small_line, 4 * metrics.small_line);
                layout.note = RECT {
                    left: metrics.pad,
                    top: y,
                    right: metrics.pad + width,
                    bottom: y + height,
                };
                y += height + metrics.gap;
            }
            let mut help = question_help(question.kind.no(), limit);
            if let Some(hint) = &question.hint {
                help = crate::live_session::prompt(&help, Some(hint));
            }
            let height = measure(dc, fonts.small, width, &help)
                .clamp(metrics.small_line, 3 * metrics.small_line);
            layout.help = RECT {
                left: metrics.pad,
                top: y,
                right: metrics.pad + width,
                bottom: y + height,
            };
            y += height + metrics.pad;
            let mut work = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut work as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            let room = (work.bottom - work.top).max(metrics.buttons_height() + metrics.caption);
            let height = (y + metrics.buttons_height()).min(room);
            layout.buttons = RECT {
                top: height - metrics.buttons_height(),
                right: metrics.width,
                bottom: height,
                ..Default::default()
            };
            let button_width = metrics.button_width();
            layout.no = RECT {
                left: metrics.pad,
                top: layout.buttons.top + metrics.buttons_pad,
                right: metrics.pad + button_width,
                bottom: layout.buttons.top + metrics.buttons_pad + metrics.button,
            };
            layout.yes = RECT {
                left: layout.no.right + metrics.button_gap,
                top: layout.no.top,
                right: layout.no.right + metrics.button_gap + button_width,
                bottom: layout.no.bottom,
            };
            layout.height = height;
            layout
        }
    }
}

/// The open dialog's state, owned by [`Asking`] and reached from the window through
/// its user data.
struct State {
    question: Question,
    metrics: Metrics,
    dialog: Dialog,
    started: Instant,
    limit: Option<Duration>,
    left: u64,
    stop: StopCheck,
    fonts: Fonts,
    layout: Layout,
    no_button: HWND,
    yes_button: HWND,
}

/// An open question window. Dropping it closes the window and gives the owner back.
pub struct Asking {
    window: HWND,
    state: Box<State>,
    owner: Option<HWND>,
}

/// The open dialog owned by `owner`, for the tests that answer it from a timer.
#[cfg(test)]
pub(super) unsafe fn find_open(owner: isize) -> Option<HWND> {
    let window = unsafe { FindWindowW(CLASS, None) }.ok()?;
    (unsafe { GetWindow(window, GW_OWNER) }.unwrap_or_default() == HWND(owner as *mut _))
        .then_some(window)
}

impl Asking {
    // The observation points the tests read; the window itself only runs.

    #[cfg(test)]
    pub fn window(&self) -> HWND {
        self.window
    }

    /// The answer so far: `Some(true)` for Yes, `Some(false)` for No.
    #[cfg(test)]
    pub fn answer(&self) -> Option<bool> {
        self.state.dialog.answer()
    }

    #[cfg(test)]
    pub fn focused(&self) -> Button {
        self.state.dialog.focused()
    }

    #[cfg(test)]
    pub fn content(&self) -> &Question {
        &self.state.question
    }

    #[cfg(test)]
    pub fn class_name(&self) -> String {
        let mut class = [0u16; 64];
        let length = unsafe { GetClassNameW(self.window, &mut class) }.max(0) as usize;
        String::from_utf16_lossy(&class[..length])
    }

    /// Whether the window never takes the focus.
    #[cfg(test)]
    pub fn non_activating(&self) -> bool {
        let style = unsafe { GetWindowLongPtrW(self.window, GWL_EXSTYLE) } as u32;
        style & WS_EX_NOACTIVATE.0 != 0
    }

    #[cfg(test)]
    pub fn client_size(&self) -> (i32, i32) {
        (self.state.metrics.width, self.state.layout.height)
    }

    /// Whether the window is still on screen.
    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        unsafe { IsWindow(Some(self.window)).as_bool() }
    }

    /// Runs the dialog's own message loop until it is answered or closed, and returns
    /// whether Yes was chosen and how long it stayed open.
    pub fn run(mut self) -> (bool, Duration) {
        let window = self.window;
        while unsafe { IsWindow(Some(window)).as_bool() } {
            let mut message = MSG::default();
            let got = unsafe { GetMessageW(&mut message, None, 0, 0) };
            if got.0 <= 0 {
                break;
            }
            if self.intercept(&message) {
                continue;
            }
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if unsafe { IsWindow(Some(window)).as_bool() } {
            unsafe {
                let _ = DestroyWindow(window);
            }
        }
        let yes = self.state.dialog.answer().unwrap_or(false);
        (yes, self.state.started.elapsed())
    }

    /// Keys the dialog answers, taken before the focused button sees them: Enter,
    /// Space and Esc always mean No on a fresh question, even when the Yes button
    /// has the focus, and Tab moves between the two buttons.
    fn intercept(&mut self, message: &MSG) -> bool {
        if message.message != WM_KEYDOWN && message.message != WM_SYSKEYDOWN {
            return false;
        }
        let mine =
            message.hwnd == self.window || unsafe { IsChild(self.window, message.hwnd).as_bool() };
        if !mine {
            return false;
        }
        let Some(key) = key_of(message.wParam) else {
            return false;
        };
        let answer = self.state.dialog.key(key);
        if matches!(key, Key::Tab | Key::ShiftTab) {
            self.focus();
        }
        if let Some(yes) = answer {
            self.close(yes);
        }
        true
    }

    fn focus(&self) {
        let button = match self.state.dialog.focused() {
            Button::No => self.state.no_button,
            Button::Yes => self.state.yes_button,
        };
        unsafe {
            let _ = SetFocus(Some(button));
            let _ = InvalidateRect(Some(self.state.no_button), None, true);
            let _ = InvalidateRect(Some(self.state.yes_button), None, true);
        }
    }

    /// Records the answer and closes the window; the first answer stands.
    fn close(&mut self, yes: bool) {
        self.state
            .dialog
            .click(if yes { Button::Yes } else { Button::No });
        unsafe {
            let _ = DestroyWindow(self.window);
        }
    }

    /// Pumps this thread's messages, as the dialog's loop does, without waiting.
    #[cfg(test)]
    fn pump(&self) {
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(Some(self.window)).as_bool() {
                let _ = DestroyWindow(self.window);
            }
            if let Some(owner) = self.owner {
                let _ = EnableWindow(owner, true);
            }
        }
    }
}

fn key_of(key: WPARAM) -> Option<Key> {
    match key.0 as u16 {
        key if key == VK_RETURN.0 => Some(Key::Enter),
        key if key == VK_ESCAPE.0 => Some(Key::Escape),
        key if key == VK_TAB.0 => {
            let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
            Some(if shift { Key::ShiftTab } else { Key::Tab })
        }
        key if key == VK_SPACE.0 => Some(Key::Space),
        _ => None,
    }
}

/// Opens the dialog, or `None` when a window cannot be made.
pub unsafe fn open(
    owner: Option<HWND>,
    question: &Question,
    limit: Option<Duration>,
    stop: &StopCheck,
    activates: bool,
    topmost: bool,
) -> Option<Asking> {
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None).ok()?.0);
        let class = WNDCLASSW {
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(question_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).ok()?,
            lpszClassName: CLASS,
            ..Default::default()
        };
        // A second registration fails harmlessly when another question opens.
        RegisterClassW(&class);
        let dpi = GetDpiForSystem() as i32;
        let metrics = Metrics::at_dpi(dpi as u32);
        let fonts = Fonts::create(&metrics);
        let screen = GetDC(None);
        let layout = Layout::measure(&metrics, &fonts, question, limit, screen);
        ReleaseDC(None, screen);
        let mut state = Box::new(State {
            question: question.clone(),
            metrics,
            dialog: Dialog::default(),
            started: Instant::now(),
            limit,
            left: limit.map_or(0, |limit| seconds_left(Duration::ZERO, limit)),
            stop: stop.clone(),
            fonts,
            layout,
            no_button: HWND::default(),
            yes_button: HWND::default(),
        });
        let title: Vec<u16> = question.title.encode_utf16().chain([0]).collect();
        let ex_style = if activates {
            WINDOW_EX_STYLE(0)
        } else {
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW
        };
        let window = CreateWindowExW(
            ex_style,
            CLASS,
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            metrics.width,
            layout.height,
            owner,
            None,
            Some(instance),
            Some(&*state as *const State as *const _),
        )
        .ok()?;
        let buttons = (|| {
            state.no_button = button(window, instance, layout.no, question.kind.no(), NO_ID)?;
            state.yes_button = button(window, instance, layout.yes, question.kind.yes(), YES_ID)?;
            Some(())
        })();
        if buttons.is_none() {
            let _ = DestroyWindow(window);
            return None;
        }
        let mut work = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let scale = |value: i32| (value * dpi + 48) / 96;
        let (x, y) = if activates {
            (
                work.left + (work.right - work.left - metrics.width) / 2,
                work.top + (work.bottom - work.top - layout.height) / 2,
            )
        } else {
            // Above the Stop bar's place, so the two never cover each other.
            let above = work.bottom - scale(super::native::BAR_SIZE.1 + super::native::BAR_MARGIN);
            super::bar_origin(
                [work.left, work.top, work.right, above],
                (metrics.width, layout.height),
                scale(super::native::BAR_MARGIN),
            )
        };
        let insert_after = if topmost { HWND_TOPMOST } else { HWND_TOP };
        let _ = SetWindowPos(
            window,
            Some(insert_after),
            x,
            y,
            metrics.width,
            layout.height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        // Rounded corners on Windows 11; below it the call fails harmlessly.
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const _ as *const _,
            size_of::<i32>() as u32,
        );
        if activates {
            let _ = SetForegroundWindow(window);
            let _ = SetActiveWindow(window);
            let _ = SetFocus(Some(state.no_button));
            if let Some(owner) = owner {
                let _ = EnableWindow(owner, false);
            }
        }
        if limit.is_some() {
            SetTimer(
                Some(window),
                TIMER,
                crate::safety_controls::native::CONFIRM_TICK_MS,
                None,
            );
        }
        Some(Asking {
            window,
            state,
            owner: activates.then_some(owner).flatten(),
        })
    }
}

/// Opens the dialog and runs it; `(false, 0)` when it cannot open, which counts as No.
pub unsafe fn ask(
    owner: Option<HWND>,
    question: &Question,
    limit: Option<Duration>,
    stop: &StopCheck,
    activates: bool,
    topmost: bool,
) -> (bool, Duration) {
    match unsafe { open(owner, question, limit, stop, activates, topmost) } {
        Some(asking) => asking.run(),
        None => (false, Duration::ZERO),
    }
}

unsafe fn button(
    parent: HWND,
    instance: HINSTANCE,
    rect: RECT,
    label: &str,
    id: i32,
) -> Option<HWND> {
    unsafe {
        let text: Vec<u16> = label.encode_utf16().chain([0]).collect();
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            PCWSTR(text.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            Some(parent),
            Some(HMENU(id as isize as *mut _)),
            Some(instance),
            None,
        )
        .ok()
    }
}

unsafe fn state<'a>(window: HWND) -> Option<&'a mut State> {
    unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *mut State).as_mut() }
}

unsafe extern "system" fn question_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_NCCREATE => {
                let create = &*(lparam.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
                DefWindowProcW(window, message, wparam, lparam)
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                DefWindowProcW(window, message, wparam, lparam)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut paint);
                paint_window(window, dc);
                let _ = EndPaint(window, &paint);
                LRESULT(0)
            }
            WM_PRINTCLIENT => {
                paint_window(window, HDC(wparam.0 as *mut _));
                LRESULT(0)
            }
            WM_DRAWITEM => {
                let item = &*(lparam.0 as *const DRAWITEMSTRUCT);
                draw_button(window, item);
                LRESULT(1)
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xffff) as i32;
                let yes = match id {
                    YES_ID => true,
                    NO_ID | CANCEL_ID => false,
                    _ => return LRESULT(0),
                };
                if let Some(state) = state(window) {
                    state
                        .dialog
                        .click(if yes { Button::Yes } else { Button::No });
                }
                let _ = DestroyWindow(window);
                LRESULT(0)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if let Some(key) = key_of(wparam)
                    && let Some(state) = state(window)
                {
                    let answer = state.dialog.key(key);
                    if matches!(key, Key::Tab | Key::ShiftTab) {
                        let button = match state.dialog.focused() {
                            Button::No => state.no_button,
                            Button::Yes => state.yes_button,
                        };
                        let _ = SetFocus(Some(button));
                    }
                    if let Some(yes) = answer {
                        state
                            .dialog
                            .click(if yes { Button::Yes } else { Button::No });
                        let _ = DestroyWindow(window);
                    }
                }
                DefWindowProcW(window, message, wparam, lparam)
            }
            WM_TIMER => {
                if let Some(state) = state(window) {
                    let expired = state
                        .limit
                        .is_some_and(|limit| state.started.elapsed() >= limit);
                    if state.stop.stopped() || expired {
                        state.dialog.cancel();
                        let _ = DestroyWindow(window);
                    } else if let Some(limit) = state.limit {
                        let left = seconds_left(state.started.elapsed(), limit);
                        if left != state.left {
                            state.left = left;
                            let caption = state.layout.caption;
                            let _ = InvalidateRect(Some(window), Some(&caption), true);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                if let Some(state) = state(window) {
                    state.dialog.cancel();
                }
                let _ = DestroyWindow(window);
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = KillTimer(Some(window), TIMER);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

unsafe fn draw_button(window: HWND, item: &DRAWITEMSTRUCT) {
    unsafe {
        let Some(state) = state(window) else {
            return;
        };
        let yes = item.CtlID as i32 == YES_ID;
        let label = if yes {
            state.question.kind.yes()
        } else {
            state.question.kind.no()
        };
        paint_button(
            item.hDC,
            item.rcItem,
            yes,
            label,
            item.itemState.0 & ODS_FOCUS.0 != 0,
            item.itemState.0 & ODS_SELECTED.0 != 0,
            &state.fonts,
        );
    }
}

fn inset(rect: RECT, by: i32) -> RECT {
    RECT {
        left: rect.left + by,
        top: rect.top + by,
        right: rect.right - by,
        bottom: rect.bottom - by,
    }
}

unsafe fn paint_button(
    dc: HDC,
    rect: RECT,
    yes: bool,
    label: &str,
    focused: bool,
    pressed: bool,
    fonts: &Fonts,
) {
    unsafe {
        let (fill, text_color, ring) = match (yes, pressed) {
            (true, false) => (SURFACE, INK, ACCENT),
            (true, true) => (PRESSED_LIGHT, INK, ACCENT),
            (false, false) => (INK, SURFACE, CREAM),
            (false, true) => (PRESSED_INK, SURFACE, CREAM),
        };
        rounded(dc, rect, 4, fill);
        if yes {
            frame(dc, rect, 4, LINE);
        }
        if focused {
            frame(dc, inset(rect, 2), 3, ring);
        }
        text(
            dc,
            fonts.body,
            text_color,
            rect,
            label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }
}

unsafe fn paint_window(window: HWND, dc: HDC) {
    unsafe {
        let Some(state) = state(window) else {
            return;
        };
        let metrics = state.metrics;
        let layout = state.layout;
        let fonts = &state.fonts;
        let mut client = RECT::default();
        let _ = GetClientRect(window, &mut client);
        fill(dc, client, SURFACE);

        text(
            dc,
            fonts.caption,
            INK_2,
            layout.caption,
            &confirm_caption(state.left),
            DT_SINGLELINE | DT_VCENTER,
        );
        fill(
            dc,
            RECT {
                right: metrics.width,
                top: metrics.caption - 1,
                bottom: metrics.caption,
                ..Default::default()
            },
            LINE,
        );

        disc(dc, layout.warn, AMBER);
        text(
            dc,
            fonts.bold,
            INK,
            layout.warn,
            "!",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        text(
            dc,
            fonts.title,
            INK,
            layout.title,
            &state.question.title,
            DT_WORDBREAK | DT_END_ELLIPSIS,
        );

        if let Some(action) = &state.question.action {
            rounded(dc, layout.action, 4, SUNK);
            text(
                dc,
                fonts.mono,
                INK,
                layout.action_text,
                action,
                DT_WORDBREAK | DT_END_ELLIPSIS,
            );
        }
        if let Some(reason) = &state.question.reason {
            text(
                dc,
                fonts.bold,
                INK,
                layout.reason,
                reason,
                DT_WORDBREAK | DT_END_ELLIPSIS,
            );
            text(
                dc,
                fonts.body,
                INK_2,
                layout.risk,
                RISK_TAIL,
                DT_WORDBREAK | DT_END_ELLIPSIS,
            );
        }
        if let Some(note) = &state.question.note {
            text(
                dc,
                fonts.small,
                INK_2,
                layout.note,
                note,
                DT_WORDBREAK | DT_END_ELLIPSIS,
            );
        }
        let mut help = question_help(state.question.kind.no(), state.limit);
        if let Some(hint) = &state.question.hint {
            help = crate::live_session::prompt(&help, Some(hint));
        }
        text(
            dc,
            fonts.small,
            INK_2,
            layout.help,
            &help,
            DT_WORDBREAK | DT_END_ELLIPSIS,
        );

        fill(dc, layout.buttons, BG);
        fill(
            dc,
            RECT {
                right: metrics.width,
                top: layout.buttons.top,
                bottom: layout.buttons.top + 1,
                ..Default::default()
            },
            LINE_ON_BG,
        );
    }
}

unsafe fn measure(dc: HDC, font: HFONT, width: i32, value: &str) -> i32 {
    unsafe {
        let mut wide: Vec<u16> = value.encode_utf16().collect();
        let mut rect = RECT {
            right: width.max(1),
            ..Default::default()
        };
        let old = SelectObject(dc, font.into());
        DrawTextW(
            dc,
            &mut wide,
            &mut rect,
            DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
        );
        SelectObject(dc, old);
        rect.bottom
    }
}

unsafe fn text(
    dc: HDC,
    font: HFONT,
    color: u32,
    rect: RECT,
    value: &str,
    format: DRAW_TEXT_FORMAT,
) {
    unsafe {
        let mut wide: Vec<u16> = value.encode_utf16().collect();
        let mut rect = rect;
        let old = SelectObject(dc, font.into());
        let _ = SetTextColor(dc, COLORREF(self::color(color)));
        let _ = SetBkMode(dc, TRANSPARENT);
        DrawTextW(dc, &mut wide, &mut rect, format | DT_NOPREFIX);
        SelectObject(dc, old);
    }
}

unsafe fn fill(dc: HDC, rect: RECT, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(self::color(color)));
        FillRect(dc, &rect, brush);
        let _ = DeleteObject(brush.into());
    }
}

unsafe fn rounded(dc: HDC, rect: RECT, radius: i32, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(self::color(color)));
        let pen = CreatePen(PS_SOLID, 1, COLORREF(self::color(color)));
        let old = SelectObject(dc, brush.into());
        let old_pen = SelectObject(dc, pen.into());
        let _ = RoundRect(
            dc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius * 2,
            radius * 2,
        );
        SelectObject(dc, old_pen);
        SelectObject(dc, old);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(pen.into());
    }
}

unsafe fn frame(dc: HDC, rect: RECT, radius: i32, color: u32) {
    unsafe {
        let pen = CreatePen(PS_SOLID, 1, COLORREF(self::color(color)));
        let old_pen = SelectObject(dc, pen.into());
        let hollow = GetStockObject(HOLLOW_BRUSH);
        let old_brush = SelectObject(dc, hollow);
        let _ = RoundRect(
            dc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius * 2,
            radius * 2,
        );
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        let _ = DeleteObject(pen.into());
    }
}

unsafe fn disc(dc: HDC, rect: RECT, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(self::color(color)));
        let pen = CreatePen(PS_SOLID, 1, COLORREF(self::color(color)));
        let old = SelectObject(dc, brush.into());
        let old_pen = SelectObject(dc, pen.into());
        let _ = Ellipse(dc, rect.left, rect.top, rect.right, rect.bottom);
        SelectObject(dc, old_pen);
        SelectObject(dc, old);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(pen.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety_controls::{CONFIRM_TIMEOUT, native::hook_probe::SERIAL, question::Kind};
    use std::{
        path::Path,
        sync::{
            Arc, PoisonError,
            atomic::{AtomicBool, Ordering},
        },
    };
    use windows::Win32::{Graphics::Gdi::ClientToScreen, UI::Controls::ODS_FLAGS};

    fn question(kind: Kind) -> Question {
        Question::of(kind).action(format!(
            "Click \"{}\" (button) in \"Inbox - Mail\"",
            kind.yes()
        ))
    }

    fn quiet() -> StopCheck {
        StopCheck::job(Arc::new(AtomicBool::new(false)))
    }

    fn kind_name(kind: Kind) -> &'static str {
        match kind {
            Kind::Send => "send",
            Kind::Delete => "delete",
            Kind::Pay => "pay",
            Kind::Install => "install",
            Kind::Permissions => "permissions",
            Kind::Move => "move",
            Kind::Unknown => "unknown",
            Kind::Unrequested => "unrequested",
            Kind::Routine => "routine",
            Kind::Clear => "clear",
        }
    }

    #[test]
    fn a_job_question_uses_the_same_design_and_stays_non_activating() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let asked = question(Kind::Send);
        let stop = Arc::new(AtomicBool::new(false));
        let check = StopCheck::job(stop.clone());
        unsafe {
            let approval = open(None, &asked, Some(CONFIRM_TIMEOUT), &check, true, true)
                .expect("the approval opens");
            let job = open(None, &asked, Some(CONFIRM_TIMEOUT), &check, false, false)
                .expect("the job question opens");
            assert_eq!(
                approval.class_name(),
                job.class_name(),
                "one dialog design draws both"
            );
            assert_eq!(approval.content(), job.content());
            assert_eq!(approval.client_size().0, job.client_size().0);
            assert!(
                !approval.non_activating(),
                "an approval takes the focus, as the box did"
            );
            assert!(job.non_activating(), "a job question never takes the focus");
            assert_ne!(GetForegroundWindow(), job.window());

            // A click answers the no-focus question.
            let _ = PostMessageW(
                Some(job.window()),
                WM_COMMAND,
                WPARAM(NO_ID as usize),
                LPARAM(0),
            );
            job.pump();
            assert_eq!(job.answer(), Some(false));
            assert!(!job.is_open());

            // Stop closes the next one as No.
            let next = open(None, &asked, Some(CONFIRM_TIMEOUT), &check, false, false)
                .expect("the question opens again");
            stop.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(
                u64::from(crate::safety_controls::native::CONFIRM_TICK_MS) + 50,
            ));
            next.pump();
            assert_eq!(next.answer(), Some(false));
            assert!(!next.is_open(), "Stop closed it");
        }
    }

    #[test]
    fn a_long_question_still_fits_the_screen() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let asked = Question::of(Kind::Unknown)
            .action("Click ".repeat(400))
            .note("A note that goes on and on. ".repeat(200));
        let asking = unsafe { open(None, &asked, Some(CONFIRM_TIMEOUT), &quiet(), false, false) }
            .expect("the dialog opens");
        let (width, height) = asking.client_size();
        let metrics = Metrics::at_dpi(unsafe { GetDpiForSystem() });
        assert_eq!(width, metrics.width);
        let mut work = RECT::default();
        unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut work as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .expect("the work area");
        assert!(
            height <= work.bottom - work.top,
            "{height} fits {}",
            work.bottom - work.top
        );
        assert!(height >= metrics.buttons_height() + metrics.caption);
    }

    #[test]
    fn the_next_question_starts_fresh_after_every_end() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let asked = question(Kind::Pay);
        #[derive(Clone, Copy, Debug)]
        enum Ending {
            No,
            Yes,
            Stop,
            Timeout,
        }
        unsafe {
            for ending in [Ending::No, Ending::Yes, Ending::Stop, Ending::Timeout] {
                let stop = Arc::new(AtomicBool::new(false));
                let check = StopCheck::job(stop.clone());
                let limit = match ending {
                    Ending::Timeout => Duration::from_millis(u64::from(
                        crate::safety_controls::native::CONFIRM_TICK_MS,
                    )),
                    _ => CONFIRM_TIMEOUT,
                };
                let asking = open(None, &asked, Some(limit), &check, true, true)
                    .expect("the question opens");
                match ending {
                    Ending::No => {
                        let _ = PostMessageW(
                            Some(asking.window()),
                            WM_COMMAND,
                            WPARAM(NO_ID as usize),
                            LPARAM(0),
                        );
                    }
                    Ending::Yes => {
                        let _ = PostMessageW(
                            Some(asking.window()),
                            WM_COMMAND,
                            WPARAM(YES_ID as usize),
                            LPARAM(0),
                        );
                    }
                    Ending::Stop => {
                        stop.store(true, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(
                            u64::from(crate::safety_controls::native::CONFIRM_TICK_MS) + 50,
                        ));
                    }
                    Ending::Timeout => {
                        std::thread::sleep(Duration::from_millis(
                            u64::from(crate::safety_controls::native::CONFIRM_TICK_MS) + 50,
                        ));
                    }
                }
                asking.pump();
                assert!(!asking.is_open(), "{ending:?} closed it");
                assert!(asking.answer().is_some(), "{ending:?} decided");
                let next = open(None, &asked, Some(CONFIRM_TIMEOUT), &check, true, true)
                    .expect("the next question opens");
                assert_eq!(next.answer(), None, "{ending:?}: no answer carried");
                assert_eq!(
                    next.focused(),
                    Button::No,
                    "{ending:?}: No is focused again"
                );
            }
        }
    }

    #[test]
    fn the_real_window_answers_enter_and_escape_as_no() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let asked = question(Kind::Delete);
        unsafe {
            for key in [VK_RETURN, VK_ESCAPE] {
                let asking = open(None, &asked, Some(CONFIRM_TIMEOUT), &quiet(), true, true)
                    .expect("the question opens");
                let _ = PostMessageW(
                    Some(asking.window()),
                    WM_KEYDOWN,
                    WPARAM(key.0 as usize),
                    LPARAM(0),
                );
                asking.pump();
                assert_eq!(asking.answer(), Some(false), "{key:?} answered No");
                assert!(!asking.is_open(), "{key:?} closed it");
            }
        }
    }

    #[test]
    fn a_click_on_the_yes_button_approves() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let asking = unsafe {
            open(
                None,
                &question(Kind::Install),
                Some(CONFIRM_TIMEOUT),
                &quiet(),
                true,
                true,
            )
        }
        .expect("the question opens");
        unsafe {
            let _ = PostMessageW(
                Some(asking.window()),
                WM_COMMAND,
                WPARAM(YES_ID as usize),
                LPARAM(0),
            );
        }
        asking.pump();
        assert_eq!(asking.answer(), Some(true), "only an explicit Yes approves");
        assert!(!asking.is_open());
    }

    #[test]
    fn enter_is_no_even_with_the_yes_button_focused() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let mut asking = unsafe {
            open(
                None,
                &question(Kind::Send),
                Some(CONFIRM_TIMEOUT),
                &quiet(),
                true,
                true,
            )
        }
        .expect("the question opens");
        unsafe {
            let _ = PostMessageW(
                Some(asking.window()),
                WM_KEYDOWN,
                WPARAM(VK_TAB.0 as usize),
                LPARAM(0),
            );
        }
        asking.pump();
        assert_eq!(asking.focused(), Button::Yes, "Tab reached the Yes button");
        let enter = MSG {
            hwnd: asking.window(),
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_RETURN.0 as usize),
            ..Default::default()
        };
        assert!(asking.intercept(&enter), "the loop takes Enter");
        assert_eq!(asking.answer(), Some(false), "Enter on Yes is still No");
    }

    /// The real window painted into a DIB and saved as PNG, one per kind, for a
    /// reviewer to compare with the design preview.
    #[test]
    #[ignore = "draws real windows: the Windows CI job runs it with --ignored"]
    fn approval_dialog_renders_each_kind_as_png() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = Path::new("target").join("approval-dialog");
        std::fs::create_dir_all(&dir).expect("the render directory");
        for kind in Kind::ALL {
            let asking = unsafe {
                open(
                    None,
                    &question(kind),
                    Some(CONFIRM_TIMEOUT),
                    &quiet(),
                    true,
                    true,
                )
            }
            .expect("the question opens");
            let (width, height, rgba) = capture(&asking);
            write_png(
                &dir.join(format!("{}.png", kind_name(kind))),
                width,
                height,
                &rgba,
            );
            assert!(
                asking.is_open(),
                "{kind:?} stayed open while it was captured"
            );
        }
    }

    fn capture(asking: &Asking) -> (i32, i32, Vec<u8>) {
        unsafe {
            let mut client = RECT::default();
            GetClientRect(asking.window(), &mut client).expect("the client size");
            let (width, height) = (client.right, client.bottom);
            let screen = GetDC(Some(asking.window()));
            let memory = CreateCompatibleDC(Some(screen));
            let bitmap = CreateCompatibleBitmap(screen, width, height);
            let old = SelectObject(memory, bitmap.into());
            let _ = PrintWindow(asking.window(), memory, PW_CLIENTONLY);
            let mut origin = POINT::default();
            let _ = ClientToScreen(asking.window(), &mut origin);
            for (id, button) in [
                (NO_ID, asking.state.no_button),
                (YES_ID, asking.state.yes_button),
            ] {
                let mut rect = RECT::default();
                let _ = GetWindowRect(button, &mut rect);
                let saved = SaveDC(memory);
                let _ = SetViewportOrgEx(memory, rect.left - origin.x, rect.top - origin.y, None);
                let mut item = DRAWITEMSTRUCT {
                    CtlID: id as u32,
                    itemState: if id == NO_ID {
                        ODS_FOCUS
                    } else {
                        ODS_FLAGS::default()
                    },
                    hDC: memory,
                    rcItem: RECT {
                        right: rect.right - rect.left,
                        bottom: rect.bottom - rect.top,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                SendMessageW(
                    asking.window(),
                    WM_DRAWITEM,
                    Some(WPARAM(id as usize)),
                    Some(LPARAM(&mut item as *mut _ as isize)),
                );
                let _ = RestoreDC(memory, saved);
            }
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels = vec![0u8; (width * height * 4) as usize];
            let lines = GetDIBits(
                memory,
                bitmap,
                0,
                height as u32,
                Some(pixels.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            SelectObject(memory, old);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(memory);
            ReleaseDC(Some(asking.window()), screen);
            assert_eq!(lines, height, "every line of the picture was read");
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
            (width, height, pixels)
        }
    }

    fn write_png(path: &Path, width: i32, height: i32, rgba: &[u8]) {
        let file = std::fs::File::create(path).expect("the render file");
        let mut encoder =
            png::Encoder::new(std::io::BufWriter::new(file), width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("the png header");
        writer.write_image_data(rgba).expect("the png data");
    }

    use windows::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
            DIB_RGB_COLORS, DeleteDC, GetDIBits, RestoreDC, SaveDC, SetViewportOrgEx,
        },
        Storage::Xps::{PW_CLIENTONLY, PrintWindow},
    };
}
