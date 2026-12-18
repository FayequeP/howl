//! Window-level actions: key presses and chords, opening and switching apps, and
//! waiting for windows. These target a window rather than a UI Automation element.
//! The types and rules here are platform-neutral; [`crate::actions::NativeDesktop`]
//! carries them out on Windows. See `src/actions/README.md` for what a safety
//! classifier needs to know about each action.

use crate::{safety::secret_field::PasswordRefused, verification::contract::Verification};
use std::{
    fmt,
    path::{Path, PathBuf},
    str::FromStr,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// The longest wait or launch timeout an action may ask for.
pub const MAX_WAIT: Duration = Duration::from_secs(60);

/// Lets another thread call off a launch until its program starts. An executor given a
/// gate passes it, through [`LaunchGate::start`], right before it starts the program and
/// after every slower step (finding the program, listing windows), so a launch called
/// off at any point before then starts nothing. Only a program that really started is
/// reported as started: a failed spawn counts as nothing.
#[derive(Debug, Default)]
pub struct LaunchGate(AtomicU8);

const GATE_OPEN: u8 = 0;
const GATE_TRYING: u8 = 1;
const GATE_STARTED: u8 = 2;
const GATE_CALLED_OFF: u8 = 3;

impl LaunchGate {
    /// Passes the gate right before the program starts: false when the launch was called
    /// off first, and then the program must not start.
    pub fn start(&self) -> bool {
        self.0
            .compare_exchange(GATE_OPEN, GATE_TRYING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// The program started. From now on the launch cannot be called off.
    pub fn started(&self) {
        let _ = self.0.compare_exchange(
            GATE_TRYING,
            GATE_STARTED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    /// The program could not start, so nothing ran.
    pub fn failed(&self) {
        let _ = self.0.compare_exchange(
            GATE_TRYING,
            GATE_CALLED_OFF,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    /// Whether the program had started.
    pub fn started_yet(&self) -> bool {
        self.0.load(Ordering::Acquire) == GATE_STARTED
    }

    /// Calls the launch off unless its program already started, and says what it
    /// found. A launch between [`start`](Self::start) and its result cannot be called
    /// off any more, but may still fail: that is [`CalledOff::InFlight`], never
    /// [`CalledOff::NotStarted`].
    pub fn call_off(&self) -> CalledOff {
        loop {
            match self.0.load(Ordering::Acquire) {
                GATE_STARTED => return CalledOff::Started,
                GATE_CALLED_OFF => return CalledOff::NotStarted,
                GATE_TRYING => return CalledOff::InFlight,
                GATE_OPEN => {
                    if self
                        .0
                        .compare_exchange(
                            GATE_OPEN,
                            GATE_CALLED_OFF,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                    {
                        return CalledOff::NotStarted;
                    }
                }
                _ => unreachable!("every gate state is handled"),
            }
        }
    }

    /// Waits up to `timeout` for an in-flight launch to settle: `Some(true)` when it
    /// started, `Some(false)` when it failed, `None` when it is still in flight.
    pub fn wait_settled(&self, timeout: Duration) -> Option<bool> {
        let start = Instant::now();
        loop {
            match self.0.load(Ordering::Acquire) {
                GATE_STARTED => return Some(true),
                GATE_CALLED_OFF => return Some(false),
                _ => {}
            }
            if start.elapsed() >= timeout {
                return None;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

/// What calling a launch off found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalledOff {
    /// Nothing had started, and the gate now refuses to start.
    NotStarted,
    /// The launch or switch was between its gate check and its result: it cannot be
    /// called off any more, but it may still fail.
    InFlight,
    /// The program had started, so it could not be called off.
    Started,
}

/// Whether a launch behind `gate`, if any, may start its program now.
pub fn gate_passes(gate: Option<&LaunchGate>) -> bool {
    gate.is_none_or(LaunchGate::start)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Enter,
    Tab,
    Escape,
    Space,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    /// F1 to F24.
    Function(u8),
    /// An uppercase ASCII letter, A to Z. Layout-mapped like a printed key cap.
    Letter(char),
    /// A digit key on the main row, 0 to 9.
    Digit(u8),
    Plus,
    Minus,
    Comma,
    Period,
}

impl Key {
    /// The Windows virtual-key code, or `None` for an out-of-range letter, digit or function key.
    pub fn virtual_key(self) -> Option<u16> {
        Some(match self {
            Key::Enter => 0x0D,
            Key::Tab => 0x09,
            Key::Escape => 0x1B,
            Key::Space => 0x20,
            Key::Backspace => 0x08,
            Key::Delete => 0x2E,
            Key::Insert => 0x2D,
            Key::Home => 0x24,
            Key::End => 0x23,
            Key::PageUp => 0x21,
            Key::PageDown => 0x22,
            Key::Left => 0x25,
            Key::Up => 0x26,
            Key::Right => 0x27,
            Key::Down => 0x28,
            Key::Function(number @ 1..=24) => 0x70 + u16::from(number) - 1,
            Key::Letter(letter @ 'A'..='Z') => letter as u16,
            Key::Digit(digit @ 0..=9) => 0x30 + u16::from(digit),
            Key::Plus => 0xBB,
            Key::Comma => 0xBC,
            Key::Minus => 0xBD,
            Key::Period => 0xBE,
            _ => return None,
        })
    }

    /// Navigation-cluster keys, whose scan codes carry the extended-key prefix.
    pub fn is_extended(self) -> bool {
        matches!(
            self,
            Key::Delete
                | Key::Insert
                | Key::Home
                | Key::End
                | Key::PageUp
                | Key::PageDown
                | Key::Up
                | Key::Down
                | Key::Left
                | Key::Right
        )
    }

    fn parse(token: &str) -> Option<Self> {
        let lower = token.to_ascii_lowercase();
        let key = match lower.as_str() {
            "enter" | "return" => Key::Enter,
            "tab" => Key::Tab,
            "esc" | "escape" => Key::Escape,
            "space" | "spacebar" => Key::Space,
            "backspace" => Key::Backspace,
            "delete" | "del" => Key::Delete,
            "insert" | "ins" => Key::Insert,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" | "pgup" => Key::PageUp,
            "pagedown" | "pgdn" => Key::PageDown,
            "up" | "arrowup" => Key::Up,
            "down" | "arrowdown" => Key::Down,
            "left" | "arrowleft" => Key::Left,
            "right" | "arrowright" => Key::Right,
            "plus" | "=" => Key::Plus,
            "minus" | "-" => Key::Minus,
            "comma" | "," => Key::Comma,
            "period" | "." => Key::Period,
            _ => {
                let mut characters = lower.chars();
                match (characters.next(), characters.as_str()) {
                    (Some(letter @ 'a'..='z'), "") => Key::Letter(letter.to_ascii_uppercase()),
                    (Some(digit @ '0'..='9'), "") => Key::Digit(digit as u8 - b'0'),
                    (Some('f'), number) if !number.is_empty() => {
                        Key::Function(number.parse().ok().filter(|n| (1..=24).contains(n))?)
                    }
                    _ => return None,
                }
            }
        };
        Some(key)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Key::Function(number) => write!(f, "F{number}"),
            Key::Letter(letter) => write!(f, "{letter}"),
            Key::Digit(digit) => write!(f, "{digit}"),
            Key::Escape => f.write_str("Esc"),
            other => write!(f, "{other:?}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// One key, optionally held with Ctrl, Shift and Alt. The Windows key is not part of the
/// vocabulary: its shortcuts go to the shell, not to a target window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub modifiers: Modifiers,
    pub key: Key,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyStroke {
    pub virtual_key: u16,
    pub up: bool,
    pub extended: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChordError {
    Empty,
    UnknownKey(String),
    MissingKey,
    MultipleKeys,
    DuplicateModifier,
    /// The Windows key sends shortcuts to the shell rather than the target window.
    WindowsKey,
    /// Alt+Tab, Alt+Esc, Ctrl+Esc, Ctrl+Shift+Esc and Ctrl+Alt+Delete act on the desktop,
    /// not the target window.
    SystemWide,
    /// A letter, digit or function key outside its range.
    InvalidKey,
}

impl fmt::Display for ChordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChordError::Empty => f.write_str("no key given"),
            ChordError::UnknownKey(key) => write!(f, "unknown key {key:?}"),
            ChordError::MissingKey => f.write_str("a shortcut needs a key besides its modifiers"),
            ChordError::MultipleKeys => f.write_str("a shortcut has exactly one non-modifier key"),
            ChordError::DuplicateModifier => f.write_str("a modifier is repeated"),
            ChordError::WindowsKey => f.write_str("Windows key shortcuts go to the shell"),
            ChordError::SystemWide => {
                f.write_str("this shortcut acts on the desktop, not a window")
            }
            ChordError::InvalidKey => f.write_str("key out of range"),
        }
    }
}

impl std::error::Error for ChordError {}

const CTRL: u16 = 0x11;
const SHIFT: u16 = 0x10;
const ALT: u16 = 0x12;

impl Chord {
    pub fn key(key: Key) -> Self {
        Self {
            modifiers: Modifiers::default(),
            key,
        }
    }

    pub fn ctrl(mut self) -> Self {
        self.modifiers.ctrl = true;
        self
    }

    pub fn shift(mut self) -> Self {
        self.modifiers.shift = true;
        self
    }

    pub fn alt(mut self) -> Self {
        self.modifiers.alt = true;
        self
    }

    /// Refuse keys out of range and shortcuts that the desktop, not the window, handles.
    pub fn check(&self) -> Result<(), ChordError> {
        if self.key.virtual_key().is_none() {
            return Err(ChordError::InvalidKey);
        }
        let Modifiers { ctrl, alt, .. } = self.modifiers;
        let system_wide = match self.key {
            Key::Tab | Key::Escape if alt => true,
            Key::Escape if ctrl => true,
            Key::Delete if ctrl && alt => true,
            _ => false,
        };
        if system_wide {
            return Err(ChordError::SystemWide);
        }
        Ok(())
    }

    /// Modifiers down in Ctrl, Shift, Alt order, the key down and up, then modifiers up in
    /// reverse, so a chord never leaves a modifier held.
    pub fn strokes(&self) -> Result<Vec<KeyStroke>, ChordError> {
        self.check()?;
        let modifiers = [
            (self.modifiers.ctrl, CTRL),
            (self.modifiers.shift, SHIFT),
            (self.modifiers.alt, ALT),
        ]
        .into_iter()
        .filter_map(|(held, key)| held.then_some(key))
        .collect::<Vec<_>>();
        let stroke = |virtual_key, up, extended| KeyStroke {
            virtual_key,
            up,
            extended,
        };
        let key = self.key.virtual_key().ok_or(ChordError::InvalidKey)?;
        let extended = self.key.is_extended();
        let mut strokes = modifiers
            .iter()
            .map(|&modifier| stroke(modifier, false, false))
            .collect::<Vec<_>>();
        strokes.push(stroke(key, false, extended));
        strokes.push(stroke(key, true, extended));
        strokes.extend(
            modifiers
                .iter()
                .rev()
                .map(|&modifier| stroke(modifier, true, false)),
        );
        Ok(strokes)
    }
}

impl FromStr for Chord {
    type Err = ChordError;

    /// Parse `Enter`, `Ctrl+S`, `alt + f4`, `Ctrl+Shift+N` or `Ctrl++`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        if text.is_empty() {
            return Err(ChordError::Empty);
        }
        let (text, trailing_plus) = match text.strip_suffix("++") {
            Some(rest) => (rest, true),
            None if text == "+" => ("", true),
            None => (text, false),
        };
        let mut modifiers = Modifiers::default();
        let mut key = trailing_plus.then_some(Key::Plus);
        for token in text.split('+').map(str::trim) {
            if token.is_empty() && trailing_plus && text.is_empty() {
                continue;
            }
            let flag = match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => Some(&mut modifiers.ctrl),
                "shift" => Some(&mut modifiers.shift),
                "alt" => Some(&mut modifiers.alt),
                "win" | "windows" | "super" | "meta" | "cmd" => {
                    return Err(ChordError::WindowsKey);
                }
                _ => None,
            };
            match flag {
                Some(true) => return Err(ChordError::DuplicateModifier),
                Some(flag) => *flag = true,
                None if key.is_some() => return Err(ChordError::MultipleKeys),
                None if token.is_empty() => return Err(ChordError::UnknownKey(token.into())),
                None => {
                    key = Some(
                        Key::parse(token).ok_or_else(|| ChordError::UnknownKey(token.into()))?,
                    )
                }
            }
        }
        let chord = Chord {
            modifiers,
            key: key.ok_or(ChordError::MissingKey)?,
        };
        chord.check()?;
        Ok(chord)
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (held, name) in [
            (self.modifiers.ctrl, "Ctrl+"),
            (self.modifiers.shift, "Shift+"),
            (self.modifiers.alt, "Alt+"),
        ] {
            if held {
                f.write_str(name)?;
            }
        }
        write!(f, "{}", self.key)
    }
}

/// A top-level window, pinned to the process and thread that owned it when it was observed,
/// so a reused handle is rejected as stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowRef {
    pub handle: usize,
    pub process_id: u32,
    pub thread_id: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    pub window: WindowRef,
    pub title: String,
    pub class: String,
    /// The process image file name, such as `notepad.exe`; empty when Windows does not say.
    pub process: String,
    /// The owner window's handle; dialogs are owned by the window that opened them.
    pub owner: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TitleMatch {
    Exact(String),
    Contains(String),
}

/// Matches visible application windows by title, process or both, ignoring case.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowQuery {
    pub title: Option<TitleMatch>,
    /// `notepad`, `notepad.exe` or a full path all match `Notepad.exe`.
    pub process: Option<String>,
}

impl WindowQuery {
    pub fn title(title: impl Into<String>) -> Self {
        Self {
            title: Some(TitleMatch::Exact(title.into())),
            process: None,
        }
    }

    pub fn title_contains(text: impl Into<String>) -> Self {
        Self {
            title: Some(TitleMatch::Contains(text.into())),
            process: None,
        }
    }

    pub fn process(name: impl Into<String>) -> Self {
        Self {
            title: None,
            process: Some(name.into()),
        }
    }

    /// A query with no non-empty criterion would match every window, so it is refused.
    pub fn check(&self) -> Result<(), DesktopError> {
        let title = match &self.title {
            Some(TitleMatch::Exact(text) | TitleMatch::Contains(text)) => !text.trim().is_empty(),
            None => false,
        };
        let process = self
            .process
            .as_deref()
            .is_some_and(|name| !process_stem(name).is_empty());
        if title || process {
            Ok(())
        } else {
            Err(DesktopError::EmptyQuery)
        }
    }

    pub fn matches(&self, window: &WindowInfo) -> bool {
        if self.check().is_err() {
            return false;
        }
        let title = window.title.trim().to_lowercase();
        let title_ok = match &self.title {
            None => true,
            Some(TitleMatch::Exact(text)) => title == text.trim().to_lowercase(),
            Some(TitleMatch::Contains(text)) => title.contains(&text.trim().to_lowercase()),
        };
        let process_ok = self.process.as_deref().is_none_or(|name| {
            let stem = process_stem(name);
            !stem.is_empty() && stem == process_stem(&window.process)
        });
        title_ok && process_ok
    }
}

/// `C:\Windows\notepad.EXE` and `Notepad` both become `notepad`.
pub fn process_stem(name: &str) -> String {
    let file = name.trim().rsplit(['\\', '/']).next().unwrap_or_default();
    let lower = file.to_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_owned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowSelector {
    Window(WindowRef),
    /// Must match exactly one window; several matches are refused as ambiguous.
    Query(WindowQuery),
}

/// Pick the one window a selector names from windows listed in Z-order.
/// A named window that is not an app window (the desktop, the taskbar, or Howl's own
/// chrome) is refused as `NotAppWindow`, whether it is named by reference or by query.
pub fn select_window(
    windows: &[WindowInfo],
    selector: &WindowSelector,
) -> Result<WindowInfo, DesktopError> {
    let eligible = |info: &&WindowInfo| is_app_window(&info.class, &info.title, 0, false);
    match selector {
        WindowSelector::Window(window) => {
            let info = windows
                .iter()
                .find(|info| info.window == *window)
                .ok_or(DesktopError::StaleWindow)?;
            if eligible(&info) {
                Ok(info.clone())
            } else {
                Err(DesktopError::NotAppWindow)
            }
        }
        WindowSelector::Query(query) => {
            query.check()?;
            let mut matches = windows
                .iter()
                .filter(eligible)
                .filter(|info| query.matches(info));
            match (matches.next(), matches.next()) {
                (None, _) => Err(DesktopError::NoMatch),
                (Some(one), None) => Ok(one.clone()),
                (Some(first), Some(second)) => Err(DesktopError::Ambiguous(
                    [first, second]
                        .into_iter()
                        .chain(matches)
                        .cloned()
                        .collect(),
                )),
            }
        }
    }
}

const SHELL_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "Progman",
    "WorkerW",
    "Windows.UI.Core.CoreWindow",
    "Shell_InputSwitchTopLevelWindow",
    "Xaml_WindowedPopupClass",
    "ForegroundStaging",
    "EdgeUiInputTopWndClass",
    "MultitaskingViewFrame",
    "tooltips_class32",
    "HowlPCTrayInstanceWindow",
    "HowlPCActionHint",
];
const EX_TOOLWINDOW: u32 = 0x0000_0080;
const EX_NOACTIVATE: u32 = 0x0800_0000;

/// Whether a visible top-level window is one a person could switch to: titled, not
/// DWM-cloaked, not a tool or non-activating window, and not shell or Howl chrome.
pub fn is_app_window(class: &str, title: &str, ex_style: u32, cloaked: bool) -> bool {
    !cloaked
        && ex_style & (EX_TOOLWINDOW | EX_NOACTIVATE) == 0
        && !title.trim().is_empty()
        && !SHELL_CLASSES
            .iter()
            .any(|shell| shell.eq_ignore_ascii_case(class.trim()))
}

/// The policy for every window an action may target or list: an app window
/// ([`is_app_window`]) that does not belong to `own_process`, so Howl never presses keys
/// into, switches to or waits on its own windows, such as its confirmation dialog.
pub fn is_target_window(
    window: &WindowInfo,
    ex_style: u32,
    cloaked: bool,
    own_process: u32,
) -> bool {
    window.window.process_id != own_process
        && is_app_window(&window.class, &window.title, ex_style, cloaked)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppSpec {
    /// A program name such as `notepad` or `mspaint.exe`, found through the App Paths
    /// registration or the system and `PATH` directories, never the current directory.
    Name(String),
    /// An absolute path to an existing `.exe`.
    Path(PathBuf),
    /// Something the Windows shell opens: a Start menu app (`shell:AppsFolder\<id>`), an
    /// existing folder or document, an `https:` link or a `mailto:` draft, which the mail
    /// app opens unsent. Resolve it with [`crate::actions::open::resolve`]. `window` tells
    /// the window it opens apart from others.
    Shell { target: String, window: ShellWindow },
}

/// How the window an [`AppSpec::Shell`] open produces is told apart from other windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellWindow {
    /// A window of this program, by its image name's stem, such as `winword`.
    Program(String),
    /// A window with this app user model id, as a Store app's frame has.
    App(String),
    /// A window whose title starts with this folder or file name (`report.docx - Word`),
    /// or with its stem when the title leaves the extension out.
    Named(String),
    /// Nothing tells its window apart, as for a link opened in a running browser.
    Unknown,
}

impl ShellWindow {
    /// Whether `window` is one; `app_id` reads a window's app user model id.
    pub fn shows(
        &self,
        window: &WindowInfo,
        app_id: &dyn Fn(&WindowInfo) -> Option<String>,
    ) -> bool {
        self.closeness(window, app_id).is_some()
    }

    /// How surely `window` is one: 0 by its program, its app id, or a title that starts
    /// with the whole file or folder name; 1 by a title that leaves the extension out
    /// (`Budget - Excel` for `Budget.xlsx`); `None` when it is not one.
    pub fn closeness(
        &self,
        window: &WindowInfo,
        app_id: &dyn Fn(&WindowInfo) -> Option<String>,
    ) -> Option<u8> {
        const SEPARATORS: [&str; 3] = [" - ", " — ", " – "];
        // The title is `name`, or `name` then a separator and only the app's name.
        let names = |title: &str, name: &str, whole: bool| {
            title == name
                || SEPARATORS.iter().any(|separator| {
                    title
                        .strip_prefix(name)
                        .and_then(|rest| rest.strip_prefix(separator))
                        .is_some_and(|app| {
                            whole || !SEPARATORS.iter().any(|other| app.contains(other))
                        })
                })
        };
        let found = match self {
            ShellWindow::Program(program) => {
                !program.is_empty() && process_stem(&window.process) == *program
            }
            ShellWindow::App(id) => {
                app_id(window).is_some_and(|found| found.eq_ignore_ascii_case(id))
            }
            ShellWindow::Named(name) => {
                let name = name.trim().to_lowercase();
                let title = window.title.trim().to_lowercase();
                if name.is_empty() {
                    return None;
                }
                if names(&title, &name, true) {
                    return Some(0);
                }
                let stem = name
                    .rsplit_once('.')
                    .filter(|(stem, extension)| {
                        !stem.is_empty() && (1..=5).contains(&extension.len())
                    })
                    .map(|(stem, _)| stem);
                return stem.filter(|stem| names(&title, stem, false)).map(|_| 1);
            }
            ShellWindow::Unknown => false,
        };
        found.then_some(0)
    }
}

impl AppSpec {
    /// `Notepad` becomes `Notepad.exe`. Names are letters, digits, spaces, `.`, `-` and
    /// `_`, so a URL, document or command line cannot pass as a program name.
    pub fn executable_name(name: &str) -> Result<String, DesktopError> {
        let name = name.trim();
        if name.is_empty()
            || name.len() > 64
            || name.starts_with('.')
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_'))
        {
            return Err(DesktopError::InvalidApp);
        }
        Ok(if name.to_ascii_lowercase().ends_with(".exe") {
            name.to_owned()
        } else {
            format!("{name}.exe")
        })
    }

    /// Resolve to an absolute `.exe` path. `registered` looks up App Paths; `directories`
    /// are searched in order and relative entries are skipped.
    pub fn resolve(
        &self,
        registered: impl Fn(&str) -> Option<PathBuf>,
        directories: &[PathBuf],
        is_file: impl Fn(&Path) -> bool,
    ) -> Result<PathBuf, DesktopError> {
        let usable = |path: &Path| {
            path.is_absolute()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
                && is_file(path)
        };
        match self {
            AppSpec::Path(path) if usable(path) => Ok(path.clone()),
            AppSpec::Path(path) if !path.is_absolute() => Err(DesktopError::InvalidApp),
            AppSpec::Path(_) => Err(DesktopError::AppNotFound),
            AppSpec::Shell { .. } => Err(DesktopError::InvalidApp),
            AppSpec::Name(name) => {
                let file = Self::executable_name(name)?;
                registered(&file)
                    .filter(|path| usable(path))
                    .or_else(|| {
                        directories
                            .iter()
                            .filter(|directory| directory.is_absolute())
                            .map(|directory| directory.join(&file))
                            .find(|path| usable(path))
                    })
                    .ok_or(DesktopError::AppNotFound)
            }
        }
    }
}

/// How the window an app launch produced was told apart from other windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attribution {
    /// A new window owned by the launched process.
    LaunchedProcess,
    /// A new window whose process has the program's name (a launcher stub handed off).
    ProcessName,
    /// No new window; an existing window of the program came to the foreground
    /// (a single-instance app such as Windows 11 Notepad opening a tab).
    Reused,
    /// A new window that names what the shell opened: a Store app's frame by its app
    /// user model id, or a folder or document by the title it starts with.
    Title,
}

/// Attribute a window to a launch from the windows before and after it, both in Z-order.
/// Returns `None` while nothing can be attributed. A new window is attributed only by its
/// process or the program's name: a new window in front with neither is not evidence of the
/// launch, since any app can open one at the same moment.
pub fn attribute_launch(
    before: &[WindowInfo],
    after: &[WindowInfo],
    launched: u32,
    program: &str,
    foreground: Option<WindowRef>,
    allow_reuse: bool,
) -> Option<(WindowInfo, Attribution)> {
    let stem = process_stem(program);
    let new = after
        .iter()
        .filter(|window| !before.iter().any(|old| old.window == window.window))
        .collect::<Vec<_>>();
    let main_first = |candidates: Vec<&WindowInfo>| {
        candidates
            .iter()
            .find(|window| window.owner.is_none())
            .or(candidates.first())
            .map(|window| (*window).clone())
    };
    let by_process = new
        .iter()
        .copied()
        .filter(|window| window.window.process_id == launched)
        .collect();
    if let Some(window) = main_first(by_process) {
        return Some((window, Attribution::LaunchedProcess));
    }
    let by_name = new
        .iter()
        .copied()
        .filter(|window| !stem.is_empty() && process_stem(&window.process) == stem)
        .collect();
    if let Some(window) = main_first(by_name) {
        return Some((window, Attribution::ProcessName));
    }
    if allow_reuse && new.is_empty() {
        return after
            .iter()
            .find(|window| {
                Some(window.window) == foreground
                    && (window.window.process_id == launched
                        || (!stem.is_empty() && process_stem(&window.process) == stem))
            })
            .map(|window| (window.clone(), Attribution::Reused));
    }
    None
}

/// Attribute a window to a shell open, from the windows before and after it: by the
/// process the shell started (`launched` is 0 when it started none), else by a new
/// window that `window` says is the one opened. A title that only mentions the name, as
/// "Word count - Notepad" mentions Word, is no evidence.
pub fn attribute_opened(
    before: &[WindowInfo],
    after: &[WindowInfo],
    launched: u32,
    window: &ShellWindow,
    app_id: &dyn Fn(&WindowInfo) -> Option<String>,
) -> Option<(WindowInfo, Attribution)> {
    if launched != 0
        && let Some(found) = attribute_launch(before, after, launched, "", None, false)
    {
        return Some(found);
    }
    let new = after
        .iter()
        .filter(|found| !before.iter().any(|old| old.window == found.window))
        .filter_map(|found| Some((window.closeness(found, app_id)?, found)))
        .collect::<Vec<_>>();
    let closest = new.iter().map(|(closeness, _)| *closeness).min();
    let new = new
        .into_iter()
        .filter(|(closeness, _)| Some(*closeness) == closest)
        .map(|(_, found)| found)
        .collect::<Vec<_>>();
    let attribution = match window {
        ShellWindow::Program(_) => Attribution::ProcessName,
        _ => Attribution::Title,
    };
    new.iter()
        .find(|found| found.owner.is_none())
        .or(new.first())
        .map(|found| ((*found).clone(), attribution))
}

/// Window-level changes after a key press. `title_now` is the target's current title, or
/// `None` once it has closed; `after` lists visible windows in Z-order.
pub fn window_changes(
    target: &WindowInfo,
    before: &[WindowInfo],
    after: &[WindowInfo],
    title_now: Option<&str>,
    foreground: Option<&WindowInfo>,
) -> Vec<WindowChange> {
    let mut changes = Vec::new();
    match title_now {
        None => changes.push(WindowChange::Closed),
        Some(title) if title != target.title => changes.push(WindowChange::TitleChanged {
            from: target.title.clone(),
            to: title.to_owned(),
        }),
        Some(_) => {}
    }
    let opened_by_target = |window: &WindowInfo| {
        !before.iter().any(|old| old.window == window.window)
            && window.window != target.window
            && (window.window.process_id == target.window.process_id
                || window.owner == Some(target.window.handle))
    };
    let mut opened = after
        .iter()
        .filter(|window| opened_by_target(window))
        .cloned()
        .collect::<Vec<_>>();
    if let Some(foreground) = foreground
        && foreground.window != target.window
        && !opened
            .iter()
            .any(|window| window.window == foreground.window)
    {
        if opened_by_target(foreground) {
            opened.insert(0, foreground.clone());
        } else {
            changes.push(WindowChange::Foreground(foreground.clone()));
        }
    }
    changes.extend(opened.into_iter().map(WindowChange::Opened));
    changes
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitCondition {
    /// A visible window matching the query exists (already, or before the timeout).
    Appears(WindowQuery),
    /// No visible window matches the query.
    Closes(WindowQuery),
    /// This particular window no longer exists or is no longer visible.
    ClosesWindow(WindowRef),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopAction {
    /// Press one key or chord in the named window, bringing it to the front under a
    /// bounded lease. The window stays in front afterwards.
    Press {
        target: WindowSelector,
        chord: Chord,
    },
    /// Launch a program and report the window it produced, waiting up to `timeout`.
    Open { app: AppSpec, timeout: Duration },
    /// Bring an existing window to the front, restoring it if minimized.
    SwitchTo(WindowSelector),
    Wait {
        condition: WaitCondition,
        timeout: Duration,
    },
}

/// One check of a wait condition. `scan` lists visible windows, or is `None` when the scan
/// failed: a failed scan is no evidence, so neither appearance nor closure is met. `live`
/// says whether a particular window still exists. Returns whether the condition holds and
/// the window involved: the match that appeared, or the match or window still present.
pub fn check_wait(
    condition: &WaitCondition,
    scan: Option<&[WindowInfo]>,
    live: impl Fn(WindowRef) -> bool,
) -> (bool, Option<WindowInfo>) {
    let find = |predicate: &dyn Fn(&WindowInfo) -> bool| {
        scan.and_then(|windows| windows.iter().find(|window| predicate(window)).cloned())
    };
    match condition {
        WaitCondition::Appears(query) => {
            let found = find(&|window| query.matches(window));
            (found.is_some(), found)
        }
        WaitCondition::Closes(query) => {
            let found = find(&|window| query.matches(window));
            (scan.is_some() && found.is_none(), found)
        }
        WaitCondition::ClosesWindow(target) => {
            (!live(*target), find(&|window| window.window == *target))
        }
    }
}

/// What a window did after a key press, observed at the window level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowChange {
    /// The target window no longer exists.
    Closed,
    /// A new window of the target's process, or owned by the target, appeared.
    Opened(WindowInfo),
    TitleChanged {
        from: String,
        to: String,
    },
    /// The foreground moved off the target to this window.
    Foreground(WindowInfo),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PressReport {
    pub target: WindowInfo,
    pub chord: Chord,
    /// Window-level changes seen within the settle time; empty when none were seen. Many
    /// keys (typing, Tab, arrows) change nothing at this level.
    pub changes: Vec<WindowChange>,
    pub foreground: Option<WindowInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenReport {
    pub program: PathBuf,
    pub process_id: u32,
    pub window: Option<(WindowInfo, Attribution)>,
    /// When no window was attributed: windows that appeared during the launch but are tied
    /// to it by neither process nor name. Not evidence of the launch.
    pub unattributed: Vec<WindowInfo>,
    /// The launched process's exit code if it had already exited, as launcher stubs do.
    pub exit_code: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchReport {
    pub window: WindowInfo,
    pub restored: bool,
    pub foreground: Option<WindowInfo>,
}

impl SwitchReport {
    /// The target, or a window it owns such as its open dialog, is in front.
    pub fn activated(&self) -> bool {
        self.foreground.as_ref().is_some_and(|foreground| {
            foreground.window == self.window.window
                || foreground.owner == Some(self.window.window.handle)
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitReport {
    pub condition: WaitCondition,
    pub met: bool,
    /// The window that appeared, or the window that was present and then closed.
    pub window: Option<WindowInfo>,
    /// The condition already held at the first check.
    pub already: bool,
    pub elapsed: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopReport {
    Pressed(PressReport),
    Opened(OpenReport),
    Switched(SwitchReport),
    Waited(WaitReport),
}

impl DesktopReport {
    /// `Verified` when the report holds positive evidence: a window-level change after a key
    /// press, a window attributed to a launch, the target in front after a switch, or a met
    /// wait. A wait that timed out is an observed negative, reported as `Unknown` here and
    /// as `met: false` in its report.
    pub fn verification(&self) -> Verification {
        let verified = match self {
            DesktopReport::Pressed(report) => !report.changes.is_empty(),
            DesktopReport::Opened(report) => report.window.is_some(),
            DesktopReport::Switched(report) => report.activated(),
            DesktopReport::Waited(report) => report.met,
        };
        if verified {
            Verification::Verified
        } else {
            Verification::Unknown
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopError {
    /// A query with no title or process would match any window.
    EmptyQuery,
    NoMatch,
    /// A query matched several windows, listed in Z-order; name one with `WindowSelector::Window`.
    Ambiguous(Vec<WindowInfo>),
    /// Several Start menu apps have the name that was asked for.
    AmbiguousApp(Vec<crate::actions::open::InstalledApp>),
    /// The window closed, is hidden, or its handle now belongs to another process or thread.
    StaleWindow,
    /// The window is not an app window: the desktop, the taskbar, a cloaked, tool or
    /// non-activating window, or one of Howl's own windows.
    NotAppWindow,
    InvalidChord(ChordError),
    /// Not a program name or an absolute `.exe` path.
    InvalidApp,
    AppNotFound,
    LaunchFailed(String),
    TimeoutTooLong,
    Minimized,
    /// The window is disabled, usually because it has a modal dialog open; target the dialog.
    Disabled,
    /// The user is holding a modifier key or mouse button.
    UserInputActive,
    /// The target could not be brought to the front within the lease.
    FocusRefused,
    /// The foreground moved off the target before input was sent.
    FocusLost,
    /// Windows accepted only part of the input; any held modifiers were released.
    InputRejected,
    /// Windows took none of the input, or only modifier keys, so no key was pressed.
    /// Any held modifiers were released.
    InputBlocked,
    /// The chord would type or paste into the focused control, which is a password field
    /// or could not be shown not to be one. Nothing was sent.
    PasswordField(PasswordRefused),
    Unavailable,
    /// The launch was called off through its [`LaunchGate`] before the program started,
    /// so nothing ran.
    CalledOff,
}

impl DesktopError {
    /// How sending a chord's `strokes` ended when Windows accepted the first `accepted`
    /// of them. Its key was pressed only once its key-down, the last stroke down, was.
    pub fn from_sent(accepted: usize, strokes: &[KeyStroke]) -> Result<(), DesktopError> {
        let key_down = strokes.iter().filter(|stroke| !stroke.up).count();
        match accepted {
            _ if accepted >= strokes.len() => Ok(()),
            _ if accepted < key_down => Err(DesktopError::InputBlocked),
            _ => Err(DesktopError::InputRejected),
        }
    }

    /// Whether the action was refused before any input reached Windows or any program
    /// was started. When it failed later, such as with input Windows took only part of,
    /// some of it may have arrived.
    pub fn sent_nothing(&self) -> bool {
        !matches!(
            self,
            DesktopError::InputRejected | DesktopError::LaunchFailed(_)
        )
    }
}

impl fmt::Display for DesktopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DesktopError::Ambiguous(windows) => {
                write!(f, "{} windows match", windows.len())
            }
            DesktopError::AmbiguousApp(apps) => write!(f, "{} apps match", apps.len()),
            DesktopError::InvalidChord(error) => write!(f, "{error}"),
            DesktopError::LaunchFailed(reason) => write!(f, "launch failed: {reason}"),
            DesktopError::PasswordField(refused) => write!(f, "{refused}"),
            other => write!(f, "{other:?}"),
        }
    }
}

impl std::error::Error for DesktopError {}

impl From<ChordError> for DesktopError {
    fn from(error: ChordError) -> Self {
        DesktopError::InvalidChord(error)
    }
}

pub trait DesktopExecutor {
    /// True only for an executor with no effects outside an in-memory fixture.
    fn is_simulated(&self) -> bool {
        false
    }

    /// Carry out one action and report what was observed. Refusals and impossible requests
    /// are errors; an action that ran but showed no evidence is an `Unknown` report.
    fn execute(&mut self, action: &DesktopAction) -> Result<DesktopReport, DesktopError>;
}

/// An in-memory desktop for engine and planner tests. Opening a registered program adds a
/// window and brings it to the front, a switch moves the foreground, key presses are
/// recorded without effect, and waits are decided at once without sleeping.
#[derive(Debug, Default)]
pub struct FixtureDesktop {
    /// Visible windows, front first.
    pub windows: Vec<WindowInfo>,
    /// Program file names (`notepad.exe`) and the title of the window each opens.
    pub programs: Vec<(String, String)>,
    pub pressed: Vec<(WindowRef, Chord)>,
    /// Checked right before a program "starts", as [`LaunchGate`] describes.
    pub gate: Option<Arc<LaunchGate>>,
    next_handle: usize,
}

impl FixtureDesktop {
    pub fn new(programs: impl IntoIterator<Item = (String, String)>) -> Self {
        Self {
            programs: programs.into_iter().collect(),
            next_handle: 0x1000,
            ..Self::default()
        }
    }

    fn foreground(&self) -> Option<WindowInfo> {
        self.windows.first().cloned()
    }
}

impl DesktopExecutor for FixtureDesktop {
    fn is_simulated(&self) -> bool {
        true
    }

    fn execute(&mut self, action: &DesktopAction) -> Result<DesktopReport, DesktopError> {
        match action {
            DesktopAction::Press { target, chord } => {
                chord.check()?;
                let target = select_window(&self.windows, target)?;
                self.pressed.push((target.window, *chord));
                Ok(DesktopReport::Pressed(PressReport {
                    target,
                    chord: *chord,
                    changes: Vec::new(),
                    foreground: self.foreground(),
                }))
            }
            DesktopAction::Open { app, timeout } => {
                if *timeout > MAX_WAIT {
                    return Err(DesktopError::TimeoutTooLong);
                }
                let opens = |program: &str, title: &str| match app {
                    AppSpec::Name(name) => AppSpec::executable_name(name)
                        .is_ok_and(|name| process_stem(program) == process_stem(&name)),
                    AppSpec::Path(path) => path.file_name().is_some_and(|name| {
                        process_stem(program) == process_stem(&name.to_string_lossy())
                    }),
                    AppSpec::Shell { window, .. } => match window {
                        ShellWindow::Program(stem) => process_stem(program) == *stem,
                        ShellWindow::App(name) | ShellWindow::Named(name) => {
                            name.eq_ignore_ascii_case(title)
                        }
                        ShellWindow::Unknown => false,
                    },
                };
                match app {
                    AppSpec::Name(name) => drop(AppSpec::executable_name(name)?),
                    AppSpec::Path(path) if path.file_name().is_none() => {
                        return Err(DesktopError::InvalidApp);
                    }
                    _ => {}
                }
                let (program, title) = self
                    .programs
                    .iter()
                    .find(|(program, title)| opens(program, title))
                    .cloned()
                    .ok_or(DesktopError::AppNotFound)?;
                if !gate_passes(self.gate.as_deref()) {
                    return Err(DesktopError::CalledOff);
                }
                if let Some(gate) = self.gate.as_deref() {
                    gate.started();
                }
                self.next_handle += 4;
                let process_id = self.next_handle as u32;
                let window = WindowInfo {
                    window: WindowRef {
                        handle: self.next_handle,
                        process_id,
                        thread_id: process_id + 1,
                    },
                    title,
                    class: "Fixture".into(),
                    process: program.clone(),
                    owner: None,
                };
                self.windows.insert(0, window.clone());
                Ok(DesktopReport::Opened(OpenReport {
                    program: PathBuf::from(program),
                    process_id,
                    window: Some((window, Attribution::LaunchedProcess)),
                    unattributed: Vec::new(),
                    exit_code: None,
                }))
            }
            DesktopAction::SwitchTo(selector) => {
                let window = select_window(&self.windows, selector)?;
                if !gate_passes(self.gate.as_deref()) {
                    return Err(DesktopError::CalledOff);
                }
                if let Some(gate) = self.gate.as_deref() {
                    gate.started();
                }
                self.windows.retain(|other| other.window != window.window);
                self.windows.insert(0, window.clone());
                Ok(DesktopReport::Switched(SwitchReport {
                    window,
                    restored: false,
                    foreground: self.foreground(),
                }))
            }
            DesktopAction::Wait { condition, timeout } => {
                if *timeout > MAX_WAIT {
                    return Err(DesktopError::TimeoutTooLong);
                }
                if let WaitCondition::Appears(query) | WaitCondition::Closes(query) = condition {
                    query.check()?;
                }
                let (met, window) = check_wait(condition, Some(&self.windows), |target| {
                    self.windows.iter().any(|window| window.window == target)
                });
                Ok(DesktopReport::Waited(WaitReport {
                    condition: condition.clone(),
                    met,
                    window,
                    already: met,
                    elapsed: if met { Duration::ZERO } else { *timeout },
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests;
