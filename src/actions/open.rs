//! "Open X" and "switch to X" the way people say them. An app name is looked up in the
//! windows already open first, so opening a running app switches to it, then in the
//! Start menu's app list (the shell's AppsFolder, which holds Start menu shortcuts and
//! Store apps), then through App Paths and the system and `PATH` folders. Known
//! folders, existing drive paths, `https:` links and `mailto:` drafts open through the
//! shell. A name that several windows or apps share is not opened on a guess: the
//! caller gets the choices to ask about. The rules are platform-neutral;
//! [`crate::actions::NativeDesktop::opening`] reads the PC on Windows.

use super::desktop::{AppSpec, DesktopError, ShellWindow, WindowInfo, process_stem};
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
    /// What the entry's shortcut starts, when it is a shortcut to a file.
    pub target: Option<String>,
}

impl InstalledApp {
    /// What the entry starts: its shortcut's target, or else its parsing name.
    pub fn runs(&self) -> &str {
        self.target.as_deref().unwrap_or(&self.id)
    }

    /// How the window it opens is told apart: by the program it starts when that is
    /// known, else by its app user model id.
    fn window(&self) -> ShellWindow {
        match file_name(self.runs()) {
            file if file.to_lowercase().ends_with(".exe") => {
                ShellWindow::Program(process_stem(file))
            }
            _ => ShellWindow::App(self.id.clone()),
        }
    }

    /// The entry named for a choice: its name and what it starts.
    fn label(&self) -> String {
        format!("{} ({})", self.name, file_name(self.runs()))
    }

    fn opening(&self) -> Opening {
        Opening::Launch {
            app: AppSpec::Shell {
                target: format!("shell:AppsFolder\\{}", self.id),
                window: self.window(),
            },
            runs: self.runs().to_owned(),
        }
    }
}

/// The last part of a path, or the whole text when it has none.
fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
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

/// `text` without the spaces and quotes around it, as [`target`] reads it.
fn operand(text: &str) -> &str {
    text.trim().trim_matches('"').trim()
}

/// Tell what `text` names. Surrounding quotes are dropped.
pub fn target(text: &str) -> Target<'_> {
    let text = operand(text);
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
    /// Launch `app`. `runs` is the program, file or link it starts, as far as it is
    /// known, so an approval can be judged by what really runs.
    Launch { app: AppSpec, runs: String },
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
    /// A window's app user model id, when it has one.
    fn app_id(&self, window: &WindowInfo) -> Option<String>;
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

/// The longest window title a list shows before it is cut.
pub const LISTED_CHARS: usize = 60;

/// A window title on one line, with `'` for `"`.
fn flat(title: &str) -> String {
    let flat: String = title
        .chars()
        .map(|c| match c {
            '"' => '\'',
            c if c.is_control() || c == '|' => ' ',
            c => c,
        })
        .collect();
    flat.trim().to_owned()
}

/// A window title as a list for the planner shows it: on one line, with `'` for `"`,
/// and cut after [`LISTED_CHARS`] characters with `…`. [`running`] matches this form.
pub fn listed(title: &str) -> String {
    let flat = flat(title);
    match flat.char_indices().nth(LISTED_CHARS) {
        Some((end, _)) => format!("{}…", &flat[..end]),
        None => flat,
    }
}

/// Whether `name` is `shown`, a window title or selector a list showed, as the switch
/// resolver compares them: ignoring case, spacing, quotes and a cut.
pub fn is_shown(name: &str, shown: &str) -> bool {
    let name = key(&flat(name));
    !name.is_empty()
        && [flat(shown), listed(shown)]
            .iter()
            .any(|form| key(form) == name || key(form.trim_end_matches('…')) == name)
}

/// Whether `name` repeats `caption`, a window title or selector the planner was shown:
/// [`is_shown`], or the start of it, or any part of it after a leading "…", with or
/// without a leading "the". Each of `name` and `caption` is compared as written and as
/// [`target`] reads it.
pub fn quotes_caption(name: &str, caption: &str) -> bool {
    let quotes = |name: &str, caption: &str| {
        let name = key(&flat(name));
        let name = name.trim_end_matches('…').trim_end();
        let caption_key = key(&flat(caption));
        let part = match name.strip_prefix('…').map(str::trim_start) {
            Some(inner) => !inner.is_empty() && caption_key.contains(inner),
            None => !name.is_empty() && caption_key.starts_with(name),
        };
        is_shown(name, caption) || part
    };
    [name, operand(name)].into_iter().any(|name| {
        [caption, operand(caption)].into_iter().any(|caption| {
            quotes(name, caption) || without_the(name).is_some_and(|rest| quotes(rest, caption))
        })
    })
}

/// Open windows, front first, as a list for the planner names them: each by a selector
/// [`running`] brings back that same window. That is [`listed`] where it does; otherwise
/// the whole title with the window's id, as `Untitled - Notepad #1234`.
pub fn selectors(windows: &[WindowInfo]) -> Vec<String> {
    windows
        .iter()
        .map(|window| {
            let shown = listed(&window.title);
            match running(&shown, windows) {
                Ok(found) if found.window == window.window => shown,
                _ => format!("{} #{}", flat(&window.title), window.window.handle),
            }
        })
        .collect()
}

/// The window a [`selectors`] id names: its title, then ` #` and its id.
fn by_id(name: &str, windows: &[WindowInfo]) -> Option<WindowInfo> {
    let (title, id) = name.trim().rsplit_once(" #")?;
    let id = id.parse::<usize>().ok()?;
    windows
        .iter()
        .find(|window| window.window.handle == id && flat(&window.title) == title)
        .cloned()
}

/// The app name a title ends with (`Budget.xlsx - Excel`), without a decoration such
/// as ` (Unlicensed Product)` or ` [Compatibility Mode]`.
fn app_suffix(title: &str) -> &str {
    let suffix = [" - ", " — ", " – "]
        .iter()
        .filter_map(|separator| title.rsplit_once(separator))
        .map(|(_, suffix)| suffix)
        .min_by_key(|suffix| suffix.len())
        .unwrap_or_default()
        .trim();
    match suffix.rfind(" (").or_else(|| suffix.rfind(" [")) {
        Some(at) if suffix.ends_with([')', ']']) => suffix[..at].trim(),
        _ => suffix,
    }
}

/// Whether `window` is the one `name` names: its whole title as it is or as a list
/// shows it, the app name its title ends with, or its program (`winword`).
fn names_window(name: &str, window: &WindowInfo) -> bool {
    let wanted = key(name);
    let shown = listed(&window.title);
    !wanted.is_empty()
        && (key(&window.title) == wanted
            || key(&flat(&window.title)) == wanted
            || key(&shown) == wanted
            || key(shown.trim_end_matches('…')) == key(name.trim_end_matches('…'))
            || key(app_suffix(&window.title)) == wanted
            || process_stem(&window.process) == wanted)
}

/// `name` without a leading "the", to try when the whole name matches nothing.
fn without_the(name: &str) -> Option<&str> {
    name.get(..4)
        .filter(|start| start.eq_ignore_ascii_case("the "))
        .map(|_| name[4..].trim())
        .filter(|rest| !rest.is_empty())
}

/// At most one main window, or the several that `found` leaves, front first.
fn one(found: Vec<WindowInfo>) -> Result<WindowInfo, DesktopError> {
    match found.len() {
        0 => Err(DesktopError::NoMatch),
        1 => Ok(found.into_iter().next().expect("one match")),
        _ => Err(DesktopError::Ambiguous(found)),
    }
}

/// The one open main window `name` names. Several are refused as ambiguous, front
/// first; dialogs are left out, since switching to their window brings them along.
/// A leading "the" is dropped only when the whole name matches nothing. A selector
/// with a window's id (see [`selectors`]) names that window alone.
pub fn running(name: &str, windows: &[WindowInfo]) -> Result<WindowInfo, DesktopError> {
    if let Some(window) = by_id(name, windows) {
        return Ok(window);
    }
    let found = |name: &str| {
        one(windows
            .iter()
            .filter(|window| window.owner.is_none() && names_window(name, window))
            .cloned()
            .collect())
    };
    match (found(name), without_the(name)) {
        (Err(DesktopError::NoMatch), Some(rest)) => found(rest),
        (result, _) => result,
    }
}

/// How the window a saved shell target opens is told apart: a Start menu entry by the
/// program it starts or its app id, and a folder or file by its name.
pub fn shell_window(target: &str) -> ShellWindow {
    if let Some(id) = target
        .get(..17)
        .filter(|start| start.eq_ignore_ascii_case(r"shell:AppsFolder\"))
        .map(|_| &target[17..])
    {
        return InstalledApp {
            name: String::new(),
            id: id.to_owned(),
            target: None,
        }
        .window();
    }
    match self::target(target) {
        Target::Path(path) => ShellWindow::Named(file_name(&path).to_owned()),
        _ => ShellWindow::Unknown,
    }
}

fn shell(target: impl Into<String>, window: ShellWindow) -> Opening {
    let target = target.into();
    Opening::Launch {
        runs: target.clone(),
        app: AppSpec::Shell { target, window },
    }
}

/// Resolve what `text` asks to open, in order: links, mail drafts, known folders and
/// paths, then an app's open window, its Start menu entry, and App Paths and `PATH`.
/// An app whose program already has a window switches to it rather than starting
/// another copy.
pub fn resolve(text: &str, places: &impl Places) -> Result<Opening, DesktopError> {
    match target(text) {
        Target::Invalid => Err(DesktopError::InvalidApp),
        Target::Web(link) | Target::Mail(link) => Ok(shell(link, ShellWindow::Unknown)),
        Target::Folder(folder) => places
            .known_folder(folder)
            .map(|path| {
                shell(
                    path.to_string_lossy(),
                    ShellWindow::Named(format!("{folder:?}")),
                )
            })
            .ok_or(DesktopError::AppNotFound),
        Target::Path(path) if places.exists(&path) => {
            let name = file_name(&path).to_owned();
            Ok(shell(path, ShellWindow::Named(name)))
        }
        Target::Path(_) => Err(DesktopError::AppNotFound),
        Target::App(name) => match (app(name, places), without_the(name)) {
            (Err(DesktopError::NoMatch | DesktopError::AppNotFound), Some(rest)) => {
                app(rest, places)
            }
            (result, _) => result,
        },
    }
}

fn app(name: &str, places: &impl Places) -> Result<Opening, DesktopError> {
    let windows = places.windows()?;
    if let Some(window) = by_id(name, &windows) {
        return Ok(Opening::Switch(window));
    }
    let found = |name: &str| {
        windows
            .iter()
            .filter(|window| window.owner.is_none() && names_window(name, window))
            .cloned()
            .collect::<Vec<_>>()
    };
    match one(found(name)) {
        Ok(window) => return Ok(Opening::Switch(window)),
        Err(DesktopError::NoMatch) => {}
        Err(error) => return Err(error),
    }
    let launch = installed_or_program(name, places)?;
    let Opening::Launch { app, .. } = &launch else {
        return Ok(launch);
    };
    let identity = match app {
        AppSpec::Path(program) => ShellWindow::Program(process_stem(&program.to_string_lossy())),
        AppSpec::Shell { window, .. } => window.clone(),
        AppSpec::Name(name) => ShellWindow::Program(process_stem(name)),
    };
    let app_id = |window: &WindowInfo| places.app_id(window);
    match one(windows
        .iter()
        .filter(|window| window.owner.is_none() && identity.shows(window, &app_id))
        .cloned()
        .collect())
    {
        Ok(window) => Ok(Opening::Switch(window)),
        Err(DesktopError::NoMatch) => Ok(launch),
        Err(error) => Err(error),
    }
}

/// Whether `name` is a known app: a window already open, or a Start menu entry. A
/// program found only through App Paths or `PATH`, a known folder, or a path is not
/// one, so a control in the window named `name` still wins over it.
pub fn known_app(name: &str, places: &impl Places) -> bool {
    let windows = places.windows().unwrap_or_default();
    if !matches!(running(name, &windows), Err(DesktopError::NoMatch)) {
        return true;
    }
    let installed = |name: &str| {
        let wanted = key(name);
        !wanted.is_empty()
            && places
                .installed()
                .iter()
                .any(|app| key(&app.name) == wanted)
    };
    installed(name) || without_the(name).is_some_and(installed)
}

/// Whether "open `name`" takes the app path before the window's grammar, which
/// clicks a control named `name`: unless `controls` has one named exactly `name`
/// and `name` is no known app (see [`known_app`]).
pub fn opens_app_first(name: &str, controls: &[String], places: &impl Places) -> bool {
    !controls
        .iter()
        .any(|control| control.trim().eq_ignore_ascii_case(name.trim()))
        || known_app(name, places)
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
            .map(|program| Opening::Launch {
                runs: program.to_string_lossy().into_owned(),
                app: AppSpec::Path(program),
            })
            .map_err(|_| DesktopError::AppNotFound),
        [app] => Ok(app.opening()),
        _ => Err(DesktopError::AmbiguousApp(found)),
    }
}

/// The choices an ambiguous name leaves, each named for the user with what picking it
/// opens: the windows it names, or the Start menu apps that share it.
pub fn choices(error: &DesktopError) -> Option<Vec<(String, Opening)>> {
    match error {
        DesktopError::Ambiguous(windows) => Some(
            windows
                .iter()
                .map(|window| (window.title.clone(), Opening::Switch(window.clone())))
                .collect(),
        ),
        DesktopError::AmbiguousApp(apps) => Some(
            apps.iter()
                .map(|app| (app.label(), app.opening()))
                .collect(),
        ),
        _ => None,
    }
}

/// The question that asks which of `labels` to open.
pub fn which_one(labels: &[String]) -> String {
    let listed = labels
        .iter()
        .enumerate()
        .map(|(index, label)| format!("{}. \"{label}\"", index + 1))
        .collect::<Vec<_>>();
    format!("Which one? {}", listed.join(", "))
}

/// The choice an answer picks among `labels`: its number ("2", "second") or words
/// that only one label is or holds. The whole answer is tried first, then without a
/// leading "the" or a trailing "one" when it names none. `None` when it picks none or
/// several.
pub fn pick(answer: &str, labels: &[String]) -> Option<usize> {
    let whole = key(answer.trim().trim_end_matches(['.', '!']));
    let short = whole
        .strip_prefix("the ")
        .unwrap_or(&whole)
        .trim_end_matches(" one");
    const ORDINALS: [&str; 9] = [
        "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth",
    ];
    let numbered = short
        .parse::<usize>()
        .ok()
        .or_else(|| {
            ORDINALS
                .iter()
                .position(|word| *word == short)
                .map(|at| at + 1)
        })
        .and_then(|number| number.checked_sub(1))
        .filter(|&index| index < labels.len());
    if numbered.is_some() {
        return numbered;
    }
    for words in [whole.as_str(), short] {
        if words.is_empty() {
            continue;
        }
        let matching = |test: &dyn Fn(&str) -> bool| {
            (0..labels.len())
                .filter(|&index| test(&key(&labels[index])))
                .collect::<Vec<_>>()
        };
        let exact = matching(&|label| label == words);
        let holding = matching(&|label| label.contains(words));
        match (exact.as_slice(), holding.as_slice()) {
            ([index], _) | ([], [index]) => return Some(*index),
            ([], []) => continue,
            _ => return None,
        }
    }
    None
}

/// `text` as the activity log may hold it: a mail draft's recipients and words, and a
/// link's query and fragment, are hidden.
pub fn for_log(text: &str) -> String {
    match private_part(text) {
        Some((at, hidden)) => format!("{}{hidden}", &text[..at]),
        None => text.to_owned(),
    }
}

/// What [`for_log`] writes in place of a mail draft's recipients and words.
pub const DRAFT_HIDDEN: &str = "[draft hidden]";
/// What [`for_log`] writes in place of a link's query and fragment.
pub const QUERY_HIDDEN: &str = "[query hidden]";

/// Where the part of `text` that [`for_log`] hides starts, and what it writes instead: a
/// mail draft's recipients and words after "mailto:", or a link's query and fragment
/// after its "?" or "#", whichever comes first.
pub fn private_part(text: &str) -> Option<(usize, &'static str)> {
    let lower = text.to_ascii_lowercase();
    let draft = lower
        .find("mailto:")
        .map(|at| (at + "mailto:".len(), DRAFT_HIDDEN));
    let query = text
        .find(['?', '#'])
        .filter(|_| lower.contains("://"))
        .map(|at| (at + 1, QUERY_HIDDEN));
    draft.into_iter().chain(query).min_by_key(|(at, _)| *at)
}

/// What to tell the user when opening or switching to `text` was refused.
pub fn refusal(text: &str, error: &DesktopError) -> String {
    let name = text.trim().trim_matches('"').trim();
    if let Some(choices) = choices(error) {
        let labels = choices
            .into_iter()
            .map(|(label, _)| label)
            .collect::<Vec<_>>();
        return format!("{} Nothing was opened.", which_one(&labels));
    }
    match error {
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
