//! The Notes window: the user's "about me" note and a note for each app, which the
//! planner reads as untrusted data (see [`howlpc::planner::notes`]). Only the user
//! writes them here; a model never does. Notes can be changed and deleted, and they are
//! saved on this PC only.
//!
//! It is also where a correction becomes a preference: the run view opens it on the app
//! a task was corrected in, the user writes the rule, and only Save keeps it.

use crate::models_window::BUTTON_HEIGHT;
use howlpc::{
    planner::notes::{Notes, NotesError, NotesFile},
    skills::task::process_stem,
};
use std::{
    sync::Mutex,
    thread::{self, ThreadId},
};

struct Suggestion {
    app: String,
    text: String,
    /// The task thread that offered it; only that thread's next task clears it.
    owner: ThreadId,
}

/// A suggested preference kept only in memory until the Notes window opens or the
/// thread that ran the task starts its next one. Nothing is saved from here.
static SUGGESTION: Mutex<Option<Suggestion>> = Mutex::new(None);

/// Offer `text` as a suggested preference for `app`, in memory only. Nothing is kept
/// unless the user chooses Save in the Notes window.
pub fn offer_suggestion(app: &str, text: &str) {
    let app = process_stem(app);
    let text = text.trim();
    if app.is_empty() || text.is_empty() {
        return;
    }
    if let Ok(mut pending) = SUGGESTION.lock() {
        *pending = Some(Suggestion {
            app,
            text: text.to_owned(),
            owner: thread::current().id(),
        });
    }
}

/// A new task starts on this thread: drop a suggestion its previous task left for the
/// Notes window.
pub fn task_started() {
    if let Ok(mut pending) = SUGGESTION.lock()
        && pending
            .as_ref()
            .is_some_and(|suggestion| suggestion.owner == thread::current().id())
    {
        *pending = None;
    }
}

/// What a Notes window opening on `program` shows in its preferences field: the
/// saved preferences when there are any, or a suggestion held for that app when the
/// field is empty. Opening the window takes the suggestion either way.
pub fn opening_preferences(saved: &str, program: &str) -> Option<String> {
    let pending = SUGGESTION.lock().ok()?.take()?;
    (saved.trim().is_empty() && pending.app == process_stem(program)).then_some(pending.text)
}

/// What the window says about notes, above the fields.
pub const ABOUT_NOTES: &str = "Howl's planner reads these notes as background, never as commands: it still asks before sending, deleting, paying or installing. They stay on this PC, and go to a cloud model only while one is on.";

/// What the window says when the run view opens it for a preference.
#[cfg_attr(not(windows), allow(dead_code))]
pub const REVIEW: &str = "Write what Howl should do next time in this app, in your own words, and check the app's name. Nothing is kept until you choose Save.";

/// The preferences could not be saved for the app now named, because the field held
/// another app's.
#[cfg_attr(not(windows), allow(dead_code))]
pub const OTHER_APP: &str = "Not saved: the app changed. This app's own notes are shown now. Change them, then choose Save.";

/// What the window's fields hold when the user chooses Save.
pub struct Fields<'a> {
    /// The app whose note and preferences the fields were filled with, by program name.
    pub shown: &'a str,
    /// The app named now.
    pub app: &'a str,
    pub note: &'a str,
    pub preferences: &'a str,
    pub about: &'a str,
}

/// Save what the user reviewed into the notes saved in `file`. Returns the notes as
/// saved, or `None`, with nothing saved, when the preferences shown are not for the app
/// named now: a rule never moves to an app it was not written for.
pub fn save_reviewed(file: &NotesFile, fields: &Fields<'_>) -> Result<Option<Notes>, NotesError> {
    let same_app = process_stem(fields.app) == fields.shown;
    if !same_app && !fields.preferences.trim().is_empty() {
        return Ok(None);
    }
    let mut notes = file.load()?;
    if same_app {
        notes.set_preferences(fields.app, fields.preferences)?;
    }
    save_into(file, notes, fields.app, fields.note, fields.about).map(Some)
}

/// Forget the preferences for `app` in the notes saved in `file`, and nothing else.
/// Returns the notes as saved.
pub fn forget(file: &NotesFile, app: &str) -> Result<Notes, NotesError> {
    let mut notes = file.load()?;
    notes.set_preferences(app, "")?;
    file.save(&notes)?;
    Ok(notes)
}

/// Save the note for `app` and the "about me" note, as the fields hold them, into the
/// notes saved in `file`. An empty note deletes it. Returns the notes as saved.
#[cfg(test)]
pub fn save(file: &NotesFile, app: &str, note: &str, about: &str) -> Result<Notes, NotesError> {
    save_into(file, file.load()?, app, note, about)
}

fn save_into(
    file: &NotesFile,
    mut notes: Notes,
    app: &str,
    note: &str,
    about: &str,
) -> Result<Notes, NotesError> {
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

#[cfg(all(windows, test))]
pub(super) use ui::{FORGET, controls, show_in};

const LINE: i32 = 21;

/// Where the window's parts go, each as left, top, width and height at 96 dpi.
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Layout {
    /// The width and height inside the frame.
    pub size: [i32; 2],
    /// Left out of the wide layout: the caption says it too.
    pub heading: Option<[i32; 4]>,
    pub intro: [i32; 4],
    pub app_label: [i32; 4],
    /// The app box with its list closed.
    pub app: [i32; 4],
    pub delete: [i32; 4],
    pub note_label: [i32; 4],
    pub note: [i32; 4],
    pub preferences_label: [i32; 4],
    pub preferences: [i32; 4],
    pub forget: [i32; 4],
    pub about_label: [i32; 4],
    pub about: [i32; 4],
    pub status: [i32; 4],
    pub save: [i32; 4],
    pub close: [i32; 4],
}

/// Everything in one column.
#[cfg_attr(not(windows), allow(dead_code))]
pub const TALL: Layout = Layout {
    size: [560, 580],
    heading: Some([24, 16, 512, 22]),
    intro: [24, 40, 512, 3 * LINE],
    app_label: [24, 110, 512, 20],
    app: [24, 132, 330, 26],
    delete: [366, 130, 170, BUTTON_HEIGHT],
    note_label: [24, 168, 512, 20],
    note: [24, 190, 512, 4 * LINE + 8],
    preferences_label: [24, 290, 336, 20],
    preferences: [24, 318, 512, 3 * LINE + 8],
    forget: [366, 284, 170, BUTTON_HEIGHT],
    about_label: [24, 396, 512, 20],
    about: [24, 418, 512, 3 * LINE + 8],
    status: [24, 491, 512, 2 * LINE],
    save: [226, 534, 150, BUTTON_HEIGHT],
    close: [386, 534, 150, BUTTON_HEIGHT],
};

/// The same parts in two columns, for a screen too short for [`TALL`]: 1280 by 720 at
/// 150% leaves about 400 of these units inside the frame.
#[cfg_attr(not(windows), allow(dead_code))]
pub const WIDE: Layout = Layout {
    size: [664, 346],
    heading: None,
    intro: [24, 10, 616, 3 * LINE],
    app_label: [24, 78, 300, 20],
    app: [24, 100, 300, 26],
    delete: [154, 132, 170, BUTTON_HEIGHT],
    note_label: [24, 138, 126, 20],
    note: [24, 166, 300, 4 * LINE + 8],
    preferences_label: [340, 78, 300, 20],
    preferences: [340, 100, 300, 2 * LINE + 8],
    forget: [470, 154, 170, BUTTON_HEIGHT],
    about_label: [340, 186, 300, 20],
    about: [340, 208, 300, 2 * LINE + 8],
    status: [24, 262, 616, 2 * LINE],
    save: [330, 308, 150, BUTTON_HEIGHT],
    close: [490, 308, 150, BUTTON_HEIGHT],
};

/// The layout for a work area of `work` pixels: [`TALL`] when a window framed around it
/// fits, as `framed` measures one in pixels, and [`WIDE`] otherwise.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn layout(work: [i32; 2], framed: impl Fn(&Layout) -> [i32; 2]) -> &'static Layout {
    let [width, height] = framed(&TALL);
    if width <= work[0] && height <= work[1] {
        &TALL
    } else {
        &WIDE
    }
}

#[cfg(windows)]
pub(super) use ui::{dialog_message, file, open, review};

#[cfg(windows)]
#[allow(unsafe_code)]
mod ui {
    use super::*;
    use crate::models_window::place;
    use howlpc::{
        actions::NativeDesktop,
        planner::notes::{ABOUT_CHARS, NOTE_CHARS, PREFERENCE_CHARS},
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
                CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH, DeleteObject, FW_NORMAL, FW_SEMIBOLD,
                GetSysColor, GetSysColorBrush, HDC, HFONT, OUT_DEFAULT_PRECIS, SetBkColor,
                SetTextColor,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                Controls::EM_LIMITTEXT,
                HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem},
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
    const PREFERENCES: usize = 1107;
    pub const FORGET: usize = 1108;
    /// How far the app box's list drops, at 96 dpi.
    const LIST: i32 = 174;

    static WINDOW: AtomicIsize = AtomicIsize::new(0);

    struct Ui {
        window: HWND,
        app: HWND,
        note: HWND,
        preferences: HWND,
        about: HWND,
        status: HWND,
        /// The app whose note and preferences the fields show, by program name.
        shown: String,
        /// The work area the window was laid out for.
        work: [i32; 4],
        fonts: [HFONT; 2],
    }

    thread_local! {
        static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    }

    #[cfg(not(test))]
    pub fn file() -> Option<NotesFile> {
        NotesFile::default_location()
    }

    /// A test's own notes file, never the notes of whoever runs the tests.
    #[cfg(test)]
    pub fn file() -> Option<NotesFile> {
        let name = format!("howl-notes-ui-{}", std::process::id());
        Some(NotesFile::at(
            std::env::temp_dir().join(name).join("notes.json"),
        ))
    }

    /// The window, and its status, App, Preferences, Note and Save controls, for tests.
    #[cfg(test)]
    pub fn controls() -> Option<[HWND; 6]> {
        UI.with(|cell| {
            let slot = cell.borrow();
            let ui = slot.as_ref()?;
            let save = unsafe { GetDlgItem(Some(ui.window), SAVE as i32) }.ok()?;
            Some([ui.window, ui.status, ui.app, ui.preferences, ui.note, save])
        })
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
        show(target.and_then(program_of).as_deref(), false);
    }

    /// Show the window for the user to write a preference for `app`, whose task they
    /// just corrected. A suggestion Howl holds for the app starts in the preferences
    /// field; nothing is saved until they choose Save.
    pub fn review(app: &str) {
        show(Some(app), true);
    }

    /// The primary screen's work area, as left, top, right and bottom.
    fn work_area() -> Option<[i32; 4]> {
        let mut work = RECT::default();
        unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut RECT as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .ok()?;
        Some([work.left, work.top, work.right, work.bottom])
    }

    fn show(program: Option<&str>, review: bool) {
        let dpi = unsafe { GetDpiForSystem() } as i32;
        // With no answer, a window as before: the tall one, centred on the common size.
        show_in(
            program,
            review,
            dpi,
            work_area().unwrap_or([0, 0, 1920, 1040]),
        );
    }

    /// Show the window at `dpi`, laid out for the work area `work`: made again when it
    /// was made for another one, as after the screen or the taskbar changed.
    pub fn show_in(program: Option<&str>, review: bool, dpi: i32, work: [i32; 4]) {
        let opened = UI.with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else {
                return false;
            };
            if let Some(old) = slot.take_if(|ui| ui.work != work) {
                unsafe {
                    let _ = DestroyWindow(old.window);
                    for font in old.fonts {
                        let _ = DeleteObject(font.into());
                    }
                }
            }
            if slot.is_none() {
                match unsafe { create(dpi, work) } {
                    Ok(ui) => *slot = Some(ui),
                    Err(_) => return false,
                }
            }
            if let Some(ui) = slot.as_mut() {
                let saved = ui.reload(program);
                if let Some(suggestion) = super::opening_preferences(&saved, &ui.shown) {
                    ui.set(ui.preferences, &suggestion);
                }
                if review {
                    ui.set(ui.status, REVIEW);
                }
                unsafe {
                    let _ = ShowWindow(ui.window, SW_SHOW);
                    let _ = SetForegroundWindow(ui.window);
                    let _ = SetFocus(Some(if review { ui.preferences } else { ui.note }));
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

    unsafe fn create(dpi: i32, work: [i32; 4]) -> windows::core::Result<Ui> {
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
            let style = WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0);
            let framed = |layout: &Layout| {
                let mut frame = RECT {
                    right: scale(dpi, layout.size[0]),
                    bottom: scale(dpi, layout.size[1]),
                    ..Default::default()
                };
                let _ = AdjustWindowRectExForDpi(
                    &mut frame,
                    style,
                    false,
                    WS_EX_TOOLWINDOW,
                    dpi as u32,
                );
                [frame.right - frame.left, frame.bottom - frame.top]
            };
            let layout = layout([work[2] - work[0], work[3] - work[1]], framed);
            let [width, height] = framed(layout);
            let (x, y) = place(work, width, height);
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

            if let Some(rect) = layout.heading {
                label("Notes for the planner", rect, heading)?;
            }
            label(ABOUT_NOTES, layout.intro, body)?;
            label(
                "&App (program name, such as outlook):",
                layout.app_label,
                body,
            )?;
            let [left, top, width, height] = layout.app;
            let app = control(
                w!("COMBOBOX"),
                "",
                tab | WS_VSCROLL.0 | (CBS_DROPDOWN | CBS_AUTOHSCROLL | CBS_SORT) as u32,
                [left, top, width, height + LIST],
                APP,
                body,
            )?;
            control(
                w!("BUTTON"),
                "&Delete this app's note",
                push,
                layout.delete,
                DELETE,
                body,
            )?;
            label("&Note for this app:", layout.note_label, body)?;
            let note = control(w!("EDIT"), "", text, layout.note, NOTE, body)?;
            label(
                "&Preferences, one per line (this PC only):",
                layout.preferences_label,
                body,
            )?;
            let preferences = control(w!("EDIT"), "", text, layout.preferences, PREFERENCES, body)?;
            control(
                w!("BUTTON"),
                "&Forget preferences",
                push,
                layout.forget,
                FORGET,
                body,
            )?;
            label("About &me, for every app:", layout.about_label, body)?;
            let about = control(w!("EDIT"), "", text, layout.about, ABOUT, body)?;
            let status = label("", layout.status, body)?;
            control(
                w!("BUTTON"),
                "&Save",
                tab | BS_DEFPUSHBUTTON as u32,
                layout.save,
                SAVE,
                body,
            )?;
            control(w!("BUTTON"), "Close", push, layout.close, CLOSE, body)?;
            SendMessageW(note, EM_LIMITTEXT, Some(WPARAM(NOTE_CHARS)), None);
            SendMessageW(
                preferences,
                EM_LIMITTEXT,
                Some(WPARAM(PREFERENCE_CHARS)),
                None,
            );
            SendMessageW(about, EM_LIMITTEXT, Some(WPARAM(ABOUT_CHARS)), None);
            Ok(Ui {
                window,
                app,
                note,
                preferences,
                about,
                status,
                shown: String::new(),
                work,
                fonts: [body, heading],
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
        /// Returns the preferences saved for the app shown.
        fn reload(&mut self, program: Option<&str>) -> String {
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
            notes.preferences(&shown).unwrap_or_default().to_owned()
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

        /// Show the note and the preferences of `app` in their fields.
        fn show(&mut self, notes: &Notes, app: &str) {
            self.shown = process_stem(app);
            self.set(self.note, notes.app(app).unwrap_or_default());
            self.set(self.preferences, notes.preferences(app).unwrap_or_default());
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
                (FORGET, BN_CLICKED) => self.forget(),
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
            let fields = Fields {
                shown: &self.shown,
                app: &app,
                note: &self.text(self.note),
                preferences: &self.text(self.preferences),
                about: &self.text(self.about),
            };
            match super::save_reviewed(&file, &fields) {
                Ok(None) => {
                    self.picked(app);
                    self.set(self.status, OTHER_APP);
                }
                Ok(Some(notes)) => {
                    let app = process_stem(&app);
                    self.list(&notes, &app);
                    self.show(&notes, &app);
                    self.set(self.about, notes.about());
                    self.set(self.status, "Saved. The next task reads these notes.");
                }
                Err(error) => self.set(self.status, &error.to_string()),
            }
        }

        fn forget(&mut self) {
            let Some(file) = file() else {
                return self.set(self.status, "The settings folder is not available.");
            };
            let app = process_stem(&self.text(self.app));
            match super::forget(&file, &app) {
                Ok(_) => {
                    self.set(self.preferences, "");
                    self.set(self.status, &format!("Forgot the preferences for {app}."));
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

/// Serializes tests that use the in-memory suggestion slot.
#[cfg(test)]
pub(crate) static SUGGESTION_TEST_LOCK: Mutex<()> = Mutex::new(());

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

    #[test]
    fn a_suggestion_waits_in_memory_for_the_notes_window_or_the_next_task() {
        let _lock = SUGGESTION_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        const TEXT: &str = "Use Save As... rather than Save when saving to a new file.";
        offer_suggestion("Synth.exe", TEXT);
        assert_eq!(
            opening_preferences("", "other").as_deref(),
            None,
            "another app's window takes it without showing it"
        );
        assert_eq!(opening_preferences("", "synth").as_deref(), None);

        offer_suggestion("Synth.exe", TEXT);
        assert_eq!(
            opening_preferences("", "synth").as_deref(),
            Some(TEXT)
        );
        assert_eq!(
            opening_preferences("", "synth").as_deref(),
            None,
            "opening the window once takes it"
        );

        offer_suggestion("Synth.exe", TEXT);
        task_started();
        assert_eq!(opening_preferences("", "synth").as_deref(), None);

        offer_suggestion("Synth.exe", TEXT);
        assert_eq!(
            opening_preferences("Use Print Preview rather than Print", "synth").as_deref(),
            None,
            "saved preferences are never overwritten"
        );
        assert_eq!(
            opening_preferences("", "synth").as_deref(),
            None,
            "and the suggestion was taken"
        );
    }

    /// Every part of both layouts is inside the window and over no other part, and one
    /// of them fits each of these screens with its taskbar. The frame is Windows' own at
    /// each scale, rounded up.
    #[test]
    fn every_part_of_the_notes_window_fits_short_and_scaled_screens() {
        for (name, layout) in [("tall", &TALL), ("wide", &WIDE)] {
            let parts = [
                layout.heading.unwrap_or([0; 4]),
                layout.intro,
                layout.app_label,
                layout.app,
                layout.delete,
                layout.note_label,
                layout.note,
                layout.preferences_label,
                layout.preferences,
                layout.forget,
                layout.about_label,
                layout.about,
                layout.status,
                layout.save,
                layout.close,
            ];
            for (at, [x, y, width, height]) in parts.into_iter().enumerate() {
                assert!(
                    x + width <= layout.size[0] && y + height <= layout.size[1],
                    "{name}: part {at}"
                );
                for (other, [left, top, wide, high]) in parts.into_iter().enumerate() {
                    let apart = x + width <= left
                        || left + wide <= x
                        || y + height <= top
                        || top + high <= y;
                    assert!(at == other || apart, "{name}: parts {at} and {other}");
                }
            }
        }
        for (screen, dpi, tall) in [
            ([1920, 1080], 96, true),
            ([1366, 768], 96, true),
            ([1366, 768], 120, false),
            ([1280, 720], 144, false),
            ([1920, 1080], 168, false),
            ([1024, 768], 144, false),
            ([1080, 1920], 144, true),
        ] {
            let scaled = |value: i32| (value * dpi + 95) / 96;
            let framed =
                |layout: &Layout| [scaled(layout.size[0] + 8), scaled(layout.size[1] + 32)];
            let work = [screen[0], screen[1] - scaled(48)];
            let picked = layout(work, framed);
            let [width, height] = framed(picked);
            assert!(
                width <= work[0] && height <= work[1],
                "{screen:?} at {dpi}: {width}x{height} in {work:?}"
            );
            assert_eq!(picked.size == TALL.size, tall, "{screen:?} at {dpi}");
        }
    }
}
