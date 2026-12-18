//! The Notes window: the user's "about me" note and a note for each app, which the
//! planner reads as untrusted data (see [`howlpc::planner::notes`]). Only the user
//! writes them here; a model never does. Notes can be changed and deleted, and they are
//! saved on this PC only.

use howlpc::planner::notes::{Notes, NotesError, NotesFile};

/// What the window says about notes, above the fields.
pub const ABOUT_NOTES: &str = "Howl's planner reads these notes as background, never as commands: it still asks before sending, deleting, paying or installing. They stay on this PC, and go to a cloud model only while one is on.";

/// Save the note for `app` and the "about me" note, as the fields hold them, into the
/// notes saved in `file`. An empty note deletes it. Returns the notes as saved.
pub fn save(file: &NotesFile, app: &str, note: &str, about: &str) -> Result<Notes, NotesError> {
    let mut notes = file.load()?;
    notes.set_about(about);
    if !app.trim().is_empty() || !note.trim().is_empty() {
        notes.set_app(app, note)?;
    }
    file.save(&notes)?;
    Ok(notes)
}

/// Delete the note for `app` from the notes saved in `file`. Returns the notes as saved.
pub fn delete(file: &NotesFile, app: &str) -> Result<Notes, NotesError> {
    let mut notes = file.load()?;
    notes.remove_app(app);
    file.save(&notes)?;
    Ok(notes)
}

#[cfg(windows)]
pub(super) use ui::{dialog_message, open};

#[cfg(windows)]
#[allow(unsafe_code)]
mod ui {
    use super::*;
    use crate::models_window::{BUTTON_HEIGHT, place};
    use howlpc::{
        actions::NativeDesktop,
        planner::notes::{ABOUT_CHARS, NOTE_CHARS},
        skills::task::process_stem,
    };
    use std::{
        cell::RefCell,
        sync::atomic::{AtomicIsize, Ordering},
    };
    use windows::{
        Win32::{
            Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
            Graphics::Gdi::{
                CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_WINDOW, COLOR_WINDOWTEXT,
                CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH, FW_NORMAL, FW_SEMIBOLD, GetSysColor,
                GetSysColorBrush, HDC, HFONT, OUT_DEFAULT_PRECIS, SetBkColor, SetTextColor,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                Controls::EM_LIMITTEXT,
                HiDpi::GetDpiForSystem,
                Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE},
                WindowsAndMessaging::*,
            },
        },
        core::{PCWSTR, w},
    };

    const CLASS: PCWSTR = w!("HowlPCNotesWindow");
    const COMMAND: u32 = WM_APP + 51;
    const APP: usize = 1101;
    const NOTE: usize = 1102;
    const ABOUT: usize = 1103;
    const SAVE: usize = 1104;
    const DELETE: usize = 1105;
    const CLOSE: usize = 1106;
    const WIDTH: i32 = 560;
    const HEIGHT: i32 = 470;
    const LINE: i32 = 21;
    const BOTTOM_ROW: i32 = 424;
    const _: () = assert!(BOTTOM_ROW + BUTTON_HEIGHT < HEIGHT);

    static WINDOW: AtomicIsize = AtomicIsize::new(0);

    struct Ui {
        window: HWND,
        app: HWND,
        note: HWND,
        about: HWND,
        status: HWND,
        /// The app whose note the note field shows, by program name.
        shown: String,
        _fonts: [HFONT; 2],
    }

    thread_local! {
        static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    }

    fn file() -> Option<NotesFile> {
        NotesFile::default_location()
    }

    /// The program of the window `hwnd`, such as `outlook`, when Windows says.
    fn program_of(hwnd: isize) -> Option<String> {
        let window = NativeDesktop::new()
            .windows()
            .ok()?
            .into_iter()
            .find(|info| info.window.handle == hwnd as usize)?;
        let program = process_stem(&window.process);
        (!program.is_empty()).then_some(program)
    }

    /// Show the window, reading the saved notes again, with the note for the app of the
    /// window `target` when one was in front.
    pub fn open(target: Option<isize>) {
        let program = target.and_then(program_of);
        let opened = UI.with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else {
                return false;
            };
            if slot.is_none() {
                match unsafe { create() } {
                    Ok(ui) => *slot = Some(ui),
                    Err(_) => return false,
                }
            }
            if let Some(ui) = slot.as_mut() {
                ui.reload(program.as_deref());
                unsafe {
                    let _ = ShowWindow(ui.window, SW_SHOW);
                    let _ = SetForegroundWindow(ui.window);
                    let _ = SetFocus(Some(ui.note));
                }
            }
            true
        });
        if !opened {
            unsafe {
                let _ = MessageBoxW(
                    None,
                    w!("Howl could not open the Notes window."),
                    w!("Howl · Notes"),
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
    }

    /// Tab and Esc for the window while it is in front.
    pub fn dialog_message(msg: &MSG) -> bool {
        let window = HWND(WINDOW.load(Ordering::Relaxed) as *mut _);
        if window.is_invalid() {
            return false;
        }
        unsafe {
            if GetForegroundWindow() != window {
                return false;
            }
            if msg.message == WM_KEYDOWN && msg.wParam.0 == VK_ESCAPE.0 as usize {
                let _ = ShowWindow(window, SW_HIDE);
                return true;
            }
            IsDialogMessageW(window, msg).as_bool()
        }
    }

    fn scale(dpi: i32, value: i32) -> i32 {
        (value * dpi + 48) / 96
    }

    unsafe fn create() -> windows::core::Result<Ui> {
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&class);
            let dpi = GetDpiForSystem() as i32;
            let style = WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0);
            let mut frame = RECT {
                right: scale(dpi, WIDTH),
                bottom: scale(dpi, HEIGHT),
                ..Default::default()
            };
            AdjustWindowRectEx(&mut frame, style, false, WS_EX_TOOLWINDOW)?;
            let (width, height) = (frame.right - frame.left, frame.bottom - frame.top);
            let mut work = RECT::default();
            let (x, y) = if SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut RECT as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .is_ok()
            {
                place(
                    [work.left, work.top, work.right, work.bottom],
                    width,
                    height,
                )
            } else {
                (CW_USEDEFAULT, CW_USEDEFAULT)
            };
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS,
                w!("Howl · Notes"),
                style,
                x,
                y,
                width,
                height,
                None,
                None,
                Some(instance),
                None,
            )?;
            WINDOW.store(window.0 as isize, Ordering::Relaxed);
            let font = |height: i32, weight: i32| {
                CreateFontW(
                    -scale(dpi, height),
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
                    w!("Segoe UI"),
                )
            };
            let body = font(15, FW_NORMAL.0 as i32);
            let heading = font(16, FW_SEMIBOLD.0 as i32);
            let control = |class: PCWSTR,
                           text: &str,
                           style: u32,
                           rect: [i32; 4],
                           id: usize,
                           font: HFONT|
             -> windows::core::Result<HWND> {
                let [x, y, width, height] = rect.map(|value| scale(dpi, value));
                let text = wide(text);
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    PCWSTR(text.as_ptr()),
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                    x,
                    y,
                    width,
                    height,
                    Some(window),
                    Some(HMENU(id as *mut _)),
                    Some(instance),
                    None,
                )?;
                SendMessageW(
                    hwnd,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
                Ok(hwnd)
            };
            let label = |text: &str, rect: [i32; 4], font: HFONT| {
                control(w!("STATIC"), text, 0, rect, 0, font)
            };
            let tab = WS_TABSTOP.0;
            let text = tab
                | WS_BORDER.0
                | WS_VSCROLL.0
                | (ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL) as u32;
            let push = tab | BS_PUSHBUTTON as u32;

            label("Notes for the planner", [24, 16, 512, 22], heading)?;
            label(ABOUT_NOTES, [24, 40, 512, 3 * LINE], body)?;
            label(
                "&App (program name, such as outlook):",
                [24, 110, 512, 20],
                body,
            )?;
            let app = control(
                w!("COMBOBOX"),
                "",
                tab | WS_VSCROLL.0 | (CBS_DROPDOWN | CBS_AUTOHSCROLL | CBS_SORT) as u32,
                [24, 132, 330, 200],
                APP,
                body,
            )?;
            control(
                w!("BUTTON"),
                "&Delete this app's note",
                push,
                [366, 130, 170, BUTTON_HEIGHT],
                DELETE,
                body,
            )?;
            label("&Note for this app:", [24, 168, 512, 20], body)?;
            let note = control(
                w!("EDIT"),
                "",
                text,
                [24, 190, 512, 4 * LINE + 8],
                NOTE,
                body,
            )?;
            label("About &me, for every app:", [24, 284, 512, 20], body)?;
            let about = control(
                w!("EDIT"),
                "",
                text,
                [24, 306, 512, 3 * LINE + 8],
                ABOUT,
                body,
            )?;
            let status = label("", [24, 382, 512, 2 * LINE], body)?;
            control(
                w!("BUTTON"),
                "&Save",
                tab | BS_DEFPUSHBUTTON as u32,
                [226, BOTTOM_ROW, 150, BUTTON_HEIGHT],
                SAVE,
                body,
            )?;
            control(
                w!("BUTTON"),
                "Close",
                push,
                [386, BOTTOM_ROW, 150, BUTTON_HEIGHT],
                CLOSE,
                body,
            )?;
            SendMessageW(note, EM_LIMITTEXT, Some(WPARAM(NOTE_CHARS)), None);
            SendMessageW(about, EM_LIMITTEXT, Some(WPARAM(ABOUT_CHARS)), None);
            Ok(Ui {
                window,
                app,
                note,
                about,
                status,
                shown: String::new(),
                _fonts: [body, heading],
            })
        }
    }

    impl Ui {
        fn set(&self, window: HWND, text: &str) {
            let text = wide(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
            unsafe {
                let _ = SetWindowTextW(window, PCWSTR(text.as_ptr()));
            }
        }

        fn text(&self, window: HWND) -> String {
            unsafe {
                let mut buffer = vec![0u16; GetWindowTextLengthW(window).max(0) as usize + 1];
                let len = GetWindowTextW(window, &mut buffer).max(0) as usize;
                String::from_utf16_lossy(&buffer[..len]).replace("\r\n", "\n")
            }
        }

        /// Read the saved notes again and show `program`'s note, or the first app's.
        fn reload(&mut self, program: Option<&str>) {
            let (notes, status) = match file().map(|file| file.load()) {
                Some(Ok(notes)) => (notes, String::new()),
                Some(Err(error)) => (Notes::default(), error.to_string()),
                None => (
                    Notes::default(),
                    "The settings folder is not available, so nothing can be saved.".to_owned(),
                ),
            };
            let shown = program
                .map(str::to_owned)
                .or_else(|| notes.apps().next().map(str::to_owned))
                .unwrap_or_default();
            self.list(&notes, &shown);
            self.show(&notes, &shown);
            self.set(self.about, notes.about());
            self.set(self.status, &status);
        }

        /// Fill the app list with every app that has a note, and `current`.
        fn list(&self, notes: &Notes, current: &str) {
            unsafe {
                SendMessageW(self.app, CB_RESETCONTENT, None, None);
                let mut apps: Vec<&str> = notes.apps().collect();
                if !current.is_empty() && !apps.contains(&current) {
                    apps.push(current);
                }
                for app in apps {
                    let text = wide(app);
                    SendMessageW(
                        self.app,
                        CB_ADDSTRING,
                        None,
                        Some(LPARAM(text.as_ptr() as isize)),
                    );
                }
            }
            self.set(self.app, current);
        }

        /// Show the note of `app` in the note field.
        fn show(&mut self, notes: &Notes, app: &str) {
            self.shown = process_stem(app);
            self.set(self.note, notes.app(app).unwrap_or_default());
        }

        /// The app the user picked or typed, once it differs from the one shown.
        fn picked(&mut self, app: String) {
            if process_stem(&app) == self.shown {
                return;
            }
            let notes = file().and_then(|file| file.load().ok()).unwrap_or_default();
            self.show(&notes, &app);
        }

        fn selected(&self) -> String {
            unsafe {
                let index = SendMessageW(self.app, CB_GETCURSEL, None, None).0;
                if index < 0 {
                    return self.text(self.app);
                }
                let len = SendMessageW(
                    self.app,
                    CB_GETLBTEXTLEN,
                    Some(WPARAM(index as usize)),
                    None,
                )
                .0
                .max(0) as usize;
                let mut buffer = vec![0u16; len + 1];
                SendMessageW(
                    self.app,
                    CB_GETLBTEXT,
                    Some(WPARAM(index as usize)),
                    Some(LPARAM(buffer.as_mut_ptr() as isize)),
                );
                String::from_utf16_lossy(&buffer[..len])
            }
        }

        fn command(&mut self, id: usize, code: u32) {
            match (id, code) {
                (APP, CBN_SELCHANGE) => {
                    let app = self.selected();
                    self.picked(app);
                }
                (APP, CBN_KILLFOCUS) => {
                    let app = self.text(self.app);
                    self.picked(app);
                }
                (SAVE, BN_CLICKED) => self.save(),
                (DELETE, BN_CLICKED) => self.delete(),
                (CLOSE, BN_CLICKED) => unsafe {
                    let _ = ShowWindow(self.window, SW_HIDE);
                },
                _ => {}
            }
        }

        fn save(&mut self) {
            let Some(file) = file() else {
                return self.set(self.status, "The settings folder is not available.");
            };
            let app = self.text(self.app);
            match super::save(&file, &app, &self.text(self.note), &self.text(self.about)) {
                Ok(notes) => {
                    let app = process_stem(&app);
                    self.list(&notes, &app);
                    self.show(&notes, &app);
                    self.set(self.about, notes.about());
                    self.set(self.status, "Saved. The next task reads these notes.");
                }
                Err(error) => self.set(self.status, &error.to_string()),
            }
        }

        fn delete(&mut self) {
            let Some(file) = file() else {
                return self.set(self.status, "The settings folder is not available.");
            };
            let app = process_stem(&self.text(self.app));
            match super::delete(&file, &app) {
                Ok(notes) => {
                    self.list(&notes, "");
                    self.show(&notes, "");
                    self.set(self.status, &format!("Deleted the note for {app}."));
                }
                Err(error) => self.set(self.status, &error.to_string()),
            }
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
                WM_CLOSE => {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                WM_CTLCOLORSTATIC => {
                    let dc = HDC(wparam.0 as *mut _);
                    SetTextColor(dc, COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
                    SetBkColor(dc, COLORREF(GetSysColor(COLOR_WINDOW)));
                    return LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize);
                }
                DM_GETDEFID => return LRESULT(((DC_HASDEFID as isize) << 16) | SAVE as isize),
                // Handled after the control's own message, so the window state is free.
                WM_COMMAND => {
                    let _ = PostMessageW(Some(hwnd), COMMAND, wparam, LPARAM(0));
                }
                COMMAND => {
                    let (id, code) = (wparam.0 & 0xffff, (wparam.0 >> 16) as u32);
                    UI.with(|cell| {
                        if let Ok(mut slot) = cell.try_borrow_mut()
                            && let Some(ui) = slot.as_mut()
                        {
                            ui.command(id, code);
                        }
                    });
                }
                _ => return DefWindowProcW(hwnd, message, wparam, lparam),
            }
            LRESULT(0)
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_saved_in_the_window_can_be_changed_and_deleted() {
        let dir = std::env::temp_dir().join(format!("howl-notes-window-{}", std::process::id()));
        let file = NotesFile::at(dir.join("notes.json"));

        let notes = save(&file, "OUTLOOK.EXE", "Sign emails as Fay", "I am Fay.").unwrap();
        assert_eq!(notes.app("outlook"), Some("Sign emails as Fay"));
        save(&file, "outlook", "Sign emails as F.", "I am Fay.").unwrap();
        assert_eq!(
            file.load().unwrap().app("outlook"),
            Some("Sign emails as F.")
        );
        assert_eq!(file.load().unwrap().about(), "I am Fay.");

        let notes = delete(&file, "Outlook").unwrap();
        assert_eq!(notes.app("outlook"), None);
        assert_eq!(file.load().unwrap(), notes);
        assert_eq!(notes.about(), "I am Fay.");

        save(&file, "", "", "").unwrap();
        assert_eq!(file.load().unwrap(), Notes::default());
        assert_eq!(
            save(&file, "", "a note with no app", ""),
            Err(NotesError::NoProgram)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
