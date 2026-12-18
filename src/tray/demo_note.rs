//! The Try it demo's scratch note: a small window with one single-line text box, shown
//! by a second Howl process that does nothing else. Howl acts on it across processes,
//! as on any app: a focus change UI Automation makes while setting a value in Howl's
//! own process would bring the note to the front. The demo acts only on this note,
//! and closing it ends that process and leaves nothing behind: no file is written.

use crate::{live::TargetWindow, wizard};
use std::{
    env, io,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{COLOR_WINDOW, DEFAULT_GUI_FONT, GetStockObject, GetSysColorBrush},
        System::LibraryLoader::{GetModuleHandleW, LoadLibraryW},
        UI::{HiDpi::GetDpiForSystem, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};

/// Set on the note's process: the wizard's window rectangle as "left,top,right,bottom",
/// or empty to open the note at the work area's top left.
const PLACE: &str = "HOWLPC_DEMO_NOTE";
const CLASS: PCWSTR = w!("HowlPCDemoNote");
pub const TITLE: &str = "Howl demo note";
const FRAME: WINDOW_STYLE = WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0);
/// The note's client size and the gap to the wizard, at 96 DPI.
const WIDTH: i32 = 360;
const HEIGHT: i32 = 76;
const GAP: i32 = 8;
const ES_AUTOHSCROLL: u32 = 0x0080;
const STARTUP: Duration = Duration::from_secs(5);

/// Whether this process was started to show the demo note, and where.
pub fn requested() -> Option<String> {
    env::var(PLACE).ok()
}

/// Show the note and run until it closes. The process does nothing else.
pub fn serve(place: &str) {
    let beside = place
        .split(',')
        .map(|part| part.trim().parse::<i32>().ok())
        .collect::<Option<Vec<_>>>()
        .and_then(|parts| <[i32; 4]>::try_from(parts).ok());
    if unsafe { create(beside) }.is_err() {
        return;
    }
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn note_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if message == WM_DESTROY {
            PostQuitMessage(0);
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

/// Create the note beside `beside`, a window rectangle, and show it without taking focus.
unsafe fn create(beside: Option<[i32; 4]>) -> windows::core::Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        if RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(note_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            lpszClassName: CLASS,
            ..Default::default()
        }) == 0
        {
            return Err(windows::core::Error::from_thread());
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
        let (x, y) = wizard::note_position(
            beside.unwrap_or([work.left, work.top, work.left, work.top]),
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
        let font = WPARAM(GetStockObject(DEFAULT_GUI_FONT).0 as usize);
        let child = |class: PCWSTR,
                     text: PCWSTR,
                     style: u32,
                     ex: WINDOW_EX_STYLE,
                     top: i32,
                     height: i32| {
            CreateWindowExW(
                ex,
                class,
                text,
                WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
                scale(12),
                scale(top),
                scale(WIDTH - 24),
                scale(height),
                Some(window),
                None,
                Some(instance),
                None,
            )
            .inspect(|control| {
                SendMessageW(*control, WM_SETFONT, Some(font), Some(LPARAM(1)));
            })
        };
        child(
            w!("STATIC"),
            w!("Scratch note. Howl closes it when you leave the Try it step."),
            0,
            WINDOW_EX_STYLE(0),
            10,
            20,
        )?;
        // A rich edit box implements UI Automation itself; a plain edit box's value is set
        // through a Windows proxy that moves the focus to it.
        LoadLibraryW(w!("Msftedit.dll"))?;
        child(
            w!("RICHEDIT50W"),
            w!(""),
            WS_TABSTOP.0 | ES_AUTOHSCROLL,
            WS_EX_CLIENTEDGE,
            38,
            24,
        )?;
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        Ok(window)
    }
}

/// The note's process and window. Dropping it ends the process.
pub struct DemoNote {
    process: Child,
    window: HWND,
}

impl DemoNote {
    /// Start a second Howl that shows an empty note beside `wizard`, without focus.
    pub fn open(wizard: Option<HWND>) -> io::Result<Self> {
        Self::open_with(Command::new(env::current_exe()?), wizard)
    }

    fn open_with(mut command: Command, wizard: Option<HWND>) -> io::Result<Self> {
        let mut place = String::new();
        let mut rect = RECT::default();
        if let Some(wizard) = wizard
            && unsafe { GetWindowRect(wizard, &mut rect) }.is_ok()
        {
            place = format!("{},{},{},{}", rect.left, rect.top, rect.right, rect.bottom);
        }
        let process = command
            .env(PLACE, place)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut note = Self {
            process,
            window: HWND::default(),
        };
        let deadline = Instant::now() + STARTUP;
        loop {
            if let Some(window) = note.find_window() {
                note.window = window;
                return Ok(note);
            }
            if note.process.try_wait()?.is_some() || Instant::now() >= deadline {
                return Err(io::Error::other("the demo note did not open"));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// The note window of this note's process.
    fn find_window(&self) -> Option<HWND> {
        let mut after = None;
        while let Ok(window) = unsafe { FindWindowExW(None, after, CLASS, None) } {
            let mut owner = 0;
            unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
            if owner == self.process.id() && unsafe { IsWindowVisible(window) }.as_bool() {
                return Some(window);
            }
            after = Some(window);
        }
        None
    }

    pub fn target(&self) -> TargetWindow {
        TargetWindow {
            hwnd: self.window.0 as isize,
            title: TITLE.into(),
        }
    }
}

impl Drop for DemoNote {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{live, shell::NoPresenter};
    use howlpc::{core::contract::StepOutcome, verification::contract::Verification};
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    /// The note's process in the live test below: this test binary, running only this.
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn serve_the_note_when_asked() {
        if let Some(place) = requested() {
            serve(&place);
        }
    }

    fn text(window: HWND) -> String {
        let Ok(edit) = (unsafe { FindWindowExW(Some(window), None, w!("RICHEDIT50W"), None) })
        else {
            return String::new();
        };
        let mut buffer = [0u16; 256];
        let len = unsafe {
            SendMessageW(
                edit,
                WM_GETTEXT,
                Some(WPARAM(buffer.len())),
                Some(LPARAM(buffer.as_mut_ptr() as isize)),
            )
        };
        String::from_utf16_lossy(&buffer[..len.0.max(0) as usize])
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn the_demo_types_its_line_into_the_note_without_focus_and_closing_leaves_nothing() {
        let before = unsafe { GetForegroundWindow() }.0 as isize;
        let mut command = Command::new(env::current_exe().unwrap());
        command.args([
            "demo_note::tests::serve_the_note_when_asked",
            "--exact",
            "--ignored",
        ]);
        let note = DemoNote::open_with(command, None).expect("open the demo note");
        let hwnd = note.target().hwnd;
        thread::sleep(Duration::from_millis(500));
        let shown = unsafe { GetForegroundWindow() }.0 as isize;
        println!("  note {hwnd}; in front before: {before}; after it opened: {shown}");
        assert_ne!(shown, hwnd, "the note opens without taking focus");

        let (_, result) = live::run_on_window(
            &note.target(),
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
            shown,
            "typing left focus where it was"
        );
        assert_eq!(text(note.window), wizard::DEMO_LINE);

        let window = note.window;
        drop(note);
        assert!(
            !unsafe { IsWindow(Some(window)) }.as_bool(),
            "closing the demo ends its note"
        );
        println!(
            "  the demo typed {:?} into its own note and closed it",
            wizard::DEMO_LINE
        );
    }
}
