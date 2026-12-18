//! The Try it demo's scratch note: a small window of Howl's own with one single-line text
//! box, whose value UI Automation sets in the background, so the demo never takes focus.
//! The demo acts only on this note, and closing it leaves nothing behind: no file is
//! written.

use crate::{live::TargetWindow, wizard};
use std::sync::OnceLock;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{COLOR_WINDOW, DEFAULT_GUI_FONT, GetStockObject, GetSysColorBrush},
        System::LibraryLoader::GetModuleHandleW,
        UI::{HiDpi::GetDpiForSystem, WindowsAndMessaging::*},
    },
    core::{Error, PCWSTR, Result, w},
};

const CLASS: PCWSTR = w!("HowlPCDemoNote");
pub const TITLE: &str = "Howl demo note";
const FRAME: WINDOW_STYLE = WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0);
/// The note's client size and the gap to the wizard, at 96 DPI.
const WIDTH: i32 = 360;
const HEIGHT: i32 = 76;
const GAP: i32 = 8;
const ES_AUTOHSCROLL: u32 = 0x0080;

unsafe extern "system" fn note_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

pub struct DemoNote {
    window: HWND,
    #[cfg_attr(not(test), allow(dead_code))]
    edit: HWND,
}

impl DemoNote {
    /// Open an empty note beside `wizard` (or at the work area's top left), shown without
    /// taking focus. Call on a thread that pumps messages; the note belongs to it.
    pub fn open(wizard: Option<HWND>) -> Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            static REGISTERED: OnceLock<bool> = OnceLock::new();
            let registered = *REGISTERED.get_or_init(|| {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(note_proc),
                    hInstance: instance,
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                    lpszClassName: CLASS,
                    ..Default::default()
                }) != 0
            });
            if !registered {
                return Err(Error::from_thread());
            }
            let dpi = GetDpiForSystem() as i32;
            let scale = |value: i32| (value * dpi + 48) / 96;
            let mut frame = RECT {
                right: scale(WIDTH),
                bottom: scale(HEIGHT),
                ..Default::default()
            };
            AdjustWindowRectEx(&mut frame, FRAME, false, WINDOW_EX_STYLE(0))?;
            let size = (frame.right - frame.left, frame.bottom - frame.top);
            let mut work = RECT::default();
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&raw mut work).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )?;
            let mut beside = RECT {
                left: work.left,
                top: work.top,
                right: work.left,
                bottom: work.top,
            };
            if let Some(wizard) = wizard {
                GetWindowRect(wizard, &mut beside)?;
            }
            let (x, y) = wizard::note_position(
                [beside.left, beside.top, beside.right, beside.bottom],
                size,
                [work.left, work.top, work.right, work.bottom],
                scale(GAP),
            );
            let title: Vec<u16> = TITLE.encode_utf16().chain([0]).collect();
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS,
                PCWSTR(title.as_ptr()),
                FRAME,
                x,
                y,
                size.0,
                size.1,
                None,
                None,
                Some(instance),
                None,
            )?;
            let font = LPARAM(GetStockObject(DEFAULT_GUI_FONT).0 as isize);
            let child =
                |class: PCWSTR, text: PCWSTR, style: u32, ex: WINDOW_EX_STYLE, rect: [i32; 4]| {
                    CreateWindowExW(
                        ex,
                        class,
                        text,
                        WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
                        scale(rect[0]),
                        scale(rect[1]),
                        scale(rect[2]),
                        scale(rect[3]),
                        Some(window),
                        None,
                        Some(instance),
                        None,
                    )
                    .inspect(|control| {
                        SendMessageW(
                            *control,
                            WM_SETFONT,
                            Some(WPARAM(font.0 as usize)),
                            Some(LPARAM(1)),
                        );
                    })
                };
            let made = child(
                w!("STATIC"),
                w!("Scratch note. Howl closes it when you leave the Try it step."),
                0,
                WINDOW_EX_STYLE(0),
                [12, 10, WIDTH - 24, 20],
            )
            .and_then(|_| {
                child(
                    w!("EDIT"),
                    w!(""),
                    WS_TABSTOP.0 | ES_AUTOHSCROLL,
                    WS_EX_CLIENTEDGE,
                    [12, 38, WIDTH - 24, 24],
                )
            });
            let edit = match made {
                Ok(edit) => edit,
                Err(error) => {
                    let _ = DestroyWindow(window);
                    return Err(error);
                }
            };
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
            Ok(Self { window, edit })
        }
    }

    pub fn target(&self) -> TargetWindow {
        TargetWindow {
            hwnd: self.window.0 as isize,
            title: TITLE.into(),
        }
    }

    #[cfg(test)]
    fn text(&self) -> String {
        let mut buffer = [0u16; 256];
        let len = unsafe { GetWindowTextW(self.edit, &mut buffer) };
        String::from_utf16_lossy(&buffer[..len.max(0) as usize])
    }
}

impl Drop for DemoNote {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(Some(self.window)).as_bool() {
                let _ = DestroyWindow(self.window);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{live, shell::NoPresenter};
    use howlpc::{core::contract::StepOutcome, verification::contract::Verification};
    use std::{
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetForegroundWindow, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };

    /// The note on a thread of its own that pumps its messages, as the tray's window
    /// thread does, until `close` says to drop it. Reports the note, then its text and
    /// whether its window outlived it.
    fn note_thread(
        opened: mpsc::Sender<(isize, isize)>,
        close: mpsc::Receiver<()>,
    ) -> thread::JoinHandle<(String, bool)> {
        thread::spawn(move || {
            let note = DemoNote::open(None).expect("open the demo note");
            let foreground = unsafe { GetForegroundWindow() }.0 as isize;
            opened.send((note.target().hwnd, foreground)).unwrap();
            let deadline = Instant::now() + Duration::from_secs(60);
            while close.try_recv().is_err() && Instant::now() < deadline {
                unsafe {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                thread::sleep(Duration::from_millis(10));
            }
            let text = note.text();
            let window = note.window;
            drop(note);
            (text, unsafe { IsWindow(Some(window)) }.as_bool())
        })
    }

    fn probe_value_pattern(hwnd: isize) {
        use windows::Win32::{
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            },
            UI::Accessibility::*,
        };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).unwrap();
            let root = automation.ElementFromHandle(HWND(hwnd as *mut _)).unwrap();
            let all = root
                .FindAll(
                    TreeScope_Descendants,
                    &automation.CreateTrueCondition().unwrap(),
                )
                .unwrap();
            for index in 0..all.Length().unwrap() {
                let element = all.GetElement(index).unwrap();
                let value = element.GetCurrentPattern(UIA_ValuePatternId);
                println!(
                    "  probe: type {:?} name {:?} class {:?} value pattern {:?} focusable {:?}",
                    element.CurrentControlType().map(|id| id.0),
                    element.CurrentName().map(|name| name.to_string()),
                    element.CurrentClassName().map(|name| name.to_string()),
                    value.as_ref().map(|_| "yes").map_err(|error| error.code()),
                    element.CurrentIsKeyboardFocusable(),
                );
                if element.CurrentControlType().map(|id| id.0) == Ok(50004) {
                    let pattern: IUIAutomationValuePattern =
                        element.GetCurrentPatternAs(UIA_ValuePatternId).unwrap();
                    let before = GetForegroundWindow().0 as isize;
                    pattern
                        .SetValue(&windows::core::BSTR::from("probe"))
                        .unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    let after = GetForegroundWindow().0 as isize;
                    pattern.SetValue(&windows::core::BSTR::from("")).unwrap();
                    println!("  probe: direct SetValue foreground {before} -> {after}");
                }
            }
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn the_demo_types_its_line_into_the_note_without_focus_and_closing_leaves_nothing() {
        let (opened_tx, opened) = mpsc::channel();
        let (close, close_rx) = mpsc::channel();
        let ui = note_thread(opened_tx, close_rx);
        let (hwnd, shown_over) = opened.recv().unwrap();
        thread::sleep(Duration::from_millis(500));
        let before = unsafe { GetForegroundWindow() }.0 as isize;
        println!("  note {hwnd}; in front when shown: {shown_over}; after settling: {before}");
        assert_ne!(shown_over, hwnd, "the note opens without taking focus");
        assert_ne!(before, hwnd, "the note does not take focus after it opens");
        probe_value_pattern(hwnd);
        let target = TargetWindow {
            hwnd,
            title: TITLE.into(),
        };

        let (_, result) = live::run_on_window(
            &target,
            wizard::DEMO_INSTRUCTION,
            false,
            None,
            &mut NoPresenter,
        );
        assert_eq!(
            result.outcome,
            StepOutcome::Completed(Verification::Verified),
            "{}",
            result.message
        );
        assert_eq!(result.confirmation, None);
        assert_eq!(
            unsafe { GetForegroundWindow() }.0 as isize,
            before,
            "typing left focus where it was"
        );

        close.send(()).unwrap();
        let (text, outlived) = ui.join().unwrap();
        assert_eq!(text, wizard::DEMO_LINE);
        assert!(!outlived, "closing the demo destroys its note");
        println!("  the demo typed {text:?} into its own note and closed it");
    }
}
