//! "Open X" and "switch to X" the way people say them. An app name is looked up in the
//! windows already open first, so opening a running app switches to it, then in the
//! Start menu's app list (the shell's AppsFolder, which holds Start menu shortcuts and
//! Store apps), then through App Paths and the system and `PATH` folders. Known
//! folders, existing drive paths, `https:` links and `mailto:` drafts open through the
//! shell. A name that several windows or apps share is refused, so nothing opens on a
//! guess. The rules are platform-neutral; [`crate::actions::NativeDesktop::places`]
//! reads the PC on Windows.

use super::desktop::{AppSpec, DesktopError, WindowInfo, process_stem};
use std::path::PathBuf;

/// The longest text an open or switch target may be.
const MAX_TARGET: usize = 2048;

/// An app in the Start menu's app list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledApp {
    /// The name the Start menu shows, such as `Word` or `Calculator`.
    pub name: String,
    /// The shell's parsing name: an app user model id or a known-folder path.
    pub id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KnownFolder {
    Desktop,
    Documents,
    Downloads,
    Music,
    Pictures,
    Videos,
}

impl KnownFolder {
    const ALL: [KnownFolder; 6] = [
        KnownFolder::Desktop,
        KnownFolder::Documents,
        KnownFolder::Downloads,
        KnownFolder::Music,
        KnownFolder::Pictures,
        KnownFolder::Videos,
    ];

    /// `Downloads`, `my downloads` or `the downloads folder`.
    fn named(text: &str) -> Option<Self> {
        let lower = text.trim().to_lowercase();
        let lower = lower.strip_suffix(" folder").unwrap_or(&lower);
        let lower = ["my ", "the "]
            .iter()
            .find_map(|prefix| lower.strip_prefix(prefix))
            .unwrap_or(lower);
        Self::ALL
            .into_iter()
            .find(|folder| format!("{folder:?}").eq_ignore_ascii_case(lower))
    }
}

/// What an open target names, told apart from its text alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target<'a> {
    Web(&'a str),
    Mail(&'a str),
    Folder(KnownFolder),
    /// A drive path such as `C:\Users\me\report.docx`, with `/` written as `\`.
    Path(String),
    App(&'a str),
    /// Another scheme, a network share, a control character, or nothing.
    Invalid,
}

/// Tell what `text` names. Surrounding quotes are dropped.
pub fn target(text: &str) -> Target<'_> {
    let text = text.trim().trim_matches('"').trim();
    if text.is_empty() || text.len() > MAX_TARGET || text.chars().any(char::is_control) {
        return Target::Invalid;
    }
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    if let Some(rest) = lower.strip_prefix("https://") {
        return match rest.is_empty() || text.contains([' ', '"', '<', '>']) {
            true => Target::Invalid,
            false => Target::Web(text),
        };
    }
    if let Some(rest) = lower.strip_prefix("mailto:") {
        return match rest.is_empty() || text.contains([' ', '"', '<', '>']) {
            true => Target::Invalid,
            false => Target::Mail(text),
        };
    }
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        return Target::Path(text.replace('/', "\\"));
    }
    let scheme = lower
        .split_once(':')
        .is_some_and(|(scheme, _)| !scheme.is_empty() && !scheme.contains(' '));
    if scheme || text.starts_with(['\\', '/']) {
        return Target::Invalid;
    }
    match KnownFolder::named(text) {
        Some(folder) => Target::Folder(folder),
        None => Target::App(text),
    }
}

/// What resolving an open target came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opening {
    /// The app is already open in this window: bring it forward instead of launching.
    Switch(WindowInfo),
    Launch(AppSpec),
}

/// What the PC offers to open, read only as far as a target needs.
pub trait Places {
    /// Visible app windows, front first.
    fn windows(&self) -> Result<Vec<WindowInfo>, DesktopError>;
    /// The Start menu's app list; empty when it cannot be read.
    fn installed(&self) -> Vec<InstalledApp>;
    fn known_folder(&self, folder: KnownFolder) -> Option<PathBuf>;
    /// Whether a file or folder exists at this drive path.
    fn exists(&self, path: &str) -> bool;
    /// A program found through App Paths or the system and `PATH` folders.
    fn program(&self, name: &str) -> Result<PathBuf, DesktopError>;
}

/// Lower case with single spaces and without a leading "Microsoft", so `Edge` names
/// `Microsoft Edge`.
fn key(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = words.to_lowercase();
    lower
        .strip_prefix("microsoft ")
        .map_or(lower.clone(), str::to_owned)
}

/// Whether `window` is the app `name` names: its whole title, the app name its title
/// ends with (`Budget.xlsx - Excel`), or its program (`spotify`).
fn names_window(name: &str, window: &WindowInfo) -> bool {
    let wanted = key(name);
    let suffix = [" - ", " — ", " – "]
        .iter()
        .filter_map(|separator| window.title.rsplit_once(separator))
        .map(|(_, suffix)| suffix)
        .min_by_key(|suffix| suffix.len())
        .unwrap_or_default();
    !wanted.is_empty()
        && (key(&window.title) == wanted
            || key(suffix) == wanted
            || process_stem(&window.process) == wanted)
}

/// The one open main window `name` names. Several are refused as ambiguous, front
/// first; dialogs are left out, since switching to their window brings them along.
pub fn running(name: &str, windows: &[WindowInfo]) -> Result<WindowInfo, DesktopError> {
    let matches = windows
        .iter()
        .filter(|window| window.owner.is_none() && names_window(name, window))
        .cloned()
        .collect::<Vec<_>>();
    match matches.len() {
        0 => Err(DesktopError::NoMatch),
        1 => Ok(matches.into_iter().next().expect("one match")),
        _ => Err(DesktopError::Ambiguous(matches)),
    }
}

fn shell(target: impl Into<String>, title: impl Into<String>) -> Opening {
    Opening::Launch(AppSpec::Shell {
        target: target.into(),
        title: title.into(),
    })
}

/// The name a window opened for `path` shows: a folder's name or a file's stem.
fn shown_name(path: &str) -> String {
    let file = path.rsplit('\\').next().unwrap_or_default();
    match file.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => file,
    }
    .to_owned()
}

/// Resolve what `text` asks to open, in order: links, mail drafts, known folders and
/// paths, then an app's open window, its Start menu entry, and App Paths and `PATH`.
pub fn resolve(text: &str, places: &impl Places) -> Result<Opening, DesktopError> {
    match target(text) {
        Target::Invalid => Err(DesktopError::InvalidApp),
        Target::Web(link) | Target::Mail(link) => Ok(shell(link, "")),
        Target::Folder(folder) => places
            .known_folder(folder)
            .map(|path| shell(path.to_string_lossy(), format!("{folder:?}")))
            .ok_or(DesktopError::AppNotFound),
        Target::Path(path) if places.exists(&path) => {
            let title = shown_name(&path);
            Ok(shell(path, title))
        }
        Target::Path(_) => Err(DesktopError::AppNotFound),
        Target::App(name) => match running(name, &places.windows()?) {
            Ok(window) => Ok(Opening::Switch(window)),
            Err(DesktopError::NoMatch) => installed_or_program(name, places),
            Err(error) => Err(error),
        },
    }
}

fn installed_or_program(name: &str, places: &impl Places) -> Result<Opening, DesktopError> {
    let wanted = key(name);
    let mut found: Vec<InstalledApp> = Vec::new();
    for app in places.installed() {
        if key(&app.name) == wanted && !found.iter().any(|other| other.id == app.id) {
            found.push(app);
        }
    }
    match found.as_slice() {
        [] => places
            .program(name)
            .map(|program| Opening::Launch(AppSpec::Path(program)))
            .map_err(|_| DesktopError::AppNotFound),
        [app] => Ok(shell(
            format!("shell:AppsFolder\\{}", app.id),
            app.name.clone(),
        )),
        _ => Err(DesktopError::AmbiguousApp(
            found.into_iter().map(|app| app.name).collect(),
        )),
    }
}

/// What to tell the user when opening or switching to `text` was refused.
pub fn refusal(text: &str, error: &DesktopError) -> String {
    let name = text.trim().trim_matches('"').trim();
    match error {
        DesktopError::Ambiguous(windows) => {
            let titles = windows
                .iter()
                .map(|window| format!("\"{}\"", window.title))
                .collect::<Vec<_>>();
            let (last, rest) = titles.split_last().expect("several windows");
            format!(
                "Which one: {} or {last}? Nothing was opened.",
                rest.join(", ")
            )
        }
        DesktopError::AmbiguousApp(names) => format!(
            "{} apps in the Start menu are called \"{}\". Open the one you want from the Start menu. Nothing was opened.",
            names.len(),
            names.first().map_or(name, String::as_str)
        ),
        DesktopError::NoMatch => format!("No open window is \"{name}\"."),
        DesktopError::AppNotFound => format!("Howl could not find \"{name}\" to open."),
        DesktopError::InvalidApp => {
            format!(
                "Howl opens apps, folders, drive paths, https links and mailto drafts, not \"{name}\"."
            )
        }
        other => format!("Could not open \"{name}\": {other}."),
    }
}

#[cfg(test)]
mod tests;
