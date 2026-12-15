//! The safety controls on a Windows desktop: a small Stop bar that takes clicks without
//! taking focus, low-level input hooks that pause a command when the user touches the
//! mouse or keyboard, release of any key or button Zipline left held, and a
//! confirmation box that cancels itself when nobody answers.
//!
//! The overlay's outline and label let clicks through to the app underneath, so they
//! cannot hold a button. The Stop bar is its own topmost, non-activating tool window in
//! the corner of the work area above the tray: always in the same place, reachable with
//! one click, and clicking it never moves focus away from the app Zipline is driving.

use super::{
    Held, HeldInputs, Input, InputWatch, MouseButton, PAUSED_TEXT, PauseLatch, WORKING_TEXT,
    bar_origin, confirm_caption, confirm_note, seconds_left, timed_answer,
};
use crate::activity_log::Answer;
use std::{
    mem::size_of,
    path::Path,
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_WINDOW, CreateFontW, DEFAULT_CHARSET,
            DEFAULT_PITCH, DeleteObject, FW_NORMAL, FW_SEMIBOLD, GetSysColorBrush, HFONT,
            OUT_DEFAULT_PRECIS,
        },
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            HiDpi::GetDpiForSystem,
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
                KEYBDINPUT, KEYEVENTF_KEYUP, MOUSE_EVENT_FLAGS, MOUSEEVENTF_LEFTUP,
                MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTUP, MOUSEINPUT, SendInput, VIRTUAL_KEY,
                VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, PCWSTR, w},
};

/// Posted to the owner window when the user touched the mouse or keyboard.
pub const PAUSE_EVENT: u32 = WM_APP + 9;
/// Posted to the owner window when the user chose Continue on the Stop bar.
pub const RESUME_EVENT: u32 = WM_APP + 10;

const BAR_CLASS: PCWSTR = w!("ZiplineSafetyBar");
const CONTINUE_ID: usize = 1;
const STOP_ID: usize = 2;
/// The bar's size and margin at 96 DPI.
const BAR_SIZE: (i32, i32) = (440, 40);
const BAR_MARGIN: i32 = 12;
const SS_CENTERIMAGE: u32 = 0x0200;
const SS_ENDELLIPSIS: u32 = 0x4000;
const CONFIRM_TICK_MS: u32 = 250;

static OWNER: AtomicIsize = AtomicIsize::new(0);
static STOP_MESSAGE: AtomicU32 = AtomicU32::new(0);
static WATCH: Mutex<Option<InputWatch>> = Mutex::new(None);
static HELD: Mutex<HeldInputs> = Mutex::new(HeldInputs(Vec::new()));
/// A pause was posted and not yet answered, so the hooks post no more.
static PAUSE_POSTED: AtomicBool = AtomicBool::new(false);
static CLOCK: OnceLock<Instant> = OnceLock::new();
static CONFIRMING: Mutex<Option<Confirming>> = Mutex::new(None);

fn now_ms() -> u32 {
    CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u32
}

fn cursor() -> Option<(i32, i32)> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }
        .ok()
        .map(|()| (point.x, point.y))
}

/// The Stop bar and the input hooks, owned by the tray's window thread.
pub struct SafetyControls {
    owner: HWND,
    bar: Option<Bar>,
    hooks: Option<Hooks>,
    shown: Option<bool>,
}

impl SafetyControls {
    /// `stop_message` is what the Stop button posts to `owner`: the same message the
    /// double-Esc stop key posts, so both stop a command the same way.
    pub fn new(owner: HWND, stop_message: u32) -> Self {
        OWNER.store(owner.0 as isize, Ordering::SeqCst);
        STOP_MESSAGE.store(stop_message, Ordering::SeqCst);
        Self {
            owner,
            bar: None,
            hooks: None,
            shown: None,
        }
    }

    /// Match the controls to the command: the bar shows while a command listens or runs,
    /// and touching the mouse or keyboard pauses it only while it acts.
    pub fn sync(&mut self, active: bool, working: bool, pause: &PauseLatch) {
        if working {
            pause.arm();
            if self.hooks.is_none() {
                self.hooks = Hooks::install(InputWatch::new(now_ms(), cursor()));
            }
        } else {
            pause.disarm();
            self.hooks = None;
        }
        let wanted = active.then(|| pause.is_paused());
        if wanted == self.shown {
            return;
        }
        self.shown = wanted;
        match wanted {
            Some(paused) => {
                if self.bar.is_none() {
                    self.bar = unsafe { Bar::create(self.owner) };
                }
                if let Some(bar) = &self.bar {
                    unsafe { bar.show(paused) };
                }
            }
            None => {
                if let Some(bar) = &self.bar {
                    unsafe { bar.hide() };
                }
            }
        }
    }

    /// The hooks saw the user's hand. True when this paused the command.
    pub fn touched(&mut self, pause: &PauseLatch) -> bool {
        if !pause.touched() {
            return false;
        }
        release_held();
        true
    }

    /// The user chose Continue. True when the command was paused.
    pub fn resume(&mut self, pause: &PauseLatch) -> bool {
        if !pause.resume() {
            return false;
        }
        *WATCH.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(InputWatch::after_continue(now_ms(), cursor()));
        PAUSE_POSTED.store(false, Ordering::SeqCst);
        true
    }

    /// The command is being stopped: let go of anything Zipline still holds.
    pub fn stopping(&mut self) {
        release_held();
    }
}

impl Drop for SafetyControls {
    fn drop(&mut self) {
        self.hooks = None;
        self.bar = None;
        OWNER.store(0, Ordering::SeqCst);
    }
}

struct Hooks {
    mouse: Option<HHOOK>,
    keyboard: Option<HHOOK>,
}

impl Hooks {
    fn install(watch: InputWatch) -> Option<Self> {
        *WATCH.lock().unwrap_or_else(PoisonError::into_inner) = Some(watch);
        *HELD.lock().unwrap_or_else(PoisonError::into_inner) = HeldInputs::default();
        PAUSE_POSTED.store(false, Ordering::SeqCst);
        unsafe {
            let instance = GetModuleHandleW(None)
                .ok()
                .map(|module| HINSTANCE(module.0));
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), instance, 0).ok();
            let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), instance, 0).ok();
            (mouse.is_some() || keyboard.is_some()).then_some(Self { mouse, keyboard })
        }
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        unsafe {
            for hook in [self.mouse, self.keyboard].into_iter().flatten() {
                let _ = UnhookWindowsHookEx(hook);
            }
        }
        *WATCH.lock().unwrap_or_else(PoisonError::into_inner) = None;
        // The command ended: nothing Zipline pressed may stay down.
        release_held();
    }
}

fn observe(input: Option<Input>, held: Option<(Held, bool)>, injected: bool) {
    if let Some((key, down)) = held {
        HELD.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .observe(key, down, injected);
    }
    let Some(input) = input else {
        return;
    };
    let touched = WATCH
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        .is_some_and(|watch| watch.touched(input, now_ms(), injected));
    if touched && !PAUSE_POSTED.swap(true, Ordering::SeqCst) {
        let owner = OWNER.load(Ordering::SeqCst);
        if owner != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(owner as *mut _)),
                    PAUSE_EVENT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

/// Sees every mouse event and always passes it on.
unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let event = &*(lparam.0 as *const MSLLHOOKSTRUCT);
            let injected = event.flags & LLMHF_INJECTED != 0;
            let button = |button, down| Some((Held::Button(button), down));
            let (input, held) = match wparam.0 as u32 {
                WM_MOUSEMOVE => (
                    Some(Input::MouseMove {
                        x: event.pt.x,
                        y: event.pt.y,
                    }),
                    None,
                ),
                WM_LBUTTONDOWN => (Some(Input::MouseButton), button(MouseButton::Left, true)),
                WM_RBUTTONDOWN => (Some(Input::MouseButton), button(MouseButton::Right, true)),
                WM_MBUTTONDOWN => (Some(Input::MouseButton), button(MouseButton::Middle, true)),
                WM_XBUTTONDOWN => (Some(Input::MouseButton), None),
                WM_LBUTTONUP => (None, button(MouseButton::Left, false)),
                WM_RBUTTONUP => (None, button(MouseButton::Right, false)),
                WM_MBUTTONUP => (None, button(MouseButton::Middle, false)),
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => (Some(Input::Wheel), None),
                _ => (None, None),
            };
            observe(input, held, injected);
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

/// Sees every key and always passes it on, so the app in front still gets it.
unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let key = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let injected = key.flags.0 & LLKHF_INJECTED.0 != 0;
            match wparam.0 as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => observe(
                    Some(Input::KeyDown(key.vkCode)),
                    Some((Held::Key(key.vkCode), true)),
                    injected,
                ),
                WM_KEYUP | WM_SYSKEYUP => {
                    observe(None, Some((Held::Key(key.vkCode), false)), injected)
                }
                _ => {}
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

/// Let go of every key and button Zipline's own input pressed and that is still down.
fn release_held() {
    let held = HELD.lock().unwrap_or_else(PoisonError::into_inner).take();
    let inputs: Vec<INPUT> = held
        .into_iter()
        .filter_map(|held| {
            let virtual_key = match held {
                Held::Key(key) => key as u16,
                Held::Button(MouseButton::Left) => VK_LBUTTON.0,
                Held::Button(MouseButton::Right) => VK_RBUTTON.0,
                Held::Button(MouseButton::Middle) => VK_MBUTTON.0,
            };
            if unsafe { GetAsyncKeyState(i32::from(virtual_key)) } >= 0 {
                return None;
            }
            Some(match held {
                Held::Key(_) => key_up(virtual_key),
                Held::Button(button) => mouse_up(match button {
                    MouseButton::Left => MOUSEEVENTF_LEFTUP,
                    MouseButton::Right => MOUSEEVENTF_RIGHTUP,
                    MouseButton::Middle => MOUSEEVENTF_MIDDLEUP,
                }),
            })
        })
        .collect();
    if !inputs.is_empty() {
        unsafe {
            SendInput(&inputs, size_of::<INPUT>() as i32);
        }
    }
}

fn key_up(virtual_key: u16) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(virtual_key),
                wScan: 0,
                dwFlags: KEYBD_EVENT_FLAGS(KEYEVENTF_KEYUP.0),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse_up(flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// The Stop bar: a line of text, Continue (only while paused) and Stop, which keeps its
/// place so a pause that starts while the pointer travels to it cannot move it away.
struct Bar {
    window: HWND,
    label: HWND,
    resume: HWND,
    font: HFONT,
}

impl Bar {
    unsafe fn create(owner: HWND) -> Option<Self> {
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None).ok()?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(bar_proc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW).ok()?,
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: BAR_CLASS,
                ..Default::default()
            };
            // A second registration fails harmlessly when the bar is created again.
            RegisterClassW(&class);
            let dpi = GetDpiForSystem() as i32;
            let scale = |value: i32| (value * dpi + 48) / 96;
            let window = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                BAR_CLASS,
                w!("Zipline · Stop"),
                WS_POPUP | WS_BORDER,
                0,
                0,
                scale(BAR_SIZE.0),
                scale(BAR_SIZE.1),
                Some(owner),
                None,
                Some(instance),
                None,
            )
            .ok()?;
            let font = CreateFontW(
                -scale(14),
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
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH.0.into(),
                w!("Segoe UI"),
            );
            let child = |class: PCWSTR, text: PCWSTR, style: u32, rect: [i32; 4], id: usize| {
                let [x, y, width, height] = rect.map(scale);
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    text,
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                    x,
                    y,
                    width,
                    height,
                    Some(window),
                    Some(HMENU(id as *mut _)),
                    Some(instance),
                    None,
                )
                .ok()?;
                SendMessageW(
                    hwnd,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
                Some(hwnd)
            };
            let label = child(
                w!("STATIC"),
                PCWSTR::null(),
                SS_CENTERIMAGE | SS_ENDELLIPSIS,
                [12, 0, 284, 38],
                0,
            )?;
            let resume = child(
                w!("BUTTON"),
                w!("&Continue"),
                BS_PUSHBUTTON as u32,
                [302, 6, 68, 28],
                CONTINUE_ID,
            )?;
            let stop = child(
                w!("BUTTON"),
                w!("&Stop"),
                BS_PUSHBUTTON as u32,
                [376, 6, 56, 28],
                STOP_ID,
            )?;
            let bold = CreateFontW(
                -scale(14),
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
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH.0.into(),
                w!("Segoe UI"),
            );
            SendMessageW(
                stop,
                WM_SETFONT,
                Some(WPARAM(bold.0 as usize)),
                Some(LPARAM(1)),
            );
            BOLD.store(bold.0 as isize, Ordering::SeqCst);
            Some(Self {
                window,
                label,
                resume,
                font,
            })
        }
    }

    unsafe fn show(&self, paused: bool) {
        unsafe {
            let text: Vec<u16> = if paused { PAUSED_TEXT } else { WORKING_TEXT }
                .encode_utf16()
                .chain([0])
                .collect();
            let _ = SetWindowTextW(self.label, PCWSTR(text.as_ptr()));
            let _ = ShowWindow(self.resume, if paused { SW_SHOWNA } else { SW_HIDE });
            let mut work = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut work as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            let dpi = GetDpiForSystem() as i32;
            let scale = |value: i32| (value * dpi + 48) / 96;
            let size = (scale(BAR_SIZE.0), scale(BAR_SIZE.1));
            let (x, y) = bar_origin(
                [work.left, work.top, work.right, work.bottom],
                size,
                scale(BAR_MARGIN),
            );
            let _ = SetWindowPos(
                self.window,
                Some(HWND_TOPMOST),
                x,
                y,
                size.0,
                size.1,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    unsafe fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.window, SW_HIDE);
        }
    }
}

static BOLD: AtomicIsize = AtomicIsize::new(0);

impl Drop for Bar {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.window);
            let _ = DeleteObject(self.font.into());
            let bold = BOLD.swap(0, Ordering::SeqCst);
            if bold != 0 {
                let _ = DeleteObject(HFONT(bold as *mut _).into());
            }
        }
    }
}

unsafe extern "system" fn bar_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            // A click on the bar must not take focus from the app Zipline is driving.
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_COMMAND => {
                let posted = match wparam.0 & 0xffff {
                    STOP_ID => STOP_MESSAGE.load(Ordering::SeqCst),
                    CONTINUE_ID => RESUME_EVENT,
                    _ => 0,
                };
                let owner = OWNER.load(Ordering::SeqCst);
                if posted != 0 && owner != 0 {
                    let _ = PostMessageW(Some(HWND(owner as *mut _)), posted, WPARAM(0), LPARAM(0));
                }
                LRESULT(0)
            }
            // Alt+F4 must not remove the only clickable Stop.
            WM_CLOSE => LRESULT(0),
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

struct Confirming {
    owner: isize,
    started: Instant,
    limit: Duration,
    timer: usize,
}

/// Ask with OK and Cancel, Cancel the default. The caption counts down; when `limit`
/// passes with no answer the box presses Cancel itself. Only OK clicked in time approves.
pub unsafe fn confirm_timed(owner: HWND, question: &str, limit: Duration) -> Answer {
    unsafe {
        let text: Vec<u16> = format!("{question}\r\n\r\n{}", confirm_note(limit))
            .encode_utf16()
            .chain([0])
            .collect();
        let caption: Vec<u16> = confirm_caption(seconds_left(Duration::ZERO, limit))
            .encode_utf16()
            .chain([0])
            .collect();
        let started = Instant::now();
        let timer = SetTimer(None, 0, CONFIRM_TICK_MS, Some(confirm_tick));
        *CONFIRMING.lock().unwrap_or_else(PoisonError::into_inner) = Some(Confirming {
            owner: owner.0 as isize,
            started,
            limit,
            timer,
        });
        let result = MessageBoxW(
            Some(owner),
            PCWSTR(text.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST,
        );
        let waited = started.elapsed();
        CONFIRMING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if timer != 0 {
            let _ = KillTimer(None, timer);
        }
        timed_answer(result == IDOK, waited, limit)
    }
}

unsafe extern "system" fn confirm_tick(_: HWND, _: u32, _: usize, _: u32) {
    unsafe {
        let (owner, left, timer) = {
            let confirming = CONFIRMING.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(confirming) = confirming.as_ref() else {
                return;
            };
            (
                confirming.owner,
                seconds_left(confirming.started.elapsed(), confirming.limit),
                confirming.timer,
            )
        };
        let Some(dialog) = find_box(owner) else {
            return;
        };
        if left == 0 {
            let _ = KillTimer(None, timer);
            let _ = PostMessageW(
                Some(dialog),
                WM_COMMAND,
                WPARAM(IDCANCEL.0 as usize),
                LPARAM(0),
            );
        } else {
            let caption: Vec<u16> = confirm_caption(left).encode_utf16().chain([0]).collect();
            let _ = SetWindowTextW(dialog, PCWSTR(caption.as_ptr()));
        }
    }
}

/// The message box on this thread owned by `owner`.
unsafe fn find_box(owner: isize) -> Option<HWND> {
    struct Search {
        owner: isize,
        found: Option<HWND>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
        unsafe {
            let search = &mut *(param.0 as *mut Search);
            let mut class = [0u16; 16];
            let length = GetClassNameW(hwnd, &mut class).max(0) as usize;
            let owned =
                GetWindow(hwnd, GW_OWNER).is_ok_and(|parent| parent.0 as isize == search.owner);
            if owned && String::from_utf16_lossy(&class[..length]) == "#32770" {
                search.found = Some(hwnd);
                return BOOL(0);
            }
            BOOL(1)
        }
    }
    let mut search = Search { owner, found: None };
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(visit),
            LPARAM(&mut search as *mut Search as isize),
        );
    }
    search.found
}

/// Ask before clearing the log: it is the user's record and cannot be brought back.
pub unsafe fn confirm_clear(owner: HWND) -> bool {
    unsafe {
        MessageBoxW(
            Some(owner),
            w!(
                "Clear the activity log? Every entry is removed from this PC and cannot be brought back."
            ),
            w!("Zipline · Clear activity log"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION | MB_SETFOREGROUND,
        ) == IDYES
    }
}

/// Open the log in Notepad, which shows plain text and is on every Windows PC.
pub fn open_log(path: &Path) -> std::io::Result<()> {
    std::process::Command::new("notepad.exe")
        .arg(path)
        .spawn()
        .map(drop)
}
