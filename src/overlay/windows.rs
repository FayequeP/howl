#![allow(unsafe_code)]

use std::{
    cell::RefCell,
    io,
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, w},
};

use super::{
    companion::keyed_pixels,
    contract::{Hint, HintKind, Overlay, TargetRect, WolfState},
    layout::{BORDER, Layout, WOLF_SIZE, layout},
};

const UPDATE_HINT: u32 = WM_APP + 1;
const RESULT_EXPIRY_MS: u32 = 3500;
const COLOR_KEY: COLORREF = COLORREF(0x00ff00ff);
const CLASS: windows::core::PCWSTR = w!("ZiplineActionHint");
/// Space between the label's edges and its text.
const LABEL_PADDING: i32 = 12;

struct DisplayHint {
    kind: HintKind,
    wolf: WolfState,
    text: Vec<u16>,
    target: Option<TargetRect>,
}

enum Update {
    Show(DisplayHint),
    Hide,
}

impl Update {
    fn expiry_ms(&self) -> Option<u32> {
        match self {
            Self::Show(hint) if hint.kind == HintKind::Result => Some(RESULT_EXPIRY_MS),
            _ => None,
        }
    }
}

struct Frame {
    hint: DisplayHint,
    layout: Layout,
    wolf: Vec<u32>,
}

thread_local! {
    static FRAME: RefCell<Option<Frame>> = const { RefCell::new(None) };
}

/// A click-through desktop overlay. Updates are coalesced on a dedicated Win32
/// message thread, so callers do not need a message pump.
pub struct WindowsOverlay {
    pending: Arc<Mutex<Option<Update>>>,
    window: isize,
    worker: Option<JoinHandle<()>>,
}

impl WindowsOverlay {
    /// Starts the overlay hidden. Returns an error if its native window cannot be created.
    pub fn new() -> io::Result<Self> {
        let pending = Arc::new(Mutex::new(None));
        let worker_pending = Arc::clone(&pending);
        let (ready, result) = mpsc::sync_channel(0);
        let worker = thread::Builder::new()
            .name("zipline-overlay".into())
            .spawn(move || run(&ready, &worker_pending))?;
        let window = result.recv().map_err(io::Error::other)??;
        Ok(Self {
            pending,
            window,
            worker: Some(worker),
        })
    }

    fn show_hint(&self, wolf: WolfState, hint: Hint<'_>, target: Option<TargetRect>) {
        self.update(Update::Show(DisplayHint {
            kind: hint.kind,
            wolf,
            text: hint
                .text
                .chars()
                .take(512)
                .collect::<String>()
                .encode_utf16()
                .collect(),
            target,
        }));
    }

    fn update(&self, update: Update) {
        if let Ok(mut pending) = self.pending.lock() {
            let needs_message = pending.replace(update).is_none();
            if needs_message
                && unsafe { PostMessageW(Some(self.hwnd()), UPDATE_HINT, WPARAM(0), LPARAM(0)) }
                    .is_err()
            {
                pending.take();
            }
        }
    }

    fn hwnd(&self) -> HWND {
        HWND(self.window as *mut _)
    }
}

impl Overlay for WindowsOverlay {
    fn show(&mut self, hint: Hint<'_>) {
        self.show_hint(WolfState::for_hint(hint.kind, false), hint, None);
    }

    fn show_target(&mut self, hint: Hint<'_>, target: TargetRect) {
        self.show_hint(WolfState::for_hint(hint.kind, true), hint, Some(target));
    }

    fn show_wolf(&mut self, wolf: WolfState, hint: Hint<'_>, target: Option<TargetRect>) {
        self.show_hint(wolf, hint, target);
    }

    fn hide(&mut self) {
        self.update(Update::Hide);
    }
}

impl Drop for WindowsOverlay {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take()
            && unsafe { PostMessageW(Some(self.hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok()
        {
            let _ = worker.join();
        }
    }
}

fn run(ready: &mpsc::SyncSender<io::Result<isize>>, pending: &Mutex<Option<Update>>) {
    unsafe {
        if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .0
            .is_null()
        {
            let _ = ready.send(Err(io::Error::last_os_error()));
            return;
        }
        let hwnd = match create_window() {
            Ok(hwnd) => hwnd,
            Err(error) => {
                let _ = ready.send(Err(io::Error::other(error)));
                return;
            }
        };
        if ready.send(Ok(hwnd.0 as isize)).is_err() {
            let _ = DestroyWindow(hwnd);
            return;
        }
        let mut message = MSG::default();
        let mut timer_id = 0_usize;
        let mut active_timer = None;
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            if message.message == UPDATE_HINT && message.hwnd == hwnd {
                let update = pending.lock().ok().and_then(|mut pending| pending.take());
                if let Some(update) = update {
                    if let Some((id, _)) = active_timer.take() {
                        let _ = KillTimer(Some(hwnd), id);
                    }
                    let expiry = update.expiry_ms();
                    display(hwnd, update);
                    if let Some(expiry) = expiry {
                        let deadline = Instant::now() + Duration::from_millis(u64::from(expiry));
                        timer_id = timer_id.wrapping_add(1).max(1);
                        if SetTimer(Some(hwnd), timer_id, expiry, None) != 0 {
                            active_timer = Some((timer_id, deadline));
                        }
                    }
                }
            } else if message.message == WM_TIMER && message.hwnd == hwnd {
                if let Some((id, deadline)) = active_timer
                    && id == message.wParam.0
                {
                    let delay = result_timer_delay(deadline, Instant::now());
                    if delay == 0 {
                        let _ = KillTimer(Some(hwnd), id);
                        active_timer = None;
                        display(hwnd, Update::Hide);
                    } else {
                        SetTimer(Some(hwnd), id, delay, None);
                    }
                }
            } else {
                DispatchMessageW(&message);
            }
        }
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
    }
}

unsafe fn create_window() -> windows::core::Result<HWND> {
    static REGISTERED: OnceLock<windows::core::Result<()>> = OnceLock::new();
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        REGISTERED
            .get_or_init(|| {
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    lpszClassName: CLASS,
                    ..Default::default()
                };
                if RegisterClassW(&class) == 0 {
                    Err(Error::from_thread())
                } else {
                    Ok(())
                }
            })
            .clone()?;
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS,
            w!("Zipline action hint"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;
        if let Err(error) = SetLayeredWindowAttributes(hwnd, COLOR_KEY, 0, LWA_COLORKEY) {
            let _ = DestroyWindow(hwnd);
            return Err(error);
        }
        Ok(hwnd)
    }
}

unsafe fn display(hwnd: HWND, update: Update) {
    unsafe {
        let frame = match update {
            Update::Show(hint) => frame(hint),
            Update::Hide => None,
        };
        let bounds = frame.as_ref().map(|frame| frame.layout.window);
        FRAME.with(|current| current.replace(frame));
        if let Some(bounds) = bounds {
            let changed = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                bounds.left,
                bounds.top,
                bounds.width(),
                bounds.height(),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            if changed.is_ok() {
                let _ = InvalidateRect(Some(hwnd), None, false);
                return;
            }
        }
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

unsafe fn frame(hint: DisplayHint) -> Option<Frame> {
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let desktop = TargetRect {
            left,
            top,
            right: left.saturating_add(GetSystemMetrics(SM_CXVIRTUALSCREEN)),
            bottom: top.saturating_add(GetSystemMetrics(SM_CYVIRTUALSCREEN)),
        };
        let monitor = if let Some(target) = hint.target.and_then(|r| r.intersection(desktop)) {
            MonitorFromRect(
                &RECT {
                    left: target.left,
                    top: target.top,
                    right: target.right,
                    bottom: target.bottom,
                },
                MONITOR_DEFAULTTONEAREST,
            )
        } else {
            MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY)
        };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let work = info.rcWork;
        let layout = layout(
            hint.target,
            desktop,
            TargetRect {
                left: work.left,
                top: work.top,
                right: work.right,
                bottom: work.bottom,
            },
            text_width(&hint.text).saturating_add(2 * LABEL_PADDING + 1),
        )?;
        let wolf = keyed_pixels(hint.wolf, COLOR_KEY.0);
        Some(Frame { hint, layout, wolf })
    }
}

unsafe fn label_font() -> HFONT {
    unsafe {
        CreateFontW(
            -18,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            DEFAULT_PITCH.0 as u32,
            w!("Segoe UI"),
        )
    }
}

/// Select the label font, falling back to the stock GUI font. Returns what to restore.
unsafe fn select_label_font(dc: HDC, font: HFONT) -> HGDIOBJ {
    unsafe {
        if font.is_invalid() {
            SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT))
        } else {
            SelectObject(dc, HGDIOBJ(font.0))
        }
    }
}

/// How many pixels the hint needs on one line in the label font.
unsafe fn text_width(text: &[u16]) -> i32 {
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return 0;
        }
        let font = label_font();
        let previous = select_label_font(dc, font);
        let mut size = SIZE::default();
        let measured = GetTextExtentPoint32W(dc, text, &mut size).as_bool();
        let _ = SelectObject(dc, previous);
        if !font.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
        let _ = DeleteDC(dc);
        if measured { size.cx } else { 0 }
    }
}

fn result_timer_delay(deadline: Instant, now: Instant) -> u32 {
    let nanos = deadline.saturating_duration_since(now).as_nanos();
    nanos.div_ceil(1_000_000).min(u128::from(RESULT_EXPIRY_MS)) as u32
}

fn native_rect(rect: TargetRect, origin: TargetRect) -> RECT {
    RECT {
        left: rect.left - origin.left,
        top: rect.top - origin.top,
        right: rect.right - origin.left,
        bottom: rect.bottom - origin.top,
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
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                FRAME.with(|frame| {
                    if let Some(frame) = frame.borrow().as_ref() {
                        draw(dc, frame, &paint.rcPaint);
                    }
                });
                let _ = EndPaint(hwnd, &paint);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

unsafe fn draw(dc: HDC, frame: &Frame, invalid: &RECT) {
    let Layout {
        target,
        label,
        wolf,
        window,
    } = frame.layout;
    let accent = accent(frame.hint.kind, frame.hint.wolf);
    unsafe {
        let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
        fill(dc, brush, invalid, COLOR_KEY);
        if let Some(target) = target {
            let outer = native_rect(target, window);
            let x = BORDER.min(target.width());
            let y = BORDER.min(target.height());
            for edge in [
                RECT {
                    right: outer.left + x,
                    ..outer
                },
                RECT {
                    left: outer.right - x,
                    ..outer
                },
                RECT {
                    bottom: outer.top + y,
                    ..outer
                },
                RECT {
                    top: outer.bottom - y,
                    ..outer
                },
            ] {
                fill(dc, brush, &edge, accent);
            }
        }
        if let Some(wolf) = wolf {
            draw_wolf(dc, &frame.wolf, native_rect(wolf, window));
        }
        let mut label = native_rect(label, window);
        fill(dc, brush, &label, COLORREF(0x00261d17));
        let stripe = RECT {
            right: (label.left + BORDER).min(label.right),
            ..label
        };
        fill(dc, brush, &stripe, accent);
        if label.right - label.left > 2 * LABEL_PADDING {
            label.left += LABEL_PADDING;
            label.right -= LABEL_PADDING;
            let font = label_font();
            let previous = select_label_font(dc, font);
            SetTextColor(dc, COLORREF(0x00ffffff));
            SetBkMode(dc, TRANSPARENT);
            let mut text = frame.hint.text.clone();
            DrawTextW(
                dc,
                &mut text,
                &mut label,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            let _ = SelectObject(dc, previous);
            if !font.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
        }
    }
}

/// Outline and label stripe colour. Failed or unconfirmed results never use the
/// success green.
fn accent(kind: HintKind, wolf: WolfState) -> COLORREF {
    match (kind, wolf) {
        (_, WolfState::Error) => COLORREF(0x005f4fe0),
        (_, WolfState::NotConfirmed | WolfState::Stopped) => COLORREF(0x00b0a4a8),
        (HintKind::Progress, _) => COLORREF(0x00ffd033),
        (HintKind::ConfirmationRequired, _) => COLORREF(0x0033bcff),
        (HintKind::Result, _) => COLORREF(0x009ee254),
    }
}

unsafe fn draw_wolf(dc: HDC, pixels: &[u32], at: RECT) {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: WOLF_SIZE,
            biHeight: -WOLF_SIZE,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        SetDIBitsToDevice(
            dc,
            at.left,
            at.top,
            WOLF_SIZE as u32,
            WOLF_SIZE as u32,
            0,
            0,
            0,
            WOLF_SIZE as u32,
            pixels.as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
        );
    }
}

unsafe fn fill(dc: HDC, brush: HBRUSH, rect: &RECT, color: COLORREF) {
    unsafe {
        SetDCBrushColor(dc, color);
        FillRect(dc, rect, brush);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_result_hints_expire() {
        let update = |kind| {
            Update::Show(DisplayHint {
                kind,
                wolf: WolfState::Idle,
                text: vec![],
                target: None,
            })
        };
        assert_eq!(update(HintKind::Result).expiry_ms(), Some(3500));
        assert_eq!(update(HintKind::ConfirmationRequired).expiry_ms(), None);
        assert_eq!(update(HintKind::Progress).expiry_ms(), None);
        assert_eq!(Update::Hide.expiry_ms(), None);
    }

    #[test]
    fn only_successful_results_are_green() {
        let green = accent(HintKind::Result, WolfState::Done);
        assert_eq!(accent(HintKind::Result, WolfState::Idle), green);
        for wolf in [
            WolfState::Error,
            WolfState::NotConfirmed,
            WolfState::Stopped,
        ] {
            assert_ne!(accent(HintKind::Result, wolf), green, "{wolf:?}");
        }
        assert_ne!(
            accent(HintKind::Result, WolfState::Error),
            accent(HintKind::Result, WolfState::Stopped)
        );
    }

    #[test]
    fn a_refused_save_name_fits_in_the_label() {
        use crate::{
            overlay::layout::MAX_LABEL_WIDTH,
            skills::{
                FileSkills,
                session::{Journal, save},
            },
        };
        let dir = std::env::temp_dir().join(format!("zipline-label-fit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = FileSkills::open(dir.join("skills.txt")).unwrap();
        for name in ["test", "remember the milk", "continue later", "uncheck all"] {
            let reply = save(&mut store, &mut Journal::default(), name);
            assert!(!reply.done, "{name}: {}", reply.message);
            let text: Vec<u16> = reply.message.encode_utf16().collect();
            let width = unsafe { text_width(&text) };
            assert!(width > 0, "the label font measures text");
            let needed = width.saturating_add(2 * LABEL_PADDING + 1);
            assert!(needed <= MAX_LABEL_WIDTH, "{needed} px: {}", reply.message);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_early_timer_tick_rearms_for_only_the_remaining_time() {
        let now = Instant::now();
        let deadline = now + Duration::from_millis(u64::from(RESULT_EXPIRY_MS));
        assert_eq!(
            result_timer_delay(deadline, deadline - Duration::from_micros(1)),
            1
        );
        assert_eq!(result_timer_delay(deadline, deadline), 0);
    }
}
