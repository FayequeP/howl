#![allow(unsafe_code)]

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::c_void,
    io,
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::{
            Dwm::{
                DWM_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
                DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
            },
            Gdi::*,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::MARGINS,
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
                SetThreadDpiAwarenessContext,
            },
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, GetCapture, ReleaseCapture, SetCapture, VK_LBUTTON, VK_RBUTTON,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, Error, PCWSTR, w},
};

use super::{
    annotation::annotate,
    companion::{cursor, premultiplied},
    contract::{Details, GuideStep, Hint, HintKind, Overlay, TargetRect, WolfState},
    label::{INK, Metrics, SIGNAL_ORANGE, SURFACE, dot_color, ended, fit_lines},
    layout::{Companion, companion, companion_at, ending_pill, marker},
    paint::{
        Canvas, DETAILS_TEXT, DetailsBox, GLASS_SURFACE, PLAIN_SURFACE, badge_text_box,
        details_box, hit_area, note_text_boxes, outline_opacity, paint_annotations, paint_details,
        paint_marker, paint_pill, paint_underline, text_boxes_ending,
    },
};

type WindowProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

const UPDATE_HINT: u32 = WM_APP + 1;
const RESULT_EXPIRY_MS: u32 = 3500;
/// Redraws a result's fading outline this often, in milliseconds.
const FADE_TICK_MS: u32 = 30;
/// The fade timer's id; result expiry timers count up from 1.
const FADE_TIMER: usize = usize::MAX;
/// The `WM_MOUSEMOVE` key-state flag for a held left button.
const MK_LBUTTON: usize = 0x0001;
const CLASS: PCWSTR = w!("HowlPCActionHint");
const PASSIVE_CLASS: PCWSTR = w!("HowlPCHintPart");
const HEAD_CLASS: PCWSTR = w!("HowlPCCompanionHead");
const DETAILS_CLASS: PCWSTR = w!("HowlPCDetailsLink");

/// Opens a run's details, the action behind the pill's Details link.
type DetailsOpener = Arc<dyn Fn(u64) + Send + Sync>;

struct DisplayHint {
    kind: HintKind,
    wolf: WolfState,
    text: String,
    /// The control to outline, or a guide's current control.
    target: Option<TargetRect>,
    guide: Option<Guide>,
    /// The run whose Details link shows, for an ending.
    details: Option<u64>,
}

/// A guide's steps, each a control and its note, and the step the user is on.
struct Guide {
    steps: Vec<(Option<TargetRect>, String)>,
    current: usize,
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

/// The overlay's windows. Only the head takes the mouse, so it can be dragged,
/// and the Details link while an ending shows it; the others are click-through.
/// None of them ever activates.
struct Windows {
    pill: HWND,
    head: HWND,
    marker: HWND,
    /// A guide's badges, ring, arrow and note.
    annotations: HWND,
    /// The Details link's clickable area, invisible over the pill's own text.
    details: HWND,
    /// The frosted system backdrop behind the pill, where Windows has one.
    backdrop: Option<HWND>,
}

/// The hint on screen and where it is drawn, kept to redraw it while the
/// outline fades or the user drags the wolf.
struct Scene {
    hint: DisplayHint,
    desktop: TargetRect,
    screens: Vec<TargetRect>,
    work: TargetRect,
    monitor: String,
    metrics: Metrics,
    lines: Vec<String>,
    pill: (i32, i32),
    companion: Companion,
    fade: Option<Instant>,
}

struct Drag {
    grab: POINT,
    origin: (i32, i32),
}

#[derive(Default)]
struct State {
    windows: Option<Windows>,
    scene: Option<Scene>,
    /// Where the user dragged the companion on each monitor, from the top-left
    /// of its work area.
    spots: HashMap<String, (i32, i32)>,
    drag: Option<Drag>,
    /// What a click on the Details link does.
    open_details: Option<DetailsOpener>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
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
        Self::opening_details(None)
    }

    /// Starts the overlay hidden, with `open` called when the user clicks an
    /// ending's Details link.
    pub fn with_details(open: impl Fn(u64) + Send + Sync + 'static) -> io::Result<Self> {
        Self::opening_details(Some(Arc::new(open)))
    }

    fn opening_details(open: Option<DetailsOpener>) -> io::Result<Self> {
        let pending = Arc::new(Mutex::new(None));
        let worker_pending = Arc::clone(&pending);
        let (ready, result) = mpsc::sync_channel(0);
        let worker = thread::Builder::new()
            .name("howlpc-overlay".into())
            .spawn(move || run(&ready, &worker_pending, open))?;
        let window = result.recv().map_err(io::Error::other)??;
        Ok(Self {
            pending,
            window,
            worker: Some(worker),
        })
    }

    fn show_hint(
        &self,
        wolf: WolfState,
        hint: Hint<'_>,
        target: Option<TargetRect>,
        guide: Option<Guide>,
        details: Option<u64>,
    ) {
        self.update(Update::Show(DisplayHint {
            kind: hint.kind,
            wolf,
            text: hint.text.chars().take(512).collect(),
            target,
            guide,
            details,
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
        self.show_hint(
            WolfState::for_hint(hint.kind, false),
            hint,
            None,
            None,
            None,
        );
    }

    fn show_target(&mut self, hint: Hint<'_>, target: TargetRect) {
        self.show_hint(
            WolfState::for_hint(hint.kind, true),
            hint,
            Some(target),
            None,
            None,
        );
    }

    fn show_wolf(&mut self, wolf: WolfState, hint: Hint<'_>, target: Option<TargetRect>) {
        self.show_hint(wolf, hint, target, None, None);
    }

    fn show_ending(
        &mut self,
        wolf: WolfState,
        hint: Hint<'_>,
        target: Option<TargetRect>,
        details: Option<Details>,
    ) {
        self.show_hint(wolf, hint, target, None, details.map(|details| details.run));
    }

    fn show_guide(
        &mut self,
        wolf: WolfState,
        hint: Hint<'_>,
        steps: &[GuideStep<'_>],
        current: usize,
    ) {
        let target = steps.get(current).and_then(|step| step.target);
        let guide = Guide {
            steps: steps
                .iter()
                .map(|step| (step.target, step.note.chars().take(512).collect()))
                .collect(),
            current,
        };
        self.show_hint(wolf, hint, target, Some(guide), None);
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

fn run(
    ready: &mpsc::SyncSender<io::Result<isize>>,
    pending: &Mutex<Option<Update>>,
    open: Option<DetailsOpener>,
) {
    unsafe {
        if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .0
            .is_null()
        {
            let _ = ready.send(Err(io::Error::last_os_error()));
            return;
        }
        let windows = match create_windows() {
            Ok(windows) => windows,
            Err(error) => {
                let _ = ready.send(Err(io::Error::other(error)));
                return;
            }
        };
        let hwnd = windows.pill;
        let others = [
            Some(windows.head),
            Some(windows.marker),
            Some(windows.annotations),
            Some(windows.details),
            windows.backdrop,
        ];
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.windows = Some(windows);
            state.open_details = open;
        });
        if ready.send(Ok(hwnd.0 as isize)).is_err() {
            let _ = DestroyWindow(hwnd);
        } else {
            message_loop(hwnd, pending);
        }
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
        for other in others.into_iter().flatten() {
            let _ = DestroyWindow(other);
        }
    }
}

unsafe fn message_loop(hwnd: HWND, pending: &Mutex<Option<Update>>) {
    unsafe {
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
                    let _ = KillTimer(Some(hwnd), FADE_TIMER);
                    let expiry = update.expiry_ms();
                    let held = primary_button_held();
                    let fades = with_state(|state| state.update(update, held));
                    if !held {
                        let _ = ReleaseCapture();
                    }
                    if fades && SetTimer(Some(hwnd), FADE_TIMER, FADE_TICK_MS, None) != 0 {
                        with_state(|state| {
                            if let Some(scene) = &mut state.scene {
                                scene.fade = Some(Instant::now());
                            }
                        });
                    }
                    if let Some(expiry) = expiry {
                        let deadline = Instant::now() + Duration::from_millis(u64::from(expiry));
                        timer_id = timer_id.wrapping_add(1).max(1);
                        if SetTimer(Some(hwnd), timer_id, expiry, None) != 0 {
                            active_timer = Some((timer_id, deadline));
                        }
                    }
                }
            } else if message.message == WM_TIMER
                && message.hwnd == hwnd
                && message.wParam.0 == FADE_TIMER
            {
                if !with_state(State::fade) {
                    let _ = KillTimer(Some(hwnd), FADE_TIMER);
                }
            } else if message.message == WM_TIMER && message.hwnd == hwnd {
                if let Some((id, deadline)) = active_timer
                    && id == message.wParam.0
                {
                    let delay = result_timer_delay(deadline, Instant::now());
                    if delay == 0 {
                        let _ = KillTimer(Some(hwnd), id);
                        let _ = KillTimer(Some(hwnd), FADE_TIMER);
                        active_timer = None;
                        with_state(|state| state.update(Update::Hide, primary_button_held()));
                        let _ = ReleaseCapture();
                    } else {
                        SetTimer(Some(hwnd), id, delay, None);
                    }
                }
            } else {
                DispatchMessageW(&message);
            }
        }
    }
}

/// Runs `f` on the overlay thread's state. Window messages sent back while it
/// runs never need the state, so it is never borrowed twice.
fn with_state<T: Default>(f: impl FnOnce(&mut State) -> T) -> T {
    STATE.with(|state| {
        state
            .try_borrow_mut()
            .map(|mut state| f(&mut state))
            .unwrap_or_default()
    })
}

impl State {
    /// Shows or hides the hint. Returns whether its outline should fade. An
    /// update while the primary button is up, not `held`, first ends a drag
    /// whose release the head never saw.
    fn update(&mut self, update: Update, held: bool) -> bool {
        if !held {
            self.end_drag();
        }
        let Some(windows) = &self.windows else {
            return false;
        };
        match update {
            Update::Show(hint) => {
                let spot = |work: TargetRect, monitor: &str| {
                    self.spots
                        .get(monitor)
                        .map(|&(x, y)| (work.left + x, work.top + y))
                };
                let scene = unsafe { prepare(hint, self.drag.is_some(), spot) };
                let shown = scene.as_ref().is_some_and(|scene| unsafe {
                    present_annotations(windows, scene).is_some()
                        && present_companion(windows, scene).is_some()
                        && present_marker(windows, scene, 1.0).is_some()
                });
                if !shown {
                    unsafe { hide(windows) };
                }
                self.scene = scene.filter(|_| shown);
                self.scene.as_ref().is_some_and(|scene| {
                    ended(scene.hint.kind, scene.hint.wolf)
                        && scene.hint.target.is_some()
                        && scene.hint.guide.is_none()
                })
            }
            Update::Hide => {
                unsafe { hide(windows) };
                self.scene = None;
                self.drag = None;
                false
            }
        }
    }

    /// Redraws the fading outline. Returns whether it is still fading.
    fn fade(&mut self) -> bool {
        let (Some(windows), Some(scene)) = (&self.windows, &self.scene) else {
            return false;
        };
        let opacity = scene.fade.map_or(0.0, |start| {
            outline_opacity(ended(scene.hint.kind, scene.hint.wolf), start.elapsed())
        });
        unsafe { present_marker(windows, scene, opacity) };
        opacity > 0.0
    }

    /// Starts dragging the companion. A guide's annotations hide until it is dropped.
    fn start_drag(&mut self, grab: POINT) -> bool {
        let Some(scene) = &self.scene else {
            return false;
        };
        if let Some(windows) = &self.windows {
            let _ = unsafe { ShowWindow(windows.annotations, SW_HIDE) };
        }
        self.drag = Some(Drag {
            grab,
            origin: scene.companion.anchor(&scene.metrics),
        });
        true
    }

    /// Moves the companion with the pointer while the left button is `held`,
    /// and remembers where the head is for this monitor. A move without the
    /// button, after a release the head never saw, ends the drag. Returns
    /// whether a drag is still going on.
    fn drag_to(&mut self, at: POINT, held: bool) -> bool {
        if !held {
            self.end_drag();
            return false;
        }
        let (Some(scene), Some(drag)) = (&mut self.scene, &self.drag) else {
            return false;
        };
        let origin = (
            drag.origin.0 + at.x - drag.grab.x,
            drag.origin.1 + at.y - drag.grab.y,
        );
        if let Some(moved) = companion_at(scene.work, Some(origin), scene.pill, &scene.metrics) {
            scene.companion = moved;
            let (x, y) = moved.anchor(&scene.metrics);
            self.spots.insert(
                scene.monitor.clone(),
                (x - scene.work.left, y - scene.work.top),
            );
            if let Some(windows) = &self.windows {
                unsafe { present_companion(windows, scene) };
            }
        }
        true
    }

    /// Ends a drag, moving the companion off the target if it was dropped on it.
    /// The remembered spot stays where the user dropped it.
    fn end_drag(&mut self) {
        if self.drag.take().is_none() {
            return;
        }
        let Some(scene) = &mut self.scene else {
            return;
        };
        let spot = self
            .spots
            .get(&scene.monitor)
            .map(|&(x, y)| (scene.work.left + x, scene.work.top + y));
        if let Some(placed) = companion(
            scene.work,
            scene.hint.target,
            spot,
            scene.pill,
            &scene.metrics,
        ) {
            scene.companion = placed;
            if let Some(windows) = &self.windows {
                unsafe {
                    present_annotations(windows, scene);
                    present_companion(windows, scene);
                }
            }
        }
    }

    /// What a click on the Details link opens: the run shown and the opener.
    fn details_click(&mut self) -> Option<(u64, DetailsOpener)> {
        let run = self.scene.as_ref()?.hint.details?;
        Some((run, self.open_details.clone()?))
    }
}

unsafe fn create_windows() -> windows::core::Result<Windows> {
    static REGISTERED: OnceLock<windows::core::Result<()>> = OnceLock::new();
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        REGISTERED
            .get_or_init(|| {
                for (class, proc, background) in [
                    (CLASS, Some(window_proc as WindowProc), HBRUSH::default()),
                    (
                        PASSIVE_CLASS,
                        Some(passive_proc as WindowProc),
                        HBRUSH(GetStockObject(BLACK_BRUSH).0),
                    ),
                    (HEAD_CLASS, Some(head_proc as WindowProc), HBRUSH::default()),
                    (
                        DETAILS_CLASS,
                        Some(details_proc as WindowProc),
                        HBRUSH::default(),
                    ),
                ] {
                    let class = WNDCLASSW {
                        lpfnWndProc: proc,
                        hInstance: instance,
                        lpszClassName: class,
                        hbrBackground: background,
                        ..Default::default()
                    };
                    if RegisterClassW(&class) == 0 {
                        return Err(Error::from_thread());
                    }
                }
                Ok(())
            })
            .clone()?;
        let passive =
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let create = |class, ex_style| {
            CreateWindowExW(
                ex_style,
                class,
                w!("Howl action hint"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
        };
        let pill = create(CLASS, passive)?;
        let parts = (|| {
            let marker = create(PASSIVE_CLASS, passive)?;
            let annotations = match create(PASSIVE_CLASS, passive) {
                Ok(annotations) => annotations,
                Err(error) => {
                    let _ = DestroyWindow(marker);
                    return Err(error);
                }
            };
            // The one part besides the head that takes the mouse, over the Details
            // link only; its pixels are nearly clear, so the pill shows through.
            let details = match create(
                DETAILS_CLASS,
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            ) {
                Ok(details) => details,
                Err(error) => {
                    let _ = DestroyWindow(marker);
                    let _ = DestroyWindow(annotations);
                    return Err(error);
                }
            };
            match create(
                HEAD_CLASS,
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            ) {
                Ok(head) => Ok((marker, annotations, details, head)),
                Err(error) => {
                    let _ = DestroyWindow(marker);
                    let _ = DestroyWindow(annotations);
                    let _ = DestroyWindow(details);
                    Err(error)
                }
            }
        })();
        let (marker, annotations, details, head) = match parts {
            Ok(parts) => parts,
            Err(error) => {
                let _ = DestroyWindow(pill);
                return Err(error);
            }
        };
        let backdrop = match create(PASSIVE_CLASS, passive) {
            Ok(backdrop) if frosted(backdrop) => Some(backdrop),
            Ok(backdrop) => {
                let _ = DestroyWindow(backdrop);
                None
            }
            Err(_) => None,
        };
        Ok(Windows {
            pill,
            head,
            marker,
            annotations,
            details,
            backdrop,
        })
    }
}

/// Asks the desktop window manager for the frosted acrylic backdrop of a
/// transient window, as flyouts and menus use, behind the whole window.
/// Windows 10 and early Windows 11 refuse it.
unsafe fn frosted(hwnd: HWND) -> bool {
    let margins = MARGINS {
        cxLeftWidth: -1,
        cxRightWidth: -1,
        cyTopHeight: -1,
        cyBottomHeight: -1,
    };
    let backdrop = DWMSBT_TRANSIENTWINDOW;
    unsafe {
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA).is_ok()
            && DwmExtendFrameIntoClientArea(hwnd, &margins).is_ok()
            && DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&raw const backdrop).cast::<c_void>(),
                size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
            )
            .is_ok()
    }
}

unsafe fn hide(windows: &Windows) {
    for hwnd in [
        Some(windows.pill),
        Some(windows.head),
        Some(windows.marker),
        Some(windows.annotations),
        Some(windows.details),
        windows.backdrop,
    ]
    .into_iter()
    .flatten()
    {
        let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
}

/// The rectangle of every monitor on the desktop.
fn screens() -> Vec<TargetRect> {
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, rect: *mut RECT, data: LPARAM) -> BOOL {
        unsafe {
            let rect = *rect;
            (*(data.0 as *mut Vec<TargetRect>)).push(TargetRect {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            });
        }
        true.into()
    }
    let mut screens = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM((&raw mut screens) as isize));
    }
    screens
}

/// Whether the primary mouse button is down right now.
fn primary_button_held() -> bool {
    unsafe {
        let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        GetAsyncKeyState(i32::from(button.0)) < 0
    }
}

/// Lays the hint out on the monitor of its target, or the primary monitor:
/// the companion at the user's spot for that monitor (`spot`), else the top
/// centre of the work area, nudged off the target unless the user is dragging it.
unsafe fn prepare(
    hint: DisplayHint,
    dragging: bool,
    spot: impl Fn(TargetRect, &str) -> Option<(i32, i32)>,
) -> Option<Scene> {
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
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(monitor, (&raw mut info).cast()).as_bool() {
            return None;
        }
        let rect = info.monitorInfo.rcWork;
        let work = TargetRect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        let name = &info.szDevice;
        let monitor_name = String::from_utf16_lossy(
            &name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())],
        );
        let (mut dpi, mut dpi_y) = (96, 96);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y).is_err() {
            dpi = 96;
        }
        let metrics = Metrics::at_dpi(dpi);
        let label = LabelDc::new(&metrics)?;
        let fit = |width: i32| {
            let lines = fit_lines(&hint.text, width, |text| label.width(text));
            let widest = lines
                .iter()
                .map(|line| label.width(line))
                .max()
                .unwrap_or(0);
            (lines, widest)
        };
        let details_width = hint.details.map(|_| label.width(DETAILS_TEXT)).unwrap_or(0);
        let details_room = hint
            .details
            .map(|_| metrics.details_room(details_width))
            .unwrap_or(0);
        let (mut lines, widest) = match hint.details {
            Some(_) => fit(metrics.max_text_width_with_details(details_width)),
            None => fit(metrics.max_text_width()),
        };
        let mut details = hint.details;
        let mut pill = match details {
            Some(_) => metrics.ending_pill_size(widest + details_room, lines.len()),
            None => metrics.pill_size(widest, lines.len()),
        };
        let spot = spot(work, &monitor_name);
        let place = |pill| {
            if dragging {
                companion_at(work, spot, pill, &metrics)
            } else {
                companion(work, hint.target, spot, pill, &metrics)
            }
        };
        if details.is_some() {
            // The Details link takes clicks, so the pill never grows onto the
            // target for it: when the ending pill would cover it, the plain pill
            // shows the hint without the link.
            let (plain_lines, plain_widest) = fit(metrics.max_text_width());
            let plain = metrics.pill_size(plain_widest, plain_lines.len());
            let (chosen, shows) = ending_pill(plain, pill, hint.target, place);
            if !shows {
                details = None;
                lines = plain_lines;
            }
            pill = chosen;
        }
        let placed = place(pill)?;
        let mut hint = hint;
        hint.details = details;
        Some(Scene {
            hint,
            desktop,
            screens: screens(),
            work,
            monitor: monitor_name,
            metrics,
            lines,
            pill,
            companion: placed,
            fade: None,
        })
    }
}

/// Draws the pill, its frosted backdrop, the Details link and the wolf head.
unsafe fn present_companion(windows: &Windows, scene: &Scene) -> Option<()> {
    unsafe {
        let Scene {
            hint,
            metrics,
            companion,
            ..
        } = scene;
        let label = LabelDc::new(metrics)?;
        let surface = if windows.backdrop.is_some() {
            GLASS_SURFACE
        } else {
            PLAIN_SURFACE
        };
        let mut canvas = paint_pill(companion, metrics, dot_color(hint.kind, hint.wolf), surface);
        let details_width = hint.details.map(|_| label.width(DETAILS_TEXT)).unwrap_or(0);
        let details_room = hint
            .details
            .map(|_| metrics.details_room(details_width))
            .unwrap_or(0);
        let boxes = text_boxes_ending(companion, metrics, scene.lines.len(), details_room);
        let coverage = label.coverage(canvas.width, canvas.height, &scene.lines, &boxes)?;
        canvas.tint(&coverage, INK);
        let details = hint
            .details
            .map(|_| details_box(companion, metrics, details_width));
        if let Some(at) = &details {
            paint_details(&mut canvas, at);
            paint_details_text(&mut canvas, &label, at)?;
        }
        if let Some(backdrop) = windows.backdrop {
            let inset = companion.pill.grown(-1);
            let radius = 2 * (inset.height() / 2).min(metrics.max_corner_radius);
            let region =
                CreateRoundRectRgn(0, 0, inset.width() + 1, inset.height() + 1, radius, radius);
            SetWindowRgn(backdrop, Some(region), false);
            let _ = SetWindowPos(
                backdrop,
                Some(HWND_TOPMOST),
                inset.left,
                inset.top,
                inset.width(),
                inset.height(),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        label.push(windows.pill, &canvas, companion.shadow)?;
        match details {
            Some(at) => {
                let screen = TargetRect {
                    left: companion.shadow.left + at.link.left,
                    top: companion.shadow.top + at.link.top,
                    right: companion.shadow.left + at.link.right,
                    bottom: companion.shadow.top + at.link.bottom,
                };
                label.push(
                    windows.details,
                    &hit_area(at.link.width(), at.link.height()),
                    screen,
                )?;
            }
            None => {
                let _ = ShowWindow(windows.details, SW_HIDE);
            }
        }
        match companion.wolf {
            Some(at) => {
                let wolf = Canvas {
                    width: metrics.wolf,
                    height: metrics.wolf,
                    pixels: premultiplied(hint.wolf, metrics.wolf),
                };
                label.push(windows.head, &wolf, at)?;
            }
            None => {
                let _ = ShowWindow(windows.head, SW_HIDE);
            }
        }
        Some(())
    }
}

/// Draws a guide's badges, the current control's ring, the arrow to it from the
/// label and its note, the current step always in signal orange, the step to do
/// next; hides them when the hint is no guide or none of its controls
/// is on the work area.
unsafe fn present_annotations(windows: &Windows, scene: &Scene) -> Option<()> {
    unsafe {
        let hide = || {
            let _ = ShowWindow(windows.annotations, SW_HIDE);
            Some(())
        };
        let Some(guide) = &scene.hint.guide else {
            return hide();
        };
        let metrics = &scene.metrics;
        let label = LabelDc::new(metrics)?;
        let note = guide
            .steps
            .get(guide.current)
            .map(|(_, note)| format!("{}. {}", guide.current + 1, note.trim()))
            .unwrap_or_default();
        let lines = fit_lines(&note, metrics.note_text_width, |text| label.width(text));
        let widest = lines
            .iter()
            .map(|line| label.width(line))
            .max()
            .unwrap_or(0);
        let targets: Vec<_> = guide.steps.iter().map(|(target, _)| *target).collect();
        let Some(shown) = annotate(
            scene.work,
            &scene.companion,
            &targets,
            guide.current,
            metrics.note_size(widest, lines.len()),
            metrics,
        ) else {
            return hide();
        };
        let mut canvas = paint_annotations(&shown, metrics, SIGNAL_ORANGE);
        let boxes = note_text_boxes(&shown, metrics, lines.len());
        let coverage = label.coverage(canvas.width, canvas.height, &lines, &boxes)?;
        canvas.tint(&coverage, INK);
        let numbers: Vec<String> = shown
            .badges
            .iter()
            .map(|badge| badge.number.to_string())
            .collect();
        let boxes: Vec<_> = shown
            .badges
            .iter()
            .zip(&numbers)
            .map(|(badge, number)| badge_text_box(badge, shown.window, label.width(number)))
            .collect();
        let coverage = label.coverage(canvas.width, canvas.height, &numbers, &boxes)?;
        canvas.tint(&coverage, SURFACE);
        label.push(windows.annotations, &canvas, shown.window)
    }
}

/// Draws the target outline at `opacity` and, while targeting, the cursor;
/// hides them when there is no target, the outline has faded or a guide's ring
/// and arrow point at the target instead.
unsafe fn present_marker(windows: &Windows, scene: &Scene, opacity: f32) -> Option<()> {
    unsafe {
        let hint = &scene.hint;
        let metrics = &scene.metrics;
        let pointing = hint.wolf == WolfState::Targeting;
        let marked = hint
            .target
            .filter(|_| opacity > 0.0 && hint.guide.is_none())
            .and_then(|target| marker(target, scene.desktop, &scene.screens, pointing, metrics));
        let Some(marked) = marked else {
            let _ = ShowWindow(windows.marker, SW_HIDE);
            return Some(());
        };
        let pointer = marked.cursor.map(|_| cursor(metrics.cursor));
        let color = dot_color(hint.kind, hint.wolf);
        let canvas = paint_marker(&marked, metrics, color, opacity, pointer.as_deref());
        LabelDc::new(metrics)?.push(windows.marker, &canvas, marked.window)
    }
}

/// A memory DC with the label font selected, for measuring and drawing text
/// and for handing bitmaps to layered windows.
struct LabelDc {
    dc: HDC,
    font: HFONT,
    previous: HGDIOBJ,
}

impl LabelDc {
    unsafe fn new(metrics: &Metrics) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let font = CreateFontW(
                -metrics.font,
                0,
                0,
                0,
                FW_SEMIBOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                DEFAULT_PITCH.0 as u32,
                w!("Segoe UI"),
            );
            let previous = if font.is_invalid() {
                SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT))
            } else {
                SelectObject(dc, HGDIOBJ(font.0))
            };
            Some(Self { dc, font, previous })
        }
    }

    /// How many pixels `text` needs on one line.
    fn width(&self, text: &str) -> i32 {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE::default();
        if unsafe { GetTextExtentPoint32W(self.dc, &text, &mut size) }.as_bool() {
            size.cx
        } else {
            0
        }
    }

    /// A 32-bit top-down DIB section.
    unsafe fn bitmap(&self, width: i32, height: i32) -> Option<Dib> {
        let info = BITMAPINFO {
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
        let mut bits = std::ptr::null_mut();
        unsafe {
            let bitmap =
                CreateDIBSection(Some(self.dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let dib = Dib {
                bitmap,
                bits: bits.cast(),
                len: width.max(0) as usize * height.max(0) as usize,
            };
            (!bits.is_null()).then_some(dib)
        }
    }

    /// How much of each pixel the text covers, from 0 to 255: each line drawn
    /// in its box in black on white, so it works on a translucent pill.
    unsafe fn coverage(
        &self,
        width: i32,
        height: i32,
        lines: &[String],
        boxes: &[TargetRect],
    ) -> Option<Vec<u8>> {
        unsafe {
            let mut dib = self.bitmap(width, height)?;
            dib.pixels().fill(0x00ff_ffff);
            let previous = SelectObject(self.dc, HGDIOBJ(dib.bitmap.0));
            SetTextColor(self.dc, COLORREF(0));
            SetBkMode(self.dc, TRANSPARENT);
            for (line, at) in lines.iter().zip(boxes) {
                let mut text: Vec<u16> = line.encode_utf16().collect();
                let mut rect = RECT {
                    left: at.left,
                    top: at.top,
                    right: at.right,
                    bottom: at.bottom,
                };
                DrawTextW(
                    self.dc,
                    &mut text,
                    &mut rect,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                );
            }
            let _ = GdiFlush();
            let coverage = dib
                .pixels()
                .iter()
                .map(|&pixel| {
                    let sum = (pixel & 0xff) + ((pixel >> 8) & 0xff) + ((pixel >> 16) & 0xff);
                    (255 - sum / 3) as u8
                })
                .collect();
            let _ = SelectObject(self.dc, previous);
            Some(coverage)
        }
    }

    /// Shows `canvas` in layered window `hwnd` at `at`, topmost and without
    /// activating it.
    unsafe fn push(&self, hwnd: HWND, canvas: &Canvas, at: TargetRect) -> Option<()> {
        unsafe {
            let mut dib = self.bitmap(canvas.width, canvas.height)?;
            dib.pixels().copy_from_slice(&canvas.pixels);
            let previous = SelectObject(self.dc, HGDIOBJ(dib.bitmap.0));
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let updated = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&POINT {
                    x: at.left,
                    y: at.top,
                }),
                Some(&SIZE {
                    cx: canvas.width,
                    cy: canvas.height,
                }),
                Some(self.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            let _ = SelectObject(self.dc, previous);
            updated.ok()?;
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            )
            .ok()
        }
    }
}

impl Drop for LabelDc {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.previous);
            if !self.font.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.font.0));
            }
            let _ = DeleteDC(self.dc);
        }
    }
}

/// A DIB section and its pixels, deleted when dropped.
struct Dib {
    bitmap: HBITMAP,
    bits: *mut u32,
    len: usize,
}

impl Dib {
    fn pixels(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.len) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(HGDIOBJ(self.bitmap.0)) };
    }
}

fn result_timer_delay(deadline: Instant, now: Instant) -> u32 {
    let nanos = deadline.saturating_duration_since(now).as_nanos();
    nanos.div_ceil(1_000_000).min(u128::from(RESULT_EXPIRY_MS)) as u32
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
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

unsafe extern "system" fn passive_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

/// The wolf head: the one part of the overlay that takes the mouse, so the
/// user can drag the companion. It never activates, so the app keeps focus.
unsafe extern "system" fn head_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let pointer = || {
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            at
        };
        match message {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_SETCURSOR => {
                SetCursor(LoadCursorW(None, IDC_SIZEALL).ok());
                LRESULT(1)
            }
            WM_LBUTTONDOWN => {
                let grab = pointer();
                if with_state(|state| state.start_drag(grab)) {
                    SetCapture(hwnd);
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let at = pointer();
                let held = wparam.0 & MK_LBUTTON != 0;
                if !with_state(|state| state.drag_to(at, held)) && GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
                LRESULT(0)
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                with_state(State::end_drag);
                if message == WM_LBUTTONUP {
                    let _ = ReleaseCapture();
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

/// Draws the Details link's word in the link colour, underlined under its ink.
unsafe fn paint_details_text(canvas: &mut Canvas, label: &LabelDc, at: &DetailsBox) -> Option<()> {
    let word = [DETAILS_TEXT.to_owned()];
    let coverage = unsafe { label.coverage(canvas.width, canvas.height, &word, &[at.text]) }?;
    canvas.tint(&coverage, SIGNAL_ORANGE);
    let width = canvas.width as usize;
    let ink = (at.text.top..at.text.bottom).rev().find(|&y| {
        (at.text.left..at.text.right).any(|x| coverage[y as usize * width + x as usize] > 0)
    })?;
    paint_underline(canvas, at.text, (ink + 2).min(at.text.bottom - 1));
    Some(())
}

/// The Details link: takes the mouse only over its own small area, and never
/// activates, so a click opens the run without moving the user's focus.
unsafe extern "system" fn details_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_SETCURSOR => {
                SetCursor(LoadCursorW(None, IDC_HAND).ok());
                LRESULT(1)
            }
            WM_LBUTTONUP => {
                let clicked = with_state(State::details_click);
                if let Some((run, open)) = clicked {
                    open(run);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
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
                text: String::new(),
                target: None,
                guide: None,
                details: None,
            })
        };
        assert_eq!(update(HintKind::Result).expiry_ms(), Some(3500));
        assert_eq!(update(HintKind::ConfirmationRequired).expiry_ms(), None);
        assert_eq!(update(HintKind::Progress).expiry_ms(), None);
        assert_eq!(Update::Hide.expiry_ms(), None);
    }

    #[test]
    fn a_refused_save_name_fits_in_the_label() {
        use crate::skills::{
            FileSkills,
            session::{Journal, save},
        };
        let metrics = Metrics::at_dpi(96);
        let label = unsafe { LabelDc::new(&metrics) }.unwrap();
        let measure = |text: &str| label.width(text);
        let dir = std::env::temp_dir().join(format!("howlpc-label-fit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = FileSkills::open(dir.join("skills.txt")).unwrap();
        for name in ["test", "remember the milk", "continue later", "uncheck all"] {
            let reply = save(&mut store, &mut Journal::default(), name);
            assert!(!reply.done, "{name}: {}", reply.message);
            assert!(measure(&reply.message) > 0, "the label font measures text");
            let lines = fit_lines(&reply.message, metrics.max_text_width(), measure);
            let whole = reply
                .message
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(lines.join(" "), whole, "shortened: {}", reply.message);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn text_coverage_is_dark_where_the_text_is_drawn() {
        let metrics = Metrics::at_dpi(96);
        let label = unsafe { LabelDc::new(&metrics) }.unwrap();
        let line = TargetRect {
            left: 4,
            top: 2,
            right: 96,
            bottom: 2 + metrics.line_height,
        };
        let coverage = unsafe { label.coverage(100, 24, &["Listening".into()], &[line]) }.unwrap();
        assert_eq!(coverage.len(), 100 * 24);
        assert!(coverage.iter().any(|&c| c > 200), "the text is drawn");
        assert!(
            coverage[..100].iter().all(|&c| c == 0),
            "nothing above the line"
        );
    }

    /// A Listening hint with the companion where it starts, and a target under
    /// the work area's middle.
    fn dragging_state() -> (State, TargetRect) {
        let metrics = Metrics::at_dpi(96);
        let work = TargetRect {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        };
        let target = TargetRect {
            left: 330,
            top: 290,
            right: 460,
            bottom: 390,
        };
        let pill = (100, 28);
        let scene = Scene {
            hint: DisplayHint {
                kind: HintKind::ConfirmationRequired,
                wolf: WolfState::Asking,
                text: "Confirm in the dialog".into(),
                target: Some(target),
                guide: None,
                details: None,
            },
            desktop: work,
            screens: vec![work],
            work,
            monitor: "DISPLAY1".into(),
            metrics,
            lines: vec![],
            pill,
            companion: companion(work, Some(target), None, pill, &metrics).unwrap(),
            fade: None,
        };
        let state = State {
            scene: Some(scene),
            ..State::default()
        };
        (state, target)
    }

    fn covers(state: &State, target: TargetRect) -> bool {
        let scene = state.scene.as_ref().unwrap();
        let keep_off = target.grown(scene.metrics.gap);
        scene.companion.bounds().intersection(keep_off).is_some()
    }

    #[test]
    fn dropping_the_companion_on_the_target_nudges_it_off_at_once() {
        let (mut state, target) = dragging_state();
        let start = state
            .scene
            .as_ref()
            .unwrap()
            .companion
            .anchor(&Metrics::at_dpi(96));
        assert!(state.start_drag(POINT {
            x: start.0,
            y: start.1
        }));
        assert!(state.drag_to(POINT { x: 374, y: 300 }, true));
        assert!(
            covers(&state, target),
            "the drag follows the pointer onto the target"
        );
        state.end_drag();
        assert!(state.drag.is_none());
        assert!(!covers(&state, target));
        assert_eq!(state.spots["DISPLAY1"], (374, 300), "the drop spot is kept");
    }

    #[test]
    fn a_move_without_the_button_ends_a_drag_that_missed_its_release() {
        let (mut state, target) = dragging_state();
        let start = state
            .scene
            .as_ref()
            .unwrap()
            .companion
            .anchor(&Metrics::at_dpi(96));
        state.start_drag(POINT {
            x: start.0,
            y: start.1,
        });
        state.drag_to(POINT { x: 374, y: 300 }, true);
        assert!(!state.drag_to(POINT { x: 700, y: 500 }, false));
        assert!(state.drag.is_none());
        assert!(!covers(&state, target));
        assert!(
            !state.drag_to(POINT { x: 10, y: 10 }, true),
            "no drag to follow"
        );
    }

    #[test]
    fn a_hint_after_a_missed_release_ends_the_drag_and_nudges_off_the_target() {
        let (mut state, target) = dragging_state();
        let start = state
            .scene
            .as_ref()
            .unwrap()
            .companion
            .anchor(&Metrics::at_dpi(96));
        state.start_drag(POINT {
            x: start.0,
            y: start.1,
        });
        state.drag_to(POINT { x: 374, y: 300 }, true);
        let hint = DisplayHint {
            kind: HintKind::ConfirmationRequired,
            wolf: WolfState::Asking,
            text: "Confirm in the dialog".into(),
            target: Some(target),
            guide: None,
            details: None,
        };
        state.update(Update::Show(hint), false);
        assert!(state.drag.is_none());
        assert!(!covers(&state, target));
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

    /// A guide's annotation window is up over its current control, the mouse reaches
    /// whatever is under every annotation, and the app in front keeps the focus.
    #[test]
    #[ignore = "needs an interactive Windows desktop"]
    fn guide_annotations_let_clicks_through_and_never_take_focus() {
        let front = unsafe { GetForegroundWindow() };
        let mut overlay = WindowsOverlay::new().unwrap();
        let rect = |left, top, right, bottom| TargetRect {
            left,
            top,
            right,
            bottom,
        };
        let save_as = rect(600, 400, 760, 430);
        let steps = [
            GuideStep {
                target: Some(rect(40, 60, 100, 84)),
                note: "Open File",
            },
            GuideStep {
                target: Some(save_as),
                note: "Choose \"Save as\"",
            },
        ];
        let hint = Hint {
            kind: HintKind::ConfirmationRequired,
            text: "\"Save as\" is in the File menu.",
        };
        overlay.show_guide(WolfState::Targeting, hint, &steps, 1);
        thread::sleep(Duration::from_millis(800));
        let ours = |hwnd: HWND| {
            let mut process = 0;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)) };
            process == std::process::id()
        };
        let class = |hwnd: HWND| {
            let mut name = [0u16; 64];
            let len = unsafe { GetClassNameW(hwnd, &mut name) };
            String::from_utf16_lossy(&name[..len.max(0) as usize])
        };
        let mut annotations = None;
        let mut after = None;
        while let Ok(hwnd) = unsafe { FindWindowExW(None, after, PASSIVE_CLASS, None) } {
            let mut area = RECT::default();
            if ours(hwnd)
                && unsafe { IsWindowVisible(hwnd) }.as_bool()
                && unsafe { GetWindowRect(hwnd, &mut area) }.is_ok()
                && area.left <= save_as.left
                && area.right >= save_as.right
                && area.top <= save_as.top
                && area.bottom >= save_as.bottom
            {
                annotations = Some(area);
            }
            after = Some(hwnd);
        }
        let area = annotations.expect("the annotation window covers the current control");
        for y in (area.top..area.bottom).step_by(4) {
            for x in (area.left..area.right).step_by(4) {
                let hit = unsafe { WindowFromPoint(POINT { x, y }) };
                assert!(
                    !ours(hit) || class(hit) == "HowlPCCompanionHead",
                    "({x}, {y}) hit the overlay's {}",
                    class(hit)
                );
            }
        }
        assert_eq!(unsafe { GetForegroundWindow() }, front, "focus stayed put");
        overlay.hide();
    }

    fn class_of(hwnd: HWND) -> String {
        let mut name = [0u16; 64];
        let len = unsafe { GetClassNameW(hwnd, &mut name) };
        String::from_utf16_lossy(&name[..len.max(0) as usize])
    }

    fn is_ours(hwnd: HWND) -> bool {
        let mut process = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)) };
        process == std::process::id()
    }

    /// The first visible window of `class` made by this process.
    fn find_ours(class: PCWSTR) -> Option<HWND> {
        let mut after = None;
        while let Ok(hwnd) = unsafe { FindWindowExW(None, after, class, None) } {
            if is_ours(hwnd) && unsafe { IsWindowVisible(hwnd) }.as_bool() {
                return Some(hwnd);
            }
            after = Some(hwnd);
        }
        None
    }

    /// The Details link is the pill's only clickable part, it never activates, and a
    /// click opens its run, leaving the foreground window alone.
    #[test]
    #[ignore = "needs an interactive Windows desktop"]
    fn the_pill_stays_click_through_except_details() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let front = unsafe { GetForegroundWindow() };
        let clicked = Arc::new(AtomicU64::new(0));
        let seen = clicked.clone();
        let mut overlay = WindowsOverlay::with_details(move |run| {
            seen.store(run, Ordering::SeqCst);
        })
        .unwrap();
        let hint = Hint {
            kind: HintKind::Progress,
            text: "Working",
        };
        overlay.show_wolf(WolfState::Working, hint, None);
        thread::sleep(Duration::from_millis(500));
        assert!(
            find_ours(DETAILS_CLASS).is_none(),
            "no Details link while the task runs"
        );
        let hint = Hint {
            kind: HintKind::Result,
            text: "Done: saved.",
        };
        overlay.show_ending(WolfState::Done, hint, None, Some(Details { run: 9 }));
        thread::sleep(Duration::from_millis(500));
        let details = find_ours(DETAILS_CLASS).expect("the Details link is up");
        let pill = find_ours(CLASS).expect("the pill is up");
        let mut area = RECT::default();
        unsafe { GetWindowRect(pill, &mut area) }.unwrap();
        let over_text = POINT {
            x: area.left + 20,
            y: (area.top + area.bottom) / 2,
        };
        let hit = unsafe { WindowFromPoint(over_text) };
        assert!(
            !is_ours(hit),
            "the pill stays click-through: ({}, {}) hit {}",
            over_text.x,
            over_text.y,
            class_of(hit)
        );
        let mut link = RECT::default();
        unsafe { GetWindowRect(details, &mut link) }.unwrap();
        let over_link = POINT {
            x: (link.left + link.right) / 2,
            y: (link.top + link.bottom) / 2,
        };
        assert_eq!(
            unsafe { WindowFromPoint(over_link) },
            details,
            "the Details link takes the mouse"
        );
        assert_eq!(
            unsafe { GetForegroundWindow() },
            front,
            "showing the link left the focus alone"
        );
        let activate = unsafe {
            SendMessageW(
                details,
                WM_MOUSEACTIVATE,
                Some(WPARAM(front.0 as usize)),
                Some(LPARAM(WM_LBUTTONDOWN as isize)),
            )
        };
        assert_eq!(activate, LRESULT(MA_NOACTIVATE as isize), "never activates");
        unsafe {
            SendMessageW(details, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(LPARAM(0)));
            SendMessageW(details, WM_LBUTTONUP, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(clicked.load(Ordering::SeqCst), 9, "the click opens its run");
        assert_eq!(
            unsafe { GetForegroundWindow() },
            front,
            "and the focus stayed put"
        );
        overlay.hide();
    }

    /// The pill's new states at 100, 125 and 150%, as PNGs for a reviewer.
    #[test]
    fn the_pill_renders_every_new_state_to_png() {
        let long: String = "Saved the notes as notes-december.txt in Documents, then closed \
             the editor and the two dialogs it had left open. Nothing else was changed, and \
             the file keeps its name. "
            .repeat(3)
            .chars()
            .take(300)
            .collect();
        let question =
            "Should I use Save a copy and pick PDF instead? Type your answer to continue.";
        let states = [
            (
                "first-esc",
                HintKind::Progress,
                WolfState::Working,
                "Press Esc again to stop".to_owned(),
                None,
            ),
            (
                "done",
                HintKind::Result,
                WolfState::Done,
                format!("Done: {long}"),
                Some(7),
            ),
            (
                "stopped",
                HintKind::Result,
                WolfState::Stopped,
                "Stopped. 2 steps done.".to_owned(),
                Some(7),
            ),
            (
                "needs-you",
                HintKind::ConfirmationRequired,
                WolfState::Idle,
                question.to_owned(),
                Some(7),
            ),
        ];
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/overlay-renders");
        for dpi in [96, 120, 144] {
            for (name, kind, wolf, text, details) in &states {
                let (canvas, lines, at) = render_pill(dpi, *kind, *wolf, text, *details);
                assert!(lines <= 2, "{name} at {dpi}: {lines} lines");
                if *name == "done" {
                    assert_eq!(lines, 2, "the long reply wraps");
                }
                let colors: std::collections::HashSet<u32> =
                    canvas.pixels.iter().copied().collect();
                assert!(
                    colors.len() > 8,
                    "{name} at {dpi} drew {} colours",
                    colors.len()
                );
                if let Some(at) = at {
                    let orange = |x: i32, y: i32| {
                        let pixel = canvas.pixel(x, y);
                        ((pixel >> 16) & 0xff) > ((pixel >> 8) & 0xff) + 30
                    };
                    let word = (at.text.top..at.text.bottom)
                        .flat_map(|y| (at.text.left..at.text.right).map(move |x| (x, y)))
                        .filter(|&(x, y)| orange(x, y))
                        .count();
                    assert!(
                        word > 10,
                        "{name} at {dpi}: the Details word is drawn ({word} pixels)"
                    );
                    assert!(
                        (at.text.top..at.text.bottom)
                            .any(|y| (at.text.left..at.text.right).all(|x| orange(x, y))),
                        "{name} at {dpi}: the word is underlined"
                    );
                }
                save_png(&dir, &format!("{name}-{dpi}"), &canvas);
            }
        }
    }

    /// The Details word and its underline use the preview's link accent, not the
    /// signal orange the pill's wolf uses.
    #[test]
    fn the_details_word_uses_the_link_accent() {
        // The preview's --acc: the link's own accent, not the pill's signal orange.
        const ACCENT: u32 = 0xb4461b;
        for dpi in [96, 120, 144] {
            let (canvas, _, at) = render_pill(
                dpi,
                HintKind::Result,
                WolfState::Done,
                "Done: saved.",
                Some(7),
            );
            let at = at.expect("an ending with Details");
            let pixels = (at.text.top..at.text.bottom)
                .flat_map(|y| (at.text.left..at.text.right).map(move |x| (x, y)))
                .map(|(x, y)| canvas.pixel(x, y))
                .collect::<Vec<u32>>();
            let nearest = pixels
                .iter()
                .min_by_key(|&&pixel| {
                    let distance = |color: u32| {
                        (0..3)
                            .map(|i| {
                                let shift = 8 * i;
                                i64::from((pixel >> shift) & 0xff)
                                    - i64::from((color >> shift) & 0xff)
                            })
                            .map(i64::abs)
                            .sum::<i64>()
                    };
                    distance(ACCENT)
                })
                .copied()
                .unwrap_or(0);
            assert!(
                pixels.contains(&ACCENT),
                "{dpi} DPI: no pixel is the link accent {ACCENT:06x}, nearest {nearest:06x}"
            );
        }
    }

    /// The pill as the overlay draws it at `dpi`, how many lines its text took, and
    /// where its Details link went.
    fn render_pill(
        dpi: u32,
        kind: HintKind,
        wolf: WolfState,
        text: &str,
        details: Option<u64>,
    ) -> (Canvas, usize, Option<DetailsBox>) {
        let metrics = Metrics::at_dpi(dpi);
        let label = unsafe { LabelDc::new(&metrics) }.unwrap();
        let details_width = details.map(|_| label.width(DETAILS_TEXT)).unwrap_or(0);
        let details_room = details
            .map(|_| metrics.details_room(details_width))
            .unwrap_or(0);
        let text_width = match details {
            Some(_) => metrics.max_text_width_with_details(details_width),
            None => metrics.max_text_width(),
        };
        let lines = fit_lines(text, text_width, |text| label.width(text));
        let widest = lines
            .iter()
            .map(|line| label.width(line))
            .max()
            .unwrap_or(0);
        let pill = match details {
            Some(_) => metrics.ending_pill_size(widest + details_room, lines.len()),
            None => metrics.pill_size(widest, lines.len()),
        };
        let work = TargetRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let companion = companion(work, None, None, pill, &metrics).unwrap();
        let mut canvas = paint_pill(&companion, &metrics, dot_color(kind, wolf), GLASS_SURFACE);
        let boxes = text_boxes_ending(&companion, &metrics, lines.len(), details_room);
        let coverage =
            unsafe { label.coverage(canvas.width, canvas.height, &lines, &boxes) }.unwrap();
        canvas.tint(&coverage, INK);
        let at = details.map(|_| details_box(&companion, &metrics, details_width));
        if let Some(at) = &at {
            paint_details(&mut canvas, at);
            unsafe { paint_details_text(&mut canvas, &label, at) }.unwrap();
        }
        (canvas, lines.len(), at)
    }

    /// Writes the pill over white as `dir/name.png`.
    fn save_png(dir: &std::path::Path, name: &str, canvas: &Canvas) {
        std::fs::create_dir_all(dir).unwrap();
        let file = std::fs::File::create(dir.join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(
            std::io::BufWriter::new(file),
            canvas.width as u32,
            canvas.height as u32,
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let mut rgba = Vec::with_capacity(canvas.pixels.len() * 4);
        for &pixel in &canvas.pixels {
            let alpha = pixel >> 24;
            let over_white = |channel: u32| (channel + 255 - alpha).min(255) as u8;
            rgba.extend_from_slice(&[
                over_white((pixel >> 16) & 0xff),
                over_white((pixel >> 8) & 0xff),
                over_white(pixel & 0xff),
                255,
            ]);
        }
        writer.write_image_data(&rgba).unwrap();
    }
}
