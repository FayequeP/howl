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
    question::{Button, Dialog, Key, Metrics, Question, expired, wrap_action},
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
                EnableWindow, GetFocus, GetKeyState, IsWindowEnabled, SetActiveWindow, SetFocus,
                VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

/// The dialog's class, shared by the approval and the job question.
pub(super) const CLASS: PCWSTR = w!("HowlPCQuestion");
const TIMER: usize = 1;
#[cfg(test)]
thread_local! {
    static FAIL_TIMER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// SetTimer, with the documented zero return injectable by a test.
#[cfg(test)]
#[allow(non_snake_case)]
unsafe fn SetTimer(window: Option<HWND>, id: usize, delay: u32, callback: TIMERPROC) -> usize {
    if FAIL_TIMER.get() {
        return 0;
    }
    unsafe { windows::Win32::UI::WindowsAndMessaging::SetTimer(window, id, delay, callback) }
}
const NO_ID: i32 = 7;
const YES_ID: i32 = 6;
/// What a box closed by Esc reports, which the dialog answers as No.
const CANCEL_ID: i32 = 2;
/// Static text style: `&` is a literal character, not a mnemonic.
const SS_NOPREFIX: u32 = 0x0080;
/// The text controls: real windows, so MSAA and UIA can read what is painted.
const ACTION_ID: i32 = 10;
const REASON_ID: i32 = 11;
const RISK_ID: i32 = 12;
const NOTE_ID: i32 = 13;
const HELP_ID: i32 = 14;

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

/// What the action box says when the whole action cannot be shown: the question
/// then offers no consent at all.
const REFUSED: &str = "This action is too long to show in full, so Howl will not run it.";

/// An `0xRRGGBB` colour as GDI's `0x00BBGGRR`.
fn color(rgb: u32) -> u32 {
    ((rgb & 0xff) << 16) | (rgb & 0xff00) | (rgb >> 16)
}

/// The line under the buttons: how to answer, and the countdown when there is one.
/// A background question takes no keys, so it names the click instead.
fn help(question: &Question, limit: Option<Duration>, activates: bool) -> String {
    let mut help = if activates {
        question_help(question.kind.no(), limit)
    } else {
        super::background_help(question.kind.no(), limit)
    };
    if let Some(hint) = &question.hint {
        help = crate::live_session::prompt(&help, Some(hint));
    }
    help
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
    close: RECT,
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
    /// Whether the whole action fits on screen before it is approved.
    reviewable: bool,
    /// The work area's height, which the dialog never grows past.
    room: i32,
}

impl Layout {
    /// The layout for the whole action when it fits, and for the refusal when it
    /// cannot be shown in full.
    fn measure(
        metrics: &Metrics,
        fonts: &Fonts,
        question: &Question,
        limit: Option<Duration>,
        activates: bool,
        action: &str,
        dc: HDC,
    ) -> Self {
        let mut layout = Self::build(metrics, fonts, question, limit, activates, action, dc);
        if layout.height == layout.room {
            layout = Self::build(metrics, fonts, question, limit, activates, REFUSED, dc);
            layout.reviewable = false;
        }
        layout
    }

    fn build(
        metrics: &Metrics,
        fonts: &Fonts,
        question: &Question,
        limit: Option<Duration>,
        activates: bool,
        action: &str,
        dc: HDC,
    ) -> Self {
        unsafe {
            let mut layout = Self {
                reviewable: true,
                caption: RECT {
                    right: metrics.width,
                    bottom: metrics.caption,
                    ..Default::default()
                },
                ..Default::default()
            };
            if !activates {
                layout.close = RECT {
                    left: metrics.width - metrics.pad - metrics.close_width(),
                    top: (metrics.caption - metrics.close) / 2,
                    right: metrics.width - metrics.pad,
                    bottom: (metrics.caption + metrics.close) / 2,
                };
            }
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
            if question.action.is_some() {
                // The height the control really needs for this text and font.
                let _ = action;
                let height = measure(dc, fonts.mono, metrics.action_width(), action);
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
            let help = help(question, limit, activates);
            let height = measure(dc, fonts.small, width, &help)
                .clamp(metrics.small_line, 6 * metrics.small_line);
            layout.help = RECT {
                left: metrics.pad,
                top: y,
                right: metrics.pad + width,
                bottom: y + height,
            };
            y += height + metrics.pad;
            let room = work_area().bottom - work_area().top;
            let room = room.max(metrics.buttons_height() + metrics.caption);
            layout.room = room;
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
    /// The Close control of a background question, which declines without focus.
    close_button: HWND,
    /// The owner this dialog disabled, given back before it closes.
    owner: Option<HWND>,
}

/// An open question window. Dropping it closes the window and gives the owner back.
pub struct Asking {
    window: HWND,
    state: Box<State>,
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
        let Some(key) = key_of(message.message, message.wParam) else {
            return false;
        };
        let keyed = answer_key(
            &mut self.state.dialog,
            key,
            self.state.no_button,
            self.state.yes_button,
        );
        if matches!(key, Key::Tab | Key::ShiftTab) {
            self.focus();
        }
        if let Some(yes) = keyed {
            answer(&mut self.state, Some(yes));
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
        unsafe { dismiss(self.window) };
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
            if let Some(owner) = self.state.owner {
                let _ = EnableWindow(owner, true);
            }
            if IsWindow(Some(self.window)).as_bool() {
                let _ = DestroyWindow(self.window);
            }
        }
    }
}

/// Closes the dialog, giving back the owner it disabled first: Windows activates
/// the owner of a destroyed dialog, and would take another window when the owner
/// is still disabled.
unsafe fn dismiss(window: HWND) {
    unsafe {
        if let Some(state) = state(window)
            && let Some(owner) = state.owner
        {
            let _ = EnableWindow(owner, true);
        }
        let _ = DestroyWindow(window);
    }
}

/// Records an answer, unless the countdown ran out: a late answer is no answer.
fn answer(state: &mut State, yes: Option<bool>) {
    if expired(state.started, state.limit, Instant::now()) {
        state.dialog.cancel();
    } else if let Some(yes) = yes {
        state
            .dialog
            .click(if yes { Button::Yes } else { Button::No });
    }
}

fn key_of(message: u32, key: WPARAM) -> Option<Key> {
    match key.0 as u16 {
        key if key == VK_RETURN.0 => Some(Key::Enter),
        key if key == VK_ESCAPE.0 => Some(Key::Escape),
        key if key == VK_TAB.0 => {
            let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
            Some(if shift { Key::ShiftTab } else { Key::Tab })
        }
        // Alt+Space opens the window menu: a system shortcut is never consent.
        key if key == VK_SPACE.0 && message == WM_KEYDOWN => Some(Key::Space),
        _ => None,
    }
}

/// Answers one key. Space presses the button that really has the focus: the ring is
/// painted from the OS focus, so the answer follows the same one, and an unknown
/// focus approves nothing.
fn answer_key(dialog: &mut Dialog, key: Key, no: HWND, yes: HWND) -> Option<bool> {
    if key == Key::Space {
        let focus = unsafe { GetFocus() };
        if focus == yes {
            dialog.focus(Button::Yes);
        } else if focus == no {
            dialog.focus(Button::No);
        } else {
            return None;
        }
    }
    dialog.key(key)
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
        let width = metrics.action_width();
        let action = question
            .action
            .as_deref()
            .map(|action| {
                let measure_text = |text: &str| text_extent(screen, fonts.mono, text);
                wrap_action(action, &measure_text, width).join("\r\n")
            })
            .unwrap_or_default();
        let layout = Layout::measure(
            &metrics, &fonts, question, limit, activates, &action, screen,
        );
        ReleaseDC(None, screen);
        let mut state = Box::new(State {
            question: question.clone(),
            metrics,
            dialog: if layout.reviewable {
                Dialog::default()
            } else {
                Dialog::unreviewable()
            },
            started: Instant::now(),
            limit,
            left: limit.map_or(0, |limit| seconds_left(Duration::ZERO, limit)),
            stop: stop.clone(),
            fonts,
            layout,
            no_button: HWND::default(),
            yes_button: HWND::default(),
            close_button: HWND::default(),
            owner: None,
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
            if !state.dialog.reviewable() {
                let _ = EnableWindow(state.yes_button, false);
            }
            if !activates {
                state.close_button = button(window, instance, layout.close, "Close", CANCEL_ID)?;
            }
            let help = help(&state.question, limit, activates);
            let action = if layout.reviewable {
                action.clone()
            } else {
                REFUSED.to_owned()
            };
            for (id, rect, value) in [
                (ACTION_ID, layout.action_text, Some(action)),
                (REASON_ID, layout.reason, state.question.reason.clone()),
                (RISK_ID, layout.risk, Some(RISK_TAIL.to_owned())),
                (NOTE_ID, layout.note, state.question.note.clone()),
                (HELP_ID, layout.help, Some(help)),
            ] {
                if let Some(value) = value
                    && !value.is_empty()
                {
                    let text = label(window, instance, rect, &value, id)?;
                    let font = match id {
                        ACTION_ID => state.fonts.mono,
                        REASON_ID => state.fonts.bold,
                        _ => state.fonts.small,
                    };
                    SendMessageW(
                        text,
                        WM_SETFONT,
                        Some(WPARAM(font.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }
            }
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
            if let Some(owner) = owner
                && IsWindowEnabled(owner).as_bool()
            {
                state.owner = Some(owner);
                let _ = EnableWindow(owner, false);
            }
        }
        if limit.is_some()
            && SetTimer(
                Some(window),
                TIMER,
                crate::safety_controls::native::CONFIRM_TICK_MS,
                None,
            ) == 0
        {
            // No timer means the countdown could never close it: fail closed.
            if let Some(owner) = state.owner {
                let _ = EnableWindow(owner, true);
            }
            let _ = DestroyWindow(window);
            return None;
        }
        Some(Asking { window, state })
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

/// A text control the accessibility APIs can read, painted transparently over the
/// dialog's own background.
unsafe fn label(
    parent: HWND,
    instance: HINSTANCE,
    rect: RECT,
    value: &str,
    id: i32,
) -> Option<HWND> {
    unsafe {
        let text: Vec<u16> = value.encode_utf16().chain([0]).collect();
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR(text.as_ptr()),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_NOPREFIX),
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
            WM_CTLCOLORSTATIC => {
                let dc = HDC(wparam.0 as *mut _);
                let id = GetDlgCtrlID(HWND(lparam.0 as *mut _));
                let ink = match id {
                    REASON_ID | ACTION_ID => INK,
                    _ => INK_2,
                };
                let _ = SetTextColor(dc, COLORREF(color(ink)));
                let _ = SetBkMode(dc, TRANSPARENT);
                LRESULT(0)
            }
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
                    answer(state, Some(yes));
                }
                dismiss(window);
                LRESULT(0)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if let Some(key) = key_of(message, wparam)
                    && let Some(state) = state(window)
                {
                    let keyed =
                        answer_key(&mut state.dialog, key, state.no_button, state.yes_button);
                    if matches!(key, Key::Tab | Key::ShiftTab) {
                        let button = match state.dialog.focused() {
                            Button::No => state.no_button,
                            Button::Yes => state.yes_button,
                        };
                        let _ = SetFocus(Some(button));
                    }
                    if let Some(yes) = keyed {
                        answer(state, Some(yes));
                        dismiss(window);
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
                        dismiss(window);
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
                dismiss(window);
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
        let focused = item.itemState.0 & ODS_FOCUS.0 != 0;
        let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
        if item.CtlID as i32 == CANCEL_ID {
            paint_close(item.hDC, item.rcItem, focused, pressed, &state.fonts);
            return;
        }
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
            focused,
            pressed,
            &state.fonts,
        );
    }
}

/// The Close control of a background question: a quiet chip, not the No button.
unsafe fn paint_close(dc: HDC, rect: RECT, focused: bool, pressed: bool, fonts: &Fonts) {
    unsafe {
        rounded(dc, rect, 4, if pressed { PRESSED_LIGHT } else { SURFACE });
        frame(dc, rect, 4, LINE_ON_BG);
        if focused {
            frame(dc, inset(rect, 2), 3, CREAM);
        }
        text(
            dc,
            fonts.small,
            INK_2,
            rect,
            "Close",
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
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

        if state.question.action.is_some() {
            rounded(dc, layout.action, 4, SUNK);
        }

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

/// How wide `value` is drawn in `font`.
unsafe fn text_extent(dc: HDC, font: HFONT, value: &str) -> i32 {
    unsafe {
        use windows::Win32::Foundation::SIZE;
        use windows::Win32::Graphics::Gdi::GetTextExtentPoint32W;
        let wide: Vec<u16> = value.encode_utf16().collect();
        let mut size = SIZE::default();
        let old = SelectObject(dc, font.into());
        let _ = GetTextExtentPoint32W(dc, &wide, &mut size);
        SelectObject(dc, old);
        size.cx
    }
}

/// The work area of the primary screen.
fn work_area() -> RECT {
    let mut work = RECT::default();
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    work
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

    #[test]
    fn space_after_cancelled_click_never_approves_with_no_focused() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        unsafe {
            let mut asking = open(
                None,
                &question(Kind::Pay),
                Some(CONFIRM_TIMEOUT),
                &quiet(),
                true,
                true,
            )
            .expect("the question opens");
            let (no, yes) = (asking.state.no_button, asking.state.yes_button);
            assert_eq!(GetFocus(), no, "No starts focused");
            let tab = MSG {
                hwnd: no,
                message: WM_KEYDOWN,
                wParam: WPARAM(VK_TAB.0 as usize),
                ..Default::default()
            };
            assert!(asking.intercept(&tab), "the loop takes Tab");
            assert_eq!(GetFocus(), yes, "Tab moved the real focus");
            // A press on No that is dragged off and released takes the focus
            // without clicking the button.
            SendMessageW(
                no,
                WM_LBUTTONDOWN,
                Some(WPARAM(1)),
                Some(LPARAM(0x00040004)),
            );
            SendMessageW(no, WM_MOUSEMOVE, Some(WPARAM(1)), Some(LPARAM(0x00400004)));
            SendMessageW(no, WM_LBUTTONUP, Some(WPARAM(0)), Some(LPARAM(0x00400004)));
            asking.pump();
            assert!(asking.is_open(), "the cancelled press clicked nothing");
            assert_eq!(asking.answer(), None);
            assert_eq!(GetFocus(), no, "No has the real focus");
            let space = MSG {
                hwnd: no,
                message: WM_KEYDOWN,
                wParam: WPARAM(VK_SPACE.0 as usize),
                ..Default::default()
            };
            assert!(asking.intercept(&space), "the loop takes Space");
            assert_eq!(
                asking.answer(),
                Some(false),
                "Space presses the button that really has the focus"
            );
        }
    }

    #[test]
    fn alt_space_is_not_consent() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        unsafe {
            let mut asking = open(
                None,
                &question(Kind::Pay),
                Some(CONFIRM_TIMEOUT),
                &quiet(),
                true,
                true,
            )
            .expect("the question opens");
            let tab = MSG {
                hwnd: asking.state.no_button,
                message: WM_KEYDOWN,
                wParam: WPARAM(VK_TAB.0 as usize),
                ..Default::default()
            };
            assert!(asking.intercept(&tab), "the Yes button is focused");
            // Alt+Space opens the window menu: it reaches the dialog as a system key.
            let alt_space = MSG {
                hwnd: asking.state.yes_button,
                message: WM_SYSKEYDOWN,
                wParam: WPARAM(VK_SPACE.0 as usize),
                lParam: LPARAM(0x20390001),
                ..Default::default()
            };
            assert!(
                !asking.intercept(&alt_space),
                "a system shortcut is not the dialog's key"
            );
            assert_eq!(asking.answer(), None, "Alt+Space approved nothing");
            assert!(asking.is_open());
        }
    }

    #[test]
    fn a_job_question_fails_closed_when_its_timer_cannot_be_made() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let check = StopCheck::job(Arc::new(AtomicBool::new(false)));
        FAIL_TIMER.set(true);
        let job = unsafe {
            open(
                None,
                &question(Kind::Send),
                Some(CONFIRM_TIMEOUT),
                &check,
                false,
                false,
            )
        };
        FAIL_TIMER.set(false);
        assert!(job.is_none(), "a question that cannot time out never opens");
        assert!(
            unsafe { FindWindowW(CLASS, None) }.is_err(),
            "no window is left behind"
        );
    }

    #[test]
    fn dismissing_owned_question_restores_owner_activation() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, IsWindowEnabled};
        unsafe extern "system" fn plain(
            window: HWND,
            message: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            unsafe { DefWindowProcW(window, message, wparam, lparam) }
        }
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None).unwrap().0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(plain),
                hInstance: instance,
                lpszClassName: w!("HowlPCOwnerTest"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let make = |title: PCWSTR| {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("HowlPCOwnerTest"),
                    title,
                    WS_OVERLAPPED | WS_VISIBLE,
                    0,
                    0,
                    100,
                    100,
                    None,
                    None,
                    Some(instance),
                    None,
                )
                .unwrap()
            };
            let owner = make(w!("owner"));
            let other = make(w!("other"));
            let _ = SetForegroundWindow(owner);
            let _ = SetActiveWindow(owner);
            let asking = open(
                Some(owner),
                &question(Kind::Send),
                Some(CONFIRM_TIMEOUT),
                &quiet(),
                true,
                true,
            )
            .expect("the question opens");
            assert!(
                !IsWindowEnabled(owner).as_bool(),
                "the owner waits disabled"
            );
            let _ = PostMessageW(
                Some(asking.window()),
                WM_COMMAND,
                WPARAM(NO_ID as usize),
                LPARAM(0),
            );
            asking.pump();
            assert!(
                IsWindowEnabled(owner).as_bool(),
                "the owner is given back before the dialog goes"
            );
            assert_eq!(GetActiveWindow(), owner, "and takes activation back");
            let _ = DestroyWindow(owner);
            let _ = DestroyWindow(other);
        }
    }

    #[test]
    fn background_question_only_advertises_working_controls() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        unsafe {
            let job = open(
                None,
                &question(Kind::Send),
                Some(CONFIRM_TIMEOUT),
                &quiet(),
                false,
                false,
            )
            .expect("the job question opens");
            let mut text = [0u16; 512];
            let control = GetDlgItem(Some(job.window()), HELP_ID).expect("the help control");
            let length = GetWindowTextW(control, &mut text);
            let help = String::from_utf16_lossy(&text[..length as usize]);
            assert!(!help.contains("Enter"), "{help}");
            assert!(!help.contains("Esc"), "{help}");
            assert!(help.contains("Don't send"), "{help}");
            assert!(help.contains("30 seconds"), "{help}");
        }
    }

    thread_local! {
        /// The window in front each time this thread was sent a message.
        static FRONTS: std::cell::RefCell<Vec<HWND>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    unsafe extern "system" fn note_front(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        unsafe {
            FRONTS.with_borrow_mut(|fronts| fronts.push(GetForegroundWindow()));
            CallNextHookEx(None, code, wparam, lparam)
        }
    }

    /// The hook, removed when dropped.
    struct Hook(HHOOK);

    impl Drop for Hook {
        fn drop(&mut self) {
            let _ = unsafe { UnhookWindowsHookEx(self.0) };
        }
    }

    /// The user's text box on its own thread. Dropping it closes the window and waits for
    /// the thread, so neither outlives a failed check.
    struct TextBox {
        thread: u32,
        user: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for TextBox {
        fn drop(&mut self) {
            let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
            if let Some(user) = self.user.take() {
                let _ = user.join();
            }
        }
    }

    /// Opens a question over a text box the user is in and clicks it away. Returns its
    /// answer and whether the question was ever in front. A window that takes the front
    /// is sent messages while it has it, so even a brief turn there is seen, and only the
    /// question's own turn counts: other windows may come and go.
    fn close_over_a_text_box(activates: bool) -> (Option<bool>, bool) {
        use windows::Win32::{
            System::Threading::GetCurrentThreadId, UI::Input::KeyboardAndMouse::GetActiveWindow,
        };
        let (opened, text_box) = std::sync::mpsc::channel();
        // Its own thread, like another app: activating a window here cannot move it.
        let user = std::thread::spawn(move || unsafe {
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                100,
                100,
                None,
                None,
                None,
                None,
            )
            .expect("the text box opens");
            opened
                .send((window.0 as isize, GetCurrentThreadId()))
                .unwrap();
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                DispatchMessageW(&message);
            }
            let _ = DestroyWindow(window);
        });
        let Ok((text_box, thread)) = text_box.recv() else {
            std::panic::resume_unwind(user.join().unwrap_err());
        };
        let _user = TextBox {
            thread,
            user: Some(user),
        };
        let text_box = HWND(text_box as *mut _);
        unsafe {
            let started = Instant::now();
            while GetForegroundWindow() != text_box {
                assert!(
                    started.elapsed() < Duration::from_secs(2),
                    "the text box comes to the front"
                );
                let _ = SetForegroundWindow(text_box);
                std::thread::sleep(Duration::from_millis(5));
            }
            FRONTS.take();
            let _hook = Hook(
                SetWindowsHookExW(WH_CALLWNDPROC, Some(note_front), None, GetCurrentThreadId())
                    .expect("the message hook"),
            );
            let asking = open(
                None,
                &question(Kind::Send),
                Some(CONFIRM_TIMEOUT),
                &quiet(),
                activates,
                false,
            )
            .expect("the question opens");
            let button = if activates {
                asking.state.no_button
            } else {
                asking.state.close_button
            };
            assert!(!button.is_invalid(), "the question offers a way out");
            assert_eq!(
                GetActiveWindow() == asking.window(),
                activates,
                "only an approval opens active"
            );
            let _ = PostMessageW(Some(button), BM_CLICK, WPARAM(0), LPARAM(0));
            asking.pump();
            assert!(!asking.is_open(), "the click closed it");
            (asking.answer(), FRONTS.take().contains(&asking.window()))
        }
    }

    #[test]
    fn job_close_declines_without_activation() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let (answer, in_front) = close_over_a_text_box(false);
        assert_eq!(answer, Some(false), "Close declines");
        assert!(!in_front, "a job question never takes the front");
        let (_, in_front) = close_over_a_text_box(true);
        assert!(in_front, "an approval does, so taking the front is seen");
    }

    #[test]
    fn two_long_delete_targets_render_differently() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let render = |suffix: &str| unsafe {
            let asked = Question::of(Kind::Delete)
                .action(format!("Delete {} {suffix}", "annual report ".repeat(48)));
            let asking = open(None, &asked, Some(CONFIRM_TIMEOUT), &quiet(), true, true)
                .expect("the question opens");
            let (width, height, pixels) = capture(&asking);
            (width, height, pixels)
        };
        let draft = render("Draft");
        let final_ = render("Final");
        assert_ne!(
            draft.2, final_.2,
            "two distinct deletion targets produced identical dialogs"
        );
    }

    #[test]
    fn a_live_hint_fits_the_painted_help() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        unsafe {
            let mut asked = question(Kind::Send);
            asked.add_hint(crate::live_session::ANSWER_ON_SCREEN);
            let asking = open(None, &asked, Some(CONFIRM_TIMEOUT), &quiet(), true, true)
                .expect("the question opens");
            let state = &asking.state;
            let line = help(&state.question, state.limit, true);
            let dc = GetDC(None);
            let measured = measure(dc, state.fonts.small, state.metrics.text_width(), &line);
            let painted = state.layout.help.bottom - state.layout.help.top;
            ReleaseDC(None, dc);
            assert!(
                painted >= measured,
                "the hint is clipped: {measured} px of text in {painted} px: {line:?}"
            );
        }
    }

    #[test]
    fn the_approval_exposes_its_action_and_risk_to_accessibility() {
        use windows::{
            Win32::{
                System::{
                    Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
                    Variant::VARIANT,
                },
                UI::Accessibility::{AccessibleObjectFromWindow, IAccessible},
            },
            core::{BOOL, Interface},
        };
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
            unsafe {
                let names = &mut *(param.0 as *mut Vec<String>);
                let mut raw = std::ptr::null_mut();
                if AccessibleObjectFromWindow(
                    hwnd,
                    OBJID_CLIENT.0 as u32,
                    &IAccessible::IID,
                    &mut raw,
                )
                .is_ok()
                    && !raw.is_null()
                {
                    let acc = IAccessible::from_raw(raw);
                    if let Ok(name) = acc.get_accName(&VARIANT::from(0i32)) {
                        names.push(name.to_string());
                    }
                }
                BOOL(1)
            }
        }
        unsafe fn names(hwnd: HWND) -> Vec<String> {
            let mut result = Vec::<String>::new();
            let param = LPARAM(&mut result as *mut _ as isize);
            unsafe {
                let _ = visit(hwnd, param);
                let _ = EnumChildWindows(Some(hwnd), Some(visit), param);
            }
            result
        }
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let approval = open(
                None,
                &question(Kind::Send),
                Some(CONFIRM_TIMEOUT),
                &quiet(),
                true,
                true,
            )
            .expect("the approval opens");
            let job = open(
                None,
                &question(Kind::Send),
                Some(CONFIRM_TIMEOUT),
                &quiet(),
                false,
                false,
            )
            .expect("the job question opens");
            let approval_names = names(approval.window());
            let job_names = names(job.window());
            drop(job);
            drop(approval);
            CoUninitialize();
            for names in [&approval_names, &job_names] {
                eprintln!("names: {names:?}");
                assert!(
                    names.iter().any(|name| name.contains("Inbox - Mail")),
                    "the exact action is readable: {names:?}"
                );
                assert!(
                    names.iter().any(|name| name.contains("may send")),
                    "the risk is readable: {names:?}"
                );
                assert!(
                    names.iter().any(|name| name == "Don't send"),
                    "the No button keeps its name: {names:?}"
                );
            }
        }
    }

    /// Opens `asked` for real: the native action text must be the whole action, every
    /// line must be inside its control, and a Yes click must approve. Returns the
    /// native text and whether it did.
    fn review(asked: &Question) -> (String, bool) {
        unsafe {
            let asking = open(None, asked, Some(CONFIRM_TIMEOUT), &quiet(), true, true)
                .expect("the question opens");
            assert!(
                asking.state.dialog.reviewable(),
                "the whole action fits: {:?}",
                asked.action
            );
            let control = GetDlgItem(Some(asking.window()), ACTION_ID).expect("the action control");
            let mut text = vec![0u16; 64 * 1024];
            let length = GetWindowTextW(control, &mut text);
            let native = String::from_utf16_lossy(&text[..length as usize]);
            let expected = asked.action.clone().expect("an action");
            assert_eq!(
                native.replace("\r\n", ""),
                expected,
                "the native text is the whole action"
            );
            let mut rect = RECT::default();
            GetClientRect(control, &mut rect).expect("the action control's size");
            let dc = GetDC(None);
            let measured = measure(
                dc,
                asking.state.fonts.mono,
                asking.state.metrics.action_width(),
                &native,
            );
            ReleaseDC(None, dc);
            assert!(
                rect.bottom >= measured,
                "every line is inside the control: {} of {measured}",
                rect.bottom
            );
            let _ = PostMessageW(
                Some(asking.window()),
                WM_COMMAND,
                WPARAM(YES_ID as usize),
                LPARAM(0),
            );
            asking.pump();
            (native, asking.answer() == Some(true))
        }
    }

    #[test]
    fn deletion_targets_differing_in_the_middle_are_reviewable() {
        use crate::{
            activity_log::Typed, shell::ConfirmationDetail, skills_confirm::SavedStepQuestion,
        };
        use howlpc::{
            actions::contract::Operation,
            safety::contract::Impact,
            skills::{replay::Confirmation, task::Description},
            uia::contract::Role,
        };
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let target = |mark: &str| {
            format!(
                "{} {mark} {}",
                "quarterly report ".repeat(30),
                "for the archive ".repeat(20)
            )
        };
        let replay = |mark: &str| {
            SavedStepQuestion {
                task: "weekly invoices".into(),
                request: Confirmation {
                    step: 0,
                    description: Description::default().words(format!("Delete {}", target(mark))),
                    impact: Impact::Delete,
                    value: None,
                },
                typed: Typed::default(),
                reply: std::sync::mpsc::channel().0,
            }
            .dialog()
        };
        let foreground = |mark: &str| {
            crate::windows::confirmation_question(
                "Inbox - Mail",
                &ConfirmationDetail {
                    earlier: Default::default(),
                    impact: Impact::Delete,
                    target: target(mark),
                    role: Role::Button,
                    operation: Operation::Invoke,
                    clause: String::new(),
                    remaining: String::new(),
                    clarification: None,
                    gesture: None,
                    typed: Typed::default(),
                },
            )
            .expect("the foreground question")
        };
        let check = |path: &str, left: &str, right: &str, build: &dyn Fn(&str) -> Question| {
            let (left_text, left_ok) = review(&build(left));
            let (right_text, right_ok) = review(&build(right));
            assert_ne!(left_text, right_text, "{path}: {left} vs {right}");
            assert!(
                left_ok && right_ok,
                "{path}: both are reviewable and take a Yes"
            );
        };
        for (left, right) in [
            ("staging", "production"),
            ("LEGAL HOLD", "OLD EXPORT"),
            ("a b", "a  b"),
        ] {
            check("replay", left, right, &replay);
            check("foreground", left, right, &foreground);
        }
    }

    #[test]
    fn an_unreviewable_action_cannot_be_approved() {
        use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let asked = Question::of(Kind::Delete).action("x".repeat(200_000));
        unsafe {
            let asking = open(None, &asked, Some(CONFIRM_TIMEOUT), &quiet(), true, true)
                .expect("the question opens");
            assert!(
                !asking.state.dialog.reviewable(),
                "it cannot be shown in full"
            );
            let control = GetDlgItem(Some(asking.window()), ACTION_ID).expect("the action control");
            let mut text = [0u16; 256];
            let length = GetWindowTextW(control, &mut text);
            assert_eq!(
                String::from_utf16_lossy(&text[..length as usize]),
                REFUSED,
                "it says why"
            );
            assert!(
                !IsWindowEnabled(asking.state.yes_button).as_bool(),
                "Yes is not offered"
            );
            let _ = PostMessageW(
                Some(asking.window()),
                WM_COMMAND,
                WPARAM(YES_ID as usize),
                LPARAM(0),
            );
            asking.pump();
            assert_eq!(asking.answer(), Some(false), "nothing approves it");
            assert!(!asking.is_open());
        }
    }

    /// Opens a Delete question for `action`: either the whole action is inside its
    /// control - the height the real font needs, not a line count - and a Yes click
    /// approves, or it refuses consent. Returns whether it was reviewable and its
    /// pixels.
    fn backup_review(action: &str) -> (bool, Vec<u8>) {
        use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        let asked = Question::of(Kind::Delete).action(action);
        unsafe {
            let asking = open(None, &asked, Some(CONFIRM_TIMEOUT), &quiet(), true, true)
                .expect("the question opens");
            let pixels = capture(&asking).2;
            if !asking.state.dialog.reviewable() {
                assert!(
                    !IsWindowEnabled(asking.state.yes_button).as_bool(),
                    "{action}: no consent is offered"
                );
                let _ = PostMessageW(
                    Some(asking.window()),
                    WM_COMMAND,
                    WPARAM(YES_ID as usize),
                    LPARAM(0),
                );
                asking.pump();
                assert_eq!(
                    asking.answer(),
                    Some(false),
                    "{action}: nothing approves it"
                );
                return (false, pixels);
            }
            let control = GetDlgItem(Some(asking.window()), ACTION_ID).expect("the action control");
            let mut text = vec![0u16; 64 * 1024];
            let length = GetWindowTextW(control, &mut text);
            let native = String::from_utf16_lossy(&text[..length as usize]);
            assert_eq!(
                native.replace("\r\n", ""),
                action,
                "the native text is the whole action"
            );
            let mut rect = RECT::default();
            GetClientRect(control, &mut rect).expect("the action control's size");
            let dc = GetDC(None);
            let measured = measure(
                dc,
                asking.state.fonts.mono,
                asking.state.metrics.action_width(),
                &native,
            );
            ReleaseDC(None, dc);
            eprintln!(
                "PROBE {:?} height={} measured={measured}",
                &native[..40.min(native.len())],
                rect.bottom
            );
            assert!(
                rect.bottom >= measured,
                "{action}: every line is inside the control: {} of {measured}",
                rect.bottom
            );
            let _ = PostMessageW(
                Some(asking.window()),
                WM_COMMAND,
                WPARAM(YES_ID as usize),
                LPARAM(0),
            );
            asking.pump();
            assert_eq!(asking.answer(), Some(true), "{action}: a Yes is taken");
            (true, pixels)
        }
    }

    /// Either both actions are shown whole and look different, or both decline.
    fn backup_pair(left: &str, right: &str) -> bool {
        let (left_shown, left_pixels) = backup_review(left);
        let (right_shown, right_pixels) = backup_review(right);
        assert_eq!(left_shown, right_shown, "both are shown or both decline");
        if left_shown {
            assert_ne!(
                left_pixels, right_pixels,
                "the distinguishing end is painted"
            );
        }
        left_shown
    }

    #[test]
    fn ascii_backup_suffix_is_visible_or_refused() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(
            backup_pair("Delete us.bak", "Delete eu.bak"),
            "a short action is reviewable"
        );
        let prefix =
            "Delete C:\\BACKUPS\\QUARTERLY FINANCE ARCHIVE 2026\\WORLDWIDE MARKETING OVERVIEW ";
        assert!(
            backup_pair(&format!("{prefix}us.bak"), &format!("{prefix}eu.bak")),
            "the backup's own name is reviewable"
        );
    }

    /// A separator at the end of a measured line is carried onto the next line, so
    /// two targets that differ only by it paint differently - or neither approves.
    #[test]
    fn wrap_boundary_space_stays_visible_or_approval_is_refused() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(
            backup_pair("Delete us.bak", "Delete eu.bak"),
            "a short pair is reviewable"
        );
        let metrics = Metrics::at_dpi(unsafe { GetDpiForSystem() });
        let fonts = Fonts::create(&metrics);
        let dc = unsafe { GetDC(None) };
        let width = metrics.action_width();
        let fits = |text: &str| unsafe { text_extent(dc, fonts.mono, text) } <= width;
        // The run length at which the separator fits at the end of the line but
        // the glyph after it does not: without carrying the space, the two
        // targets below paint identically.
        let boundary = |fill: char, next: &str| {
            (1..200).find(|n| {
                let run = fill.to_string().repeat(*n);
                fits(&format!("Delete {run} ")) && !fits(&format!("Delete {run} {next}"))
            })
        };
        let ascii = boundary('W', "A");
        let wide = boundary('営', "年");
        unsafe { ReleaseDC(None, dc) };
        assert!(
            wide.is_some(),
            "a wide glyph is wider than a space at some run length"
        );
        for (fill, next, n) in [('W', "A", ascii), ('営', "年", wide)] {
            let Some(n) = n else { continue };
            let run = fill.to_string().repeat(n);
            assert!(
                backup_pair(
                    &format!("Delete {run}{next}.pdf"),
                    &format!("Delete {run} {next}.pdf")
                ),
                "{fill} at {n}: the separator is painted or the approval is refused"
            );
        }
    }

    #[test]
    fn wide_backup_suffix_is_visible_or_refused() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(
            backup_pair("Delete 削除 A", "Delete 削除 B"),
            "a short wide action is reviewable"
        );
        let prefix =
            "Delete 日本営業本部東京支店月次売上報告書令和八年十二月確定版バックアップ ".repeat(2);
        assert!(
            backup_pair(&format!("{prefix}A"), &format!("{prefix}B")),
            "the wide backup's own name is reviewable"
        );
    }

    /// The real clear-log question: it counts down like every other approval, and a
    /// click after the deadline keeps the log.
    #[test]
    #[ignore = "waits out the real 30 s deadline: the Windows CI job runs it with --ignored"]
    fn clear_log_expires_and_rejects_a_late_click() {
        use std::sync::atomic::AtomicU32;
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        static TICKS: AtomicU32 = AtomicU32::new(0);
        unsafe extern "system" fn late(_: HWND, _: u32, _: usize, _: u32) {
            unsafe {
                let Ok(window) = FindWindowW(CLASS, None) else {
                    return;
                };
                let state = state(window).unwrap();
                if TICKS.fetch_add(1, Ordering::SeqCst) == 0 {
                    assert_eq!(state.limit, Some(CONFIRM_TIMEOUT));
                    assert!(state.left > 0, "the caption starts at {} s", state.left);
                    assert!(
                        question_help(state.question.kind.no(), state.limit)
                            .contains("No answer in 30 seconds"),
                    );
                    // Keep it open past its deadline, so only the answer check can
                    // refuse the late click.
                    let _ = KillTimer(Some(window), TIMER);
                    return;
                }
                if state.started.elapsed() < Duration::from_secs(31) {
                    return;
                }
                let _ = PostMessageW(Some(state.yes_button), BM_CLICK, WPARAM(0), LPARAM(0));
            }
        }
        unsafe {
            let timer = SetTimer(None, 0, 500, Some(late));
            assert_ne!(timer, 0);
            let clear = crate::safety_controls::native::confirm_clear(HWND::default());
            let _ = KillTimer(None, timer);
            assert!(!clear, "a click after the deadline keeps the log");
        }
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
            let asked = match kind {
                Kind::Clear => Question::of(kind),
                _ => question(kind),
            };
            let asking = unsafe { open(None, &asked, Some(CONFIRM_TIMEOUT), &quiet(), true, true) }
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

    unsafe extern "system" fn print_child(hwnd: HWND, param: LPARAM) -> windows::core::BOOL {
        unsafe {
            let (dc, origin) = &mut *(param.0 as *mut (HDC, POINT));
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_err() {
                return windows::core::BOOL(1);
            }
            let child = GetDC(Some(hwnd));
            let _ = BitBlt(
                *dc,
                rect.left - origin.x,
                rect.top - origin.y,
                rect.right - rect.left,
                rect.bottom - rect.top,
                Some(child),
                0,
                0,
                SRCCOPY,
            );
            ReleaseDC(Some(hwnd), child);
            windows::core::BOOL(1)
        }
    }

    fn capture(asking: &Asking) -> (i32, i32, Vec<u8>) {
        // Let the child controls paint themselves before they are copied.
        asking.pump();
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
            // PrintWindow leaves out the child controls, so each prints itself.
            let mut pass = (memory, origin);
            let _ = EnumChildWindows(
                Some(asking.window()),
                Some(print_child),
                LPARAM(&mut pass as *mut _ as isize),
            );
            origin = pass.1;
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
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap,
            CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, GetDIBits, RestoreDC, SRCCOPY, SaveDC,
            SetViewportOrgEx,
        },
        Storage::Xps::{PW_CLIENTONLY, PrintWindow},
    };
}
