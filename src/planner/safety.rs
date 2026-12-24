use super::{
    action::{ActId, Action, ControlId, Op, Pointer, StepId},
    boundary::{Control, Snapshot},
};
use crate::{
    actions::{
        desktop::{Chord, ChordError},
        open::{self, Opening, Target},
    },
    commands::{asks_to_save, drop_impact, named_impact, names_only_format, names_only_no},
    safety::contract::Impact as ProductImpact,
};

/// Impact classes assigned by trusted code from the action and the screen,
/// never from the model's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Impact {
    Routine,
    Send,
    Delete,
    Pay,
    Install,
    Permissions,
    /// Moves something somewhere else, such as a file dragged into another folder.
    Move,
    /// The target could not be identified, so the action cannot be judged.
    Unknown,
    /// Typing text that is not in the user's words, which the model made up.
    Unrequested,
}

impl Impact {
    pub fn needs_approval(self) -> bool {
        self != Impact::Routine
    }

    pub fn reason(self) -> &'static str {
        match self {
            Impact::Routine => "The model asked to check with you first.",
            Impact::Send => "This may send something.",
            Impact::Delete => "This may delete something.",
            Impact::Pay => "This may spend money.",
            Impact::Install => "This may install or remove software.",
            Impact::Permissions => "This may change permissions or system settings.",
            Impact::Move => "This may move something, such as a file into another folder.",
            Impact::Unknown => "Howl cannot tell what this control does.",
            Impact::Unrequested => "You did not give this text; the model chose it.",
        }
    }

    /// [`Impact::reason`] for an action Howl already did for the same request.
    pub fn repeat_reason(self) -> &'static str {
        macro_rules! again {
            ($risk:literal) => {
                concat!($risk, " ", again!())
            };
            () => {
                "Howl already did this for your request and cannot tell what came of it."
            };
        }
        match self {
            Impact::Routine => again!(),
            Impact::Send => again!("This may send something."),
            Impact::Delete => again!("This may delete something."),
            Impact::Pay => again!("This may spend money."),
            Impact::Install => again!("This may install or remove software."),
            Impact::Permissions => again!("This may change permissions or system settings."),
            Impact::Move => again!("This may move something, such as a file into another folder."),
            Impact::Unknown => again!("Howl cannot tell what this control does."),
            Impact::Unrequested => again!("You did not give this text; the model chose it."),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub act: ActId,
    pub step: StepId,
    pub impact: Impact,
    /// The control the action acts on, if any.
    pub control: Option<ControlId>,
    /// Built by Howl from the action and the controls table.
    pub description: String,
    /// The model's own question, shown as a note. Untrusted.
    pub model_note: Option<String>,
    /// Whether Howl already did this for the same request, with nothing to show what came
    /// of it.
    pub repeats: bool,
    /// Whether it would save somewhere other than where the user asked, or type that place
    /// as text.
    pub misplaced: bool,
    /// Whether it would close every window, when it closes what the user did not ask to close.
    pub closes: Option<bool>,
    /// The action asked about, so a record of the answer can leave out text it types.
    pub op: Op,
}

impl ApprovalRequest {
    pub fn reason(&self) -> &'static str {
        if self.misplaced && matches!(self.impact, Impact::Routine | Impact::Unrequested) {
            return MISPLACED;
        }
        if let Some(all) = self.closes
            && !self.repeats
            && self.impact == Impact::Routine
        {
            return if all {
                UNASKED_CLOSE_ALL
            } else {
                UNASKED_CLOSE
            };
        }
        match self.repeats {
            true => self.impact.repeat_reason(),
            false => self.impact.reason(),
        }
    }
}

/// The reason a misplaced destination asks for, unless the action risks something graver.
const MISPLACED: &str = "This may not be where you asked to save: Howl expects the full path you gave, in the File name box.";

/// The reason closing a window nobody asked to close asks for.
const UNASKED_CLOSE: &str = "This closes the window, which you did not clearly ask for.";
const UNASKED_CLOSE_ALL: &str = "This closes every window, which is more than closing this one.";

const INSTALL: &[&str] = &[
    "install",
    "installer",
    "uninstall",
    "setup",
    "update now",
    "install updates",
    "run anyway",
    "keep anyway",
];
const PERMISSIONS: &[&str] = &[
    "allow",
    "grant",
    "permission",
    "permissions",
    "administrator",
    "admin",
    "unblock",
    "trust",
    "elevate",
    "make public",
];
/// Words that make a switch or checkbox a permission setting.
const PERMISSION_SWITCHES: &[&str] = &["access", "microphone", "camera", "location", "contacts"];
const SWITCH_ROLES: &[&str] = &["checkbox", "togglebutton", "switch"];
/// Button names that only confirm whatever the window asks about.
const GENERIC: &[&str] = &[
    "ok",
    "okay",
    "yes",
    "yes to all",
    "continue",
    "continue anyway",
    "confirm",
    "proceed",
    "apply",
    "finish",
    "done",
    "agree",
    "i agree",
    "go",
];
/// Parts of an app name that start an installer.
const INSTALLERS: &[&str] = &["setup", "install", "msiexec", "winget", "choco"];
/// Apps that can change anything on the PC.
const SHELLS: &[&str] = &[
    "cmd",
    "pwsh",
    "powershell",
    "wt",
    "terminal",
    "windowsterminal",
    "conhost",
    "openconsole",
    "bash",
    "wsl",
    "regedit",
    "registry editor",
    "command prompt",
    "gpedit",
    "mmc",
];
const PAY: &[&str] = &[
    "pay",
    "buy",
    "purchase",
    "checkout",
    "check out",
    "place order",
    "order now",
    "donate",
    "subscribe",
    "transfer",
    "add card",
];
const DELETE: &[&str] = &[
    "delete",
    "remove",
    "erase",
    "discard",
    "trash",
    "wipe",
    "permanently",
    "empty recycle bin",
    "clear all",
    "clear history",
];
const SEND: &[&str] = &[
    "send", "submit", "post", "publish", "reply", "forward", "share", "upload", "tweet",
];

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn mentions(words: &[String], phrases: &[&str]) -> bool {
    phrases.iter().any(|phrase| {
        let phrase: Vec<&str> = phrase.split(' ').collect();
        words
            .windows(phrase.len())
            .any(|window| window.iter().zip(&phrase).all(|(a, b)| a == b))
    })
}

/// The product's own trusted classifier (`commands::named_impact`), so the
/// planner is never less strict than the rest of the product.
fn by_product_words(text: &str) -> Impact {
    by_product(named_impact(text))
}

fn by_product(impact: ProductImpact) -> Impact {
    match impact {
        ProductImpact::Routine => Impact::Routine,
        ProductImpact::Send => Impact::Send,
        ProductImpact::Delete => Impact::Delete,
        ProductImpact::Pay => Impact::Pay,
        ProductImpact::Install => Impact::Install,
        ProductImpact::Move => Impact::Move,
        ProductImpact::Permissions | ProductImpact::AdminOrUac => Impact::Permissions,
        ProductImpact::Unknown => Impact::Unknown,
    }
}

fn by_words(text: &str) -> Impact {
    first_sensitive([by_own_words(text), by_product_words(text)])
}

/// What a window title names, as for a generic button in it. A dialog titled
/// just "Format" is about formatting a disk, not the Format menu.
fn by_window(window: &str) -> Impact {
    if names_only_format(window) {
        Impact::Delete
    } else {
        by_words(window)
    }
}

/// The risk word lists, most serious first.
const RISK_WORDS: [(&[&str], Impact); 5] = [
    (INSTALL, Impact::Install),
    (PERMISSIONS, Impact::Permissions),
    (PAY, Impact::Pay),
    (DELETE, Impact::Delete),
    (SEND, Impact::Send),
];

fn by_own_words(text: &str) -> Impact {
    let words = words(text);
    RISK_WORDS
        .into_iter()
        .find(|(phrases, _)| mentions(&words, phrases))
        .map_or(Impact::Routine, |(_, impact)| impact)
}

/// Every risk `text` names, not just the most serious, as one label read at a point,
/// such as OCR's lines around it, can name several: by the risk word lists over the
/// whole text, and by the product's classifier on each line.
fn every_named_risk(text: &str) -> Vec<Impact> {
    let words = words(text);
    RISK_WORDS
        .into_iter()
        .filter(|(phrases, _)| mentions(&words, phrases))
        .map(|(_, impact)| impact)
        .chain(text.lines().map(by_product_words))
        .collect()
}

/// Whether a drop onto `name` deletes what is dropped, as onto a recycle bin or trash.
pub fn drops_into_bin(name: &str) -> bool {
    by_product(drop_impact(name)) == Impact::Delete
}

/// Keys whose effect does not depend on the control they reach.
fn by_keys(keys: &str) -> Impact {
    match keys.rsplit('+').next() {
        Some("enter") => Impact::Send,
        Some("delete") => Impact::Delete,
        _ if keys == "alt+s" => Impact::Send,
        _ if keys == "ctrl+d" => Impact::Delete,
        _ => Impact::Routine,
    }
}

/// Keys that only move the focus, the caret or the selection.
const NAVIGATION: &[&str] = &[
    "tab", "up", "down", "left", "right", "home", "end", "pageup", "pagedown", "esc",
];
/// Shortcuts with the same effect wherever the focus is.
const SHORTCUTS: &[&str] = &[
    "ctrl+a", "ctrl+c", "ctrl+x", "ctrl+v", "ctrl+z", "ctrl+y", "ctrl+s",
];
const TEXT_ROLES: &[&str] = &["edit", "document"];

/// A key press reaches `target`: the control the model named, else the
/// focused control. A key that can activate or commit something asks when
/// that control is unknown, and access-key and Windows chords always ask,
/// because they can reach controls other than the focused one.
fn press_impact(keys: &str, target: Option<&Control>, screen: &Snapshot) -> Impact {
    let by_keys = by_keys(keys);
    if by_keys.needs_approval() {
        return by_keys;
    }
    let parts: Vec<&str> = keys.split('+').collect();
    let (key, modifiers) = parts.split_last().expect("validated keys are not empty");
    let plain_modifiers = modifiers.iter().all(|m| matches!(*m, "shift" | "ctrl"));
    if (NAVIGATION.contains(key) && plain_modifiers)
        || SHORTCUTS.contains(&keys)
        || matches!(*key, "shift" | "ctrl")
    {
        return Impact::Routine;
    }
    if !plain_modifiers || matches!(*key, "alt" | "win") {
        return Impact::Unknown;
    }
    // A function key can open a menu or run a command, and a letter or digit
    // outside a text field can be the access key of another control in a
    // dialog or an open menu, so the planner cannot tell what they reach.
    let function =
        key.len() > 1 && key.starts_with('f') && key[1..].bytes().all(|b| b.is_ascii_digit());
    let character = key.len() == 1 && !modifiers.contains(&"ctrl");
    if function {
        return Impact::Unknown;
    }
    match target {
        Some(row) if character && !TEXT_ROLES.contains(&row.role.to_lowercase().as_str()) => {
            Impact::Unknown
        }
        None => Impact::Unknown,
        Some(row) if TEXT_ROLES.contains(&row.role.to_lowercase().as_str()) => Impact::Routine,
        Some(row) => activation(row, screen),
    }
}

/// Activating `row`: its own name decides; a permission switch asks; a
/// generic button such as OK or Yes takes the impact of what its window is
/// about, such as "Delete File" or "Confirm purchase"; and No in a prompt that
/// asks to save changes leaves the unsaved work behind.
fn activation(row: &Control, screen: &Snapshot) -> Impact {
    let window = screen.window.as_str();
    if row.role.eq_ignore_ascii_case("button") && names_only_format(&row.name) {
        return Impact::Delete;
    }
    let name = by_words(&row.name);
    if name.needs_approval() {
        return name;
    }
    if SWITCH_ROLES.contains(&row.role.to_lowercase().as_str()) {
        let switch = switch_impact(&row.name);
        if switch.needs_approval() {
            return switch;
        }
    }
    if GENERIC.contains(&words(&row.name).join(" ").as_str()) {
        return by_window(window);
    }
    if names_only_no(&row.name) && asks_to_save_around(row, screen) {
        return Impact::Delete;
    }
    Impact::Routine
}

/// The window's title or any text row other than `row` asks to save changes.
fn asks_to_save_around(row: &Control, screen: &Snapshot) -> bool {
    std::iter::once(screen.window.as_str())
        .chain(
            screen
                .controls
                .iter()
                .filter(|text| {
                    text.id != row.id
                        && matches!(text.role.to_lowercase().as_str(), "other" | "edit")
                })
                .map(|text| text.name.as_str()),
        )
        .any(asks_to_save)
}

fn switch_impact(name: &str) -> Impact {
    match mentions(&words(name), PERMISSION_SWITCHES) {
        true => Impact::Permissions,
        false => Impact::Routine,
    }
}

/// Ordinary apps a model may open without asking, by their compact name.
/// Anything else, such as `logoff`, `shutdown` or `tsdiscon` from System32,
/// asks first.
const ORDINARY_APPS: &[&str] = &[
    "notepad",
    "calc",
    "calculator",
    "mspaint",
    "paint",
    "wordpad",
    "write",
    "explorer",
    "fileexplorer",
    "chrome",
    "googlechrome",
    "msedge",
    "edge",
    "microsoftedge",
    "firefox",
    "brave",
    "winword",
    "word",
    "excel",
    "powerpnt",
    "powerpoint",
    "onenote",
    "outlook",
    "snippingtool",
];

fn app_impact(app: &str) -> Impact {
    let compact: String = app
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    if INSTALLERS.iter().any(|part| compact.contains(part)) {
        return Impact::Install;
    }
    if mentions(&words(app), SHELLS) {
        return Impact::Permissions;
    }
    let named = by_words(app);
    if named.needs_approval() {
        return named;
    }
    let stem = compact.strip_suffix("exe").unwrap_or(&compact);
    if ORDINARY_APPS.contains(&stem) {
        Impact::Routine
    } else {
        Impact::Unknown
    }
}

/// File types that open as a document, a picture or a recording.
const DOCUMENTS: &[&str] = &[
    "txt", "md", "csv", "rtf", "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods",
    "odp", "png", "jpg", "jpeg", "gif", "bmp", "webp", "mp3", "wav", "mp4", "mov",
];
/// File types that install or remove software.
const PACKAGES: &[&str] = &[
    "msi",
    "msix",
    "msixbundle",
    "appx",
    "appxbundle",
    "appinstaller",
];
/// File types that run commands, change settings or point anywhere.
const SCRIPTS: &[&str] = &[
    "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "scr", "com",
    "pif", "reg", "cpl", "msc", "lnk", "url", "jar",
];

/// Opening a file, or a link to one, by what its type does. A program or a type not
/// listed asks, as an unknown app does.
fn file_impact(file: &str) -> Impact {
    let name = file.rsplit(['\\', '/']).next().unwrap_or_default();
    let named = app_impact(name);
    if matches!(named, Impact::Install | Impact::Permissions) {
        return named;
    }
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_lowercase())
        .unwrap_or_default();
    let is = |types: &[&str]| types.contains(&extension.as_str());
    if is(PACKAGES) {
        Impact::Install
    } else if is(SCRIPTS) {
        Impact::Permissions
    } else if is(DOCUMENTS) {
        Impact::Routine
    } else {
        Impact::Unknown
    }
}

/// Opening `text` as [`open::resolve`] reads it: a known folder or a mail draft is
/// routine, a path asks by the type of file it opens, a link to a program, package or
/// script asks as that file would, and an app asks by its name.
pub fn open_impact(text: &str) -> Impact {
    match open::target(text) {
        Target::Folder(_) | Target::Mail(_) => Impact::Routine,
        Target::Web(link) => match link.split(['?', '#']).next().unwrap_or_default() {
            path if path.trim_end_matches('/').matches('/').count() <= 2 => Impact::Routine,
            path if path.to_lowercase().ends_with(".exe") => Impact::Install,
            path => match file_impact(path) {
                Impact::Unknown => Impact::Routine,
                impact => impact,
            },
        },
        Target::Path(path) => file_impact(&path),
        Target::App(name) => app_impact(name),
        Target::Invalid => Impact::Unknown,
    }
}

/// Opening `name` as it resolved, judged by what really starts: an app opens without a
/// question only when what it starts is known to be ordinary, so an installer, script,
/// terminal or unfamiliar program behind a friendly Start menu name asks. A program is
/// ordinary only when `protected` confirms, from the PC itself, that no user could have
/// put it there (see [`crate::actions::NativeDesktop::protected`]). The name can
/// only add a question. A link, draft, folder or path starts what it names. Switching
/// to an open window launches nothing, so it does not ask.
pub fn launch_impact(name: &str, opening: &Opening, protected: &dyn Fn(&str) -> bool) -> Impact {
    let Opening::Launch { runs, .. } = opening else {
        return Impact::Routine;
    };
    if !matches!(open::target(name), Target::App(_)) {
        return open_impact(name);
    }
    let started = match open::target(runs) {
        Target::Web(_) | Target::Mail(_) | Target::Folder(_) => open_impact(runs),
        Target::App(id) if id.contains('!') => packaged_impact(id),
        _ => match file_impact(runs) {
            Impact::Unknown if runs.to_lowercase().ends_with(".exe") && protected(runs) => {
                app_impact(runs.rsplit(['\\', '/']).next().unwrap_or_default())
            }
            impact => impact,
        },
    };
    match started.needs_approval() {
        true => started,
        false => first_sensitive([started, open_impact(name)]),
    }
}

/// Packaged apps that open without a question, by their whole app user model id:
/// Microsoft's own, published under its `8wekyb3d8bbwe` publisher id.
const KNOWN_PACKAGED_APPS: &[&str] = &[
    "microsoft.windowscalculator_8wekyb3d8bbwe!app",
    "microsoft.paint_8wekyb3d8bbwe!app",
    "microsoft.windowsnotepad_8wekyb3d8bbwe!app",
    "microsoft.screensketch_8wekyb3d8bbwe!app",
    "microsoft.windows.photos_8wekyb3d8bbwe!app",
];

/// A packaged app by its app user model id (`Microsoft.WindowsCalculator_8wekyb3d8bbwe!App`):
/// a package or entry named as an installer or shell asks as one; otherwise only a
/// known Microsoft app is routine, and any other asks as unknown.
fn packaged_impact(id: &str) -> Impact {
    let (package, entry) = id.split_once('!').unwrap_or((id, ""));
    let package = package.split('_').next().unwrap_or_default();
    let named = first_sensitive([app_impact(package), app_impact(entry)]);
    if matches!(named, Impact::Install | Impact::Permissions) {
        return named;
    }
    match KNOWN_PACKAGED_APPS.contains(&id.to_lowercase().as_str()) {
        true => Impact::Routine,
        false => Impact::Unknown,
    }
}

fn first_sensitive(impacts: impl IntoIterator<Item = Impact>) -> Impact {
    impacts
        .into_iter()
        .find(|impact| impact.needs_approval())
        .unwrap_or(Impact::Routine)
}

/// The row of the control an action reaches: the one it names, or for a key
/// press without a control, the focused one.
pub fn target<'a>(action: &Action, snapshot: &'a Snapshot) -> Option<&'a Control> {
    match (&action.op, action.op.control()) {
        (_, Some(id)) => snapshot.control(id),
        (Op::Press { .. }, None) => snapshot.focused(),
        _ => None,
    }
}

/// Classify an action against the control it reaches in `snapshot` and the
/// window it is in.
pub fn classify(action: &Action, snapshot: &Snapshot) -> Impact {
    let target = target(action, snapshot);
    if action.op.control().is_some() && target.is_none() {
        return Impact::Unknown;
    }
    let window = snapshot.window.as_str();
    match &action.op {
        Op::Click { .. } | Op::Double { .. } => {
            target.map_or(Impact::Routine, |row| activation(row, snapshot))
        }
        Op::Focus { .. } | Op::Wait { .. } => Impact::Routine,
        // A toggle or a choice can end in a real click on the control, so each
        // gets every rule a click gets, and any control it flips counts as a switch.
        Op::Toggle { .. } => first_sensitive([
            target.map_or(Impact::Routine, |row| activation(row, snapshot)),
            target.map_or(Impact::Routine, |row| switch_impact(&row.name)),
        ]),
        Op::Select { option, .. } => first_sensitive([
            target.map_or(Impact::Routine, |row| activation(row, snapshot)),
            target.map_or(Impact::Routine, |row| switch_impact(&row.name)),
            by_words(option),
            switch_impact(option),
            if GENERIC.contains(&words(option).join(" ").as_str()) {
                by_window(window)
            } else {
                Impact::Routine
            },
        ]),
        Op::Type { text, .. } if text.contains(['\n', '\r']) => Impact::Send,
        Op::Type { .. } | Op::Scroll { .. } => Impact::Routine,
        Op::Press { keys, .. } => press_impact(keys, target, snapshot),
        Op::Open { app } => open_impact(app),
        Op::Switch { .. } => Impact::Routine,
        Op::Drag { onto, .. } => drag_impact(target, snapshot.control(*onto), snapshot),
        Op::Point { pointer, what, .. } => point_impacts(*pointer, what, &[], &[], false, snapshot)
            .first()
            .copied()
            .unwrap_or(Impact::Routine),
        Op::Inspect { .. } | Op::Copy { .. } => Impact::Routine,
    }
}

/// Every question a point action asks, each once: a point action that can activate
/// something (a click, a double click, or a drag, which presses and releases) gets
/// every rule a click on a control gets, by the model's own name for what is there,
/// which can only add a question, and by each control Howl itself finds at the points,
/// as in `hits`. A drop onto a recycle bin or trash, as Howl reads the destination in
/// `onto`, deletes what is dropped,
/// and any other drag between two distinct elements, `between`, moves something, so
/// it asks as a move whatever else asks. Hovering and scrolling activate nothing.
pub fn point_impacts(
    pointer: Pointer,
    what: &str,
    hits: &[Control],
    onto: &[Control],
    between: bool,
    screen: &Snapshot,
) -> Vec<Impact> {
    if matches!(pointer, Pointer::Hover | Pointer::Scroll(_)) {
        return Vec::new();
    }
    let mut impacts = Vec::new();
    let mut add = |impact: Impact| {
        if impact.needs_approval() && !impacts.contains(&impact) {
            impacts.push(impact);
        }
    };
    for row in hits {
        add(activation(row, screen));
        every_named_risk(&row.name).into_iter().for_each(&mut add);
    }
    let deletes = onto.iter().any(|onto| drops_into_bin(&onto.name));
    if deletes {
        add(Impact::Delete);
    } else if between {
        add(Impact::Move);
    }
    add(activation(&named(what), screen));
    every_named_risk(what).into_iter().for_each(add);
    impacts
}

/// The name, of the model's label for what is at a point and the controls Howl finds
/// there, that names an administrator action, which Howl never runs, by point or by id.
pub fn point_blocked<'a>(what: &'a str, hits: &'a [Control]) -> Option<&'a str> {
    std::iter::once(what)
        .chain(hits.iter().map(|row| row.name.as_str()))
        .find(|name| named_impact(name) == ProductImpact::AdminOrUac)
}

fn named(name: &str) -> Control {
    Control {
        id: 0,
        role: "other".into(),
        name: name.into(),
        value: String::new(),
        enabled: true,
    }
}

/// A drag is a click on each end, and a drop onto a recycle bin or trash deletes what
/// was dropped: that comes first whatever else the bin's name says, and the trusted
/// gesture runner still asks about the ends' own risks too. A drop moves what is
/// dragged, as a file into another folder, so a drag nothing else asks about asks as a
/// move.
fn drag_impact(source: Option<&Control>, onto: Option<&Control>, screen: &Snapshot) -> Impact {
    let (Some(source), Some(onto)) = (source, onto) else {
        return Impact::Unknown;
    };
    match first_sensitive([
        by_product(drop_impact(&onto.name)),
        activation(source, screen),
        activation(onto, screen),
    ]) {
        Impact::Routine => Impact::Move,
        impact => impact,
    }
}

/// `text` in quotes as [`describe`] writes it, cut after `max` characters.
pub fn quote(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    match flat.char_indices().nth(max) {
        Some((end, _)) => format!("\"{}…\"", &flat[..end]),
        None => format!("\"{flat}\""),
    }
}

/// A part of an action's description that is not Howl's own wording: it comes from
/// the model, the user or the app, so a caller can write each one its own way.
#[derive(Clone, Copy, Debug)]
pub enum Slot<'a> {
    /// Text to type.
    Text(&'a str),
    /// Keys to press.
    Keys(&'a str),
    /// The name of the control acted on, or of the focused control.
    Control(&'a Control),
    /// A list option to choose.
    Option(&'a str),
    /// An app to open.
    App(&'a str),
    /// The window's title.
    Window(&'a str),
    /// The model's name for what is at a point.
    Label(&'a str),
}

/// Describe an action from Howl's own data, for the approval prompt.
pub fn describe(action: &Action, snapshot: &Snapshot) -> String {
    describe_with(&action.op, snapshot, &|slot| match slot {
        Slot::Text(text) => quote(text, 80),
        Slot::Keys(keys) => keys.to_owned(),
        Slot::Control(row) => quote(&row.name, 60),
        Slot::Option(text) | Slot::App(text) | Slot::Window(text) | Slot::Label(text) => {
            quote(text, 60)
        }
    })
}

/// [`describe`]'s wording around each [`Slot`], written by `show`.
pub fn describe_with(op: &Op, snapshot: &Snapshot, show: &dyn Fn(Slot<'_>) -> String) -> String {
    let row = |row: &Control| format!("{} ({})", show(Slot::Control(row)), row.role);
    let control = |id| match snapshot.control(id) {
        Some(found) => row(found),
        None => format!("control {id}"),
    };
    let what = match op {
        Op::Click { control: id } => format!("Click {}", control(*id)),
        Op::Double { control: id } => format!("Double-click {}", control(*id)),
        Op::Focus { control: id } => format!("Focus {}", control(*id)),
        Op::Wait { ms } => return format!("Wait {ms} ms"),
        Op::Toggle { control: id, .. } => format!("Toggle {}", control(*id)),
        Op::Type { control: id, text } => {
            format!("Type {} into {}", show(Slot::Text(text)), control(*id))
        }
        Op::Select {
            control: id,
            option,
        } => format!("Choose {} in {}", show(Slot::Option(option)), control(*id)),
        Op::Press {
            control: Some(id),
            keys,
        } => format!("Press {} on {}", show(Slot::Keys(keys)), control(*id)),
        Op::Press {
            control: None,
            keys,
        } => match snapshot.focused() {
            Some(focused) => format!(
                "Press {} on the focused {}",
                show(Slot::Keys(keys)),
                row(focused)
            ),
            None => format!("Press {} where the focus is", show(Slot::Keys(keys))),
        },
        Op::Scroll { control: id, lines } => format!("Scroll {} by {lines} lines", control(*id)),
        Op::Open { app } => return format!("Open {}", show(Slot::App(app))),
        Op::Switch { window } => return format!("Switch to {}", show(Slot::Window(window))),
        Op::Drag { control: id, onto } => {
            format!("Drag {} onto {}", control(*id), control(*onto))
        }
        Op::Point { at, pointer, what } => {
            let what = show(Slot::Label(what));
            let (x, y) = (at.x, at.y);
            match pointer {
                Pointer::Click => format!("Click {what} at {x},{y}"),
                Pointer::Double => format!("Double-click {what} at {x},{y}"),
                Pointer::Hover => format!("Point at {what} at {x},{y}"),
                Pointer::Scroll(lines) => format!("Scroll {what} at {x},{y} by {lines} lines"),
                Pointer::Drag(to) => format!("Drag {what} from {x},{y} to {},{}", to.x, to.y),
            }
        }
        Op::Copy { .. } => return "Copy".to_owned(),
        Op::Inspect { area: None } => "Look at the whole window".to_owned(),
        Op::Inspect { area: Some(area) } => format!(
            "Look closer at {}x{} pixels from {},{}",
            area.width, area.height, area.x, area.y
        ),
    };
    format!("{what} in {}", show(Slot::Window(&snapshot.window)))
}

/// The approval to ask for before `action` plays, if any. Trusted
/// classification decides; the model's `confirm` can only add a request. Typing
/// text that none of the user's `instructions` contains, or that reads as a key,
/// also asks, and an action classified routine asks as `floor` when the floor is
/// not routine.
pub fn approval_for(
    action: &Action,
    snapshot: &Snapshot,
    instructions: &[String],
    floor: Impact,
) -> Option<ApprovalRequest> {
    let impact = match (classify(action, snapshot), &action.op) {
        // A point is judged by its model's label alone until Howl reads what is there,
        // and a label can only add a question: the floor's question comes first, and
        // the executor asks the label's and what it finds after.
        (_, Op::Point { .. }) if floor.needs_approval() => floor,
        (Impact::Routine, Op::Type { text, .. })
            if !given(text, instructions) || reads_as_keys(text) =>
        {
            Impact::Unrequested
        }
        (Impact::Routine, _) => floor,
        (impact, _) => impact,
    };
    (impact.needs_approval() || action.confirm.is_some()).then(|| request(action, snapshot, impact))
}

/// The question about `action`, of this `impact`.
pub fn request(action: &Action, snapshot: &Snapshot, impact: Impact) -> ApprovalRequest {
    ApprovalRequest {
        act: action.id,
        step: action.step,
        impact,
        control: action.op.control(),
        description: describe(action, snapshot),
        model_note: action.confirm.clone(),
        repeats: false,
        misplaced: false,
        closes: None,
        op: action.op.clone(),
    }
}

/// Whether `text` is the user's own words: blank, or, without the quotes and
/// brackets around it and with or without one trailing sentence mark, a whole run
/// of one instruction, ignoring case and runs of whitespace.
pub(super) fn given(text: &str, instructions: &[String]) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return true;
    }
    let text = match text.trim_matches(|c| QUOTES.contains(c)).trim() {
        "" => text,
        inner => inner,
    };
    let shorter = text
        .strip_suffix(|c| SENTENCE.contains(c))
        .filter(|rest| !rest.is_empty());
    let instructions: Vec<String> = instructions.iter().map(|line| loose(line)).collect();
    [Some(text), shorter].into_iter().flatten().any(|text| {
        let text = loose(text);
        instructions.iter().any(|line| whole_run(line, &text))
    })
}

/// Whether `text` appears word for word in one of the user's `instructions`, ignoring
/// case and spacing.
pub fn written(text: &str, instructions: &[String]) -> bool {
    let text = loose(text);
    !text.is_empty()
        && instructions
            .iter()
            .any(|line| whole_run(&loose(line), &text))
}

/// Whether typing `text` would send a key's name where the model meant the key: the
/// whole text reads as a key or chord in a common spelling, such as `Ctrl+A`,
/// `Ctrl - A`, `control a`, `^a`, `{ENTER}`, `Escape`, `Page Up` or `Win+R`. One character,
/// a modifier alone, and `+` before only digits are text.
pub fn reads_as_keys(text: &str) -> bool {
    let mut rest = text.trim();
    if rest.chars().count() < 2 {
        return false;
    }
    let mut spelled = String::new();
    while let Some(modifier) = match rest.chars().next() {
        Some('^') => Some("ctrl+"),
        Some('%') => Some("alt+"),
        Some('+') if !rest[1..].chars().all(|c| c.is_ascii_digit()) => Some("shift+"),
        _ => None,
    } {
        spelled.push_str(modifier);
        rest = &rest[1..];
    }
    let rest = rest
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(rest);
    spelled.push_str(rest);
    let words: Vec<&str> = spelled.split_whitespace().collect();
    [dashed(&spelled), dashed(&words.concat()), words.join("+")]
        .iter()
        .any(|keys| is_chord(keys))
}

/// Whether `keys` is a chord, counting one held with the Windows key, which a key
/// press refuses but which is still a key and not text.
fn is_chord(keys: &str) -> bool {
    match keys.parse::<Chord>() {
        Ok(_) | Err(ChordError::SystemWide) => true,
        Err(ChordError::WindowsKey) => {
            let others: Vec<&str> = keys
                .split('+')
                .filter(|key| {
                    !matches!(
                        key.trim().to_ascii_lowercase().as_str(),
                        "win" | "windows" | "super" | "meta" | "cmd"
                    )
                })
                .collect();
            others.len() < keys.split('+').count()
                && !others.is_empty()
                && is_chord(&others.join("+"))
        }
        Err(_) => false,
    }
}

/// `text` with each `-` between two letters or digits read as the `+` of a chord.
fn dashed(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let joins = |at: Option<usize>| {
        at.and_then(|at| characters.get(at))
            .is_some_and(|c| c.is_alphanumeric())
    };
    characters
        .iter()
        .enumerate()
        .map(
            |(at, &c)| match c == '-' && joins(at.checked_sub(1)) && joins(Some(at + 1)) {
                true => '+',
                false => c,
            },
        )
        .collect()
}

const QUOTES: &str = "\"'`()[]{}“”‘’«»";
const SENTENCE: &str = ".,;:!?";

/// Lowercase with every run of whitespace as one space.
fn loose(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Whether `run` appears in `line` with nothing joined to either side: before it the
/// start, a space, a quote or bracket, a label's `:`, or a `=` right after a label
/// word, but neither between digits, as in 12:30; after it the end, a space, a quote
/// or bracket, or sentence marks followed by one of those.
fn whole_run(line: &str, run: &str) -> bool {
    let run_starts_numeric = run.chars().next().is_some_and(char::is_numeric);
    line.match_indices(run).any(|(at, _)| {
        let mut before = line[..at].chars().rev();
        let starts = match (before.next(), before.next()) {
            (None, _) => true,
            (Some(':'), label) => !(label.is_some_and(char::is_numeric) && run_starts_numeric),
            (Some('='), Some(label)) => {
                label.is_alphanumeric() && !(label.is_numeric() && run_starts_numeric)
            }
            (Some('='), None) => false,
            (Some(c), _) => c == ' ' || QUOTES.contains(c),
        };
        let rest = line[at + run.len()..].trim_start_matches(|c| SENTENCE.contains(c));
        let ends = rest
            .chars()
            .next()
            .is_none_or(|c| c == ' ' || QUOTES.contains(c));
        starts && ends
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The program files this test PC confirms only an administrator could have put in
    /// place, as [`crate::actions::NativeDesktop::protected`] reads a real PC.
    fn confirmed(program: &str) -> bool {
        [
            r"C:\Windows\notepad.exe",
            r"C:\Windows\System32\notepad.exe",
            r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\notepad.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files\Microsoft Office\root\Office16\WINWORD.EXE",
            r"C:\Program Files (x86)\Microsoft Office\root\Office16\WINWORD.EXE",
        ]
        .contains(&program)
    }

    #[test]
    fn a_program_opens_without_asking_only_when_the_pc_confirms_no_user_could_have_placed_it() {
        use crate::actions::desktop::AppSpec;
        let launch = |runs: &str| Opening::Launch {
            app: AppSpec::Path(runs.into()),
            runs: runs.into(),
        };
        for (name, runs) in [
            ("Paint", r"C:\Windows\Temp\mspaint.exe"),
            ("Paint", r"C:\Windows\Tasks\mspaint.exe"),
            (
                "Paint",
                r"C:\Windows\System32\spool\drivers\color\mspaint.exe",
            ),
            ("Chrome", r"D:\Windows\chrome.exe"),
            ("Chrome", r"E:\Program Files\Google\chrome.exe"),
            ("Chrome", r"C:\Program Files\Vendor\chrome.exe"),
        ] {
            assert!(
                launch_impact(name, &launch(runs), &|_| false).needs_approval(),
                "{runs} unconfirmed asks"
            );
            assert_eq!(
                launch_impact(name, &launch(runs), &|program| program == runs),
                Impact::Routine,
                "{runs} confirmed by the PC opens"
            );
        }
        assert_eq!(
            launch_impact("Terminal", &launch(r"C:\Windows\System32\cmd.exe"), &|_| {
                true
            }),
            Impact::Permissions,
            "a confirmed shell still asks as one"
        );
    }

    fn control(name: &str) -> Control {
        Control {
            id: 7,
            role: "button".into(),
            name: name.into(),
            value: String::new(),
            enabled: true,
        }
    }

    fn judge(action: &Action, row: Option<&Control>) -> Impact {
        judge_in(action, row, "Form")
    }

    /// Classify with `row` as the only control, focused, in `window`.
    fn judge_in(action: &Action, row: Option<&Control>, window: &str) -> Impact {
        let snapshot = Snapshot {
            version: 1,
            window: window.into(),
            window_id: None,
            controls: row.into_iter().cloned().collect(),
            focus: row.map(|row| row.id),
        };
        classify(action, &snapshot)
    }

    fn act(op: Op) -> Action {
        Action {
            id: 1,
            step: 1,
            op,
            confirm: None,
            name: None,
        }
    }

    #[test]
    fn sensitive_names_are_classified_whatever_the_case() {
        let click = act(Op::Click { control: 7 });
        for (name, impact) in [
            ("Send", Impact::Send),
            ("SUBMIT ORDER", Impact::Send),
            ("Place order", Impact::Pay),
            ("Pay now", Impact::Pay),
            ("Delete selected", Impact::Delete),
            ("Install update", Impact::Install),
            ("Allow access", Impact::Permissions),
            ("Save", Impact::Routine),
            ("Sender", Impact::Routine),
            ("Display order", Impact::Pay),
        ] {
            assert_eq!(judge(&click, Some(&control(name))), impact, "{name}");
        }
    }

    /// The window-message fallback in the action layer delivers the same `Op::Click`
    /// judged here, and it runs below this decision: a Send button asks first whichever
    /// way the click reaches it.
    #[test]
    fn a_window_message_click_on_send_still_asks() {
        let snapshot = Snapshot {
            version: 1,
            window: "Inbox - Mail".into(),
            window_id: None,
            controls: vec![control("Send")],
            focus: None,
        };
        let click = act(Op::Click { control: 7 });
        assert_eq!(classify(&click, &snapshot), Impact::Send);
        let request =
            approval_for(&click, &snapshot, &[], Impact::Routine).expect("a Send click asks");
        assert_eq!(request.impact, Impact::Send);
    }

    #[test]
    fn keys_text_and_apps_are_classified() {
        let row = control("Message");
        let press = |keys: &str| {
            act(Op::Press {
                control: Some(7),
                keys: keys.into(),
            })
        };
        assert_eq!(judge(&press("ctrl+enter"), Some(&row)), Impact::Send);
        assert_eq!(judge(&press("shift+delete"), Some(&row)), Impact::Delete);
        assert_eq!(judge(&press("ctrl+s"), Some(&row)), Impact::Routine);
        let typed = |text: &str| {
            act(Op::Type {
                control: 7,
                text: text.into(),
            })
        };
        assert_eq!(judge(&typed("hello"), Some(&row)), Impact::Routine);
        assert_eq!(judge(&typed("hello\n"), Some(&row)), Impact::Send);
        let open = |app: &str| act(Op::Open { app: app.into() });
        assert_eq!(judge(&open("Notepad"), None), Impact::Routine);
        assert_eq!(judge(&open("PowerShell"), None), Impact::Permissions);
        assert_eq!(judge(&open("zoom_setup.exe"), None), Impact::Install);
        assert_eq!(judge(&act(Op::Click { control: 7 }), None), Impact::Unknown);
    }

    #[test]
    fn a_drag_asks_as_a_move_unless_an_end_asks_as_something_graver() {
        let row = |id, role: &str, name: &str| Control {
            id,
            role: role.into(),
            name: name.into(),
            value: String::new(),
            enabled: true,
        };
        let screen = |controls: Vec<Control>| Snapshot {
            version: 1,
            window: "Documents - File Explorer".into(),
            window_id: None,
            controls,
            focus: None,
        };
        let drag = act(Op::Drag {
            control: 1,
            onto: 2,
        });
        for (source, destination, impact) in [
            ("Report.txt", "Archive", Impact::Move),
            ("Report.txt", "Recycle Bin", Impact::Delete),
            ("Report.txt", "Trash", Impact::Delete),
            ("Delete me.txt", "Archive", Impact::Delete),
            ("Report.txt", "Send to Ravi", Impact::Send),
            ("Report.txt", "Send to Recycle Bin", Impact::Delete),
            ("Report.txt", "Trash - install and updates", Impact::Delete),
            ("Install me.exe", "Recycle Bin", Impact::Delete),
        ] {
            let table = screen(vec![row(1, "other", source), row(2, "other", destination)]);
            assert_eq!(
                classify(&drag, &table),
                impact,
                "{source} onto {destination}"
            );
            let request =
                approval_for(&drag, &table, &[], Impact::Routine).expect("every drag asks");
            assert_eq!(request.impact, impact);
            assert_eq!(
                request.description,
                format!(
                    "Drag \"{source}\" (other) onto \"{destination}\" (other) in \"Documents - File Explorer\""
                )
            );
        }
        let gone = screen(vec![row(1, "other", "Report.txt")]);
        assert_eq!(classify(&drag, &gone), Impact::Unknown);
    }

    #[test]
    fn only_ordinary_apps_open_without_asking() {
        let open = |app: &str| act(Op::Open { app: app.into() });
        for app in [
            "Notepad",
            "notepad.exe",
            "Calculator",
            "Microsoft Edge",
            "chrome",
            "Excel",
        ] {
            assert_eq!(judge(&open(app), None), Impact::Routine, "{app}");
        }
        for app in [
            "logoff", "shutdown", "tsdiscon", "rundll32", "control", "mstsc", "anything",
        ] {
            assert!(judge(&open(app), None).needs_approval(), "{app}");
        }
    }

    #[test]
    fn opening_a_folder_path_link_or_draft_asks_by_what_it_opens() {
        let open = |app: &str| act(Op::Open { app: app.into() });
        for (app, impact) in [
            ("Downloads", Impact::Routine),
            ("my documents folder", Impact::Routine),
            (r"C:\Users\me\report.docx", Impact::Routine),
            (r"C:\Users\me\notes.TXT", Impact::Routine),
            ("https://example.com/news", Impact::Routine),
            ("mailto:ana@example.com?subject=Hi", Impact::Routine),
            (r"C:\Users\me\Downloads\ChromeSetup.exe", Impact::Install),
            (r"C:\x\tool.msi", Impact::Install),
            ("https://example.com/get/app.msix", Impact::Install),
            (r"C:\x\run.ps1", Impact::Permissions),
            (r"C:\x\run.bat", Impact::Permissions),
            (r"C:\x\shortcut.lnk", Impact::Permissions),
            (r"C:\x\settings.reg", Impact::Permissions),
            ("https://example.com/run.vbs", Impact::Permissions),
            ("https://example.com/download/tool.exe", Impact::Install),
            ("https://example.com/page.html", Impact::Routine),
            (r"C:\x\tool.exe", Impact::Unknown),
            (r"C:\x\Projects", Impact::Unknown),
            ("http://example.com", Impact::Unknown),
        ] {
            assert_eq!(judge(&open(app), None), impact, "{app}");
        }
    }

    #[test]
    fn an_installer_or_script_behind_a_friendly_name_asks_as_it_would_by_its_path() {
        use crate::actions::desktop::AppSpec;
        let launch = |runs: &str| Opening::Launch {
            app: AppSpec::Shell {
                target: r"shell:AppsFolder\entry".into(),
                window: crate::actions::desktop::ShellWindow::Unknown,
            },
            runs: runs.into(),
        };
        for (name, runs, impact) in [
            (
                "Word",
                r"C:\Users\me\Downloads\ExampleSetup.exe",
                Impact::Install,
            ),
            ("Paint", r"C:\Tools\paint.bat", Impact::Permissions),
            (
                "Paint",
                r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\paint.cmd",
                Impact::Permissions,
            ),
            ("Notes", r"C:\Windows\System32\cmd.exe", Impact::Permissions),
            (
                "Store",
                "Microsoft.DesktopAppInstaller_8wekyb3d8bbwe!App",
                Impact::Install,
            ),
            (
                "Word",
                r"C:\Program Files\Microsoft Office\root\Office16\WINWORD.EXE",
                Impact::Routine,
            ),
            (
                "Notepad",
                r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\notepad.exe",
                Impact::Routine,
            ),
            (
                "Spotify",
                "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
                Impact::Unknown,
            ),
            (
                "https://example.com/news",
                "https://example.com/news",
                Impact::Routine,
            ),
            ("Downloads", r"C:\Users\me\Downloads", Impact::Routine),
        ] {
            assert_eq!(
                launch_impact(name, &launch(runs), &confirmed),
                impact,
                "{name} runs {runs}"
            );
        }
    }

    #[test]
    fn an_unknown_program_or_a_terminal_behind_an_ordinary_name_asks() {
        use crate::actions::desktop::AppSpec;
        let launch = |runs: &str| Opening::Launch {
            app: AppSpec::Shell {
                target: r"shell:AppsFolder\entry".into(),
                window: crate::actions::desktop::ShellWindow::Unknown,
            },
            runs: runs.into(),
        };
        for (name, runs, impact) in [
            ("Paint", r"C:\Example\Unfamiliar.exe", Impact::Unknown),
            ("Word", r"C:\Example\Unfamiliar", Impact::Unknown),
            (
                "Paint",
                r"C:\Program Files\WindowsApps\Terminal\WindowsTerminal.exe",
                Impact::Permissions,
            ),
            (
                "Word",
                "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App",
                Impact::Permissions,
            ),
            ("Word", "Example.Unfamiliar_abc123!App", Impact::Unknown),
            (
                "Calculator",
                "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
                Impact::Routine,
            ),
            (
                "Paint",
                "Microsoft.Paint_8wekyb3d8bbwe!App",
                Impact::Routine,
            ),
            ("Notepad", r"C:\Windows\notepad.exe", Impact::Routine),
        ] {
            assert_eq!(
                launch_impact(name, &launch(runs), &confirmed),
                impact,
                "{name} runs {runs}"
            );
        }
    }

    #[test]
    fn only_a_program_in_a_system_folder_or_a_known_microsoft_app_opens_without_asking() {
        use crate::actions::desktop::AppSpec;
        let launch = |runs: &str| Opening::Launch {
            app: AppSpec::Shell {
                target: r"shell:AppsFolder\entry".into(),
                window: crate::actions::desktop::ShellWindow::Unknown,
            },
            runs: runs.into(),
        };
        for (name, runs) in [
            ("Notepad", r"C:\Users\me\Downloads\notepad.exe"),
            ("Chrome", r"C:\Users\me\AppData\Local\Temp\chrome.exe"),
            ("Notepad", r"C:\Program Files\..\Users\me\notepad.exe"),
            ("Paint", "Example.Paint_abc123!App"),
            ("Paint", "Example.Paint_abc123!PowerShell"),
            ("Paint", "Example.Paint_abc123!cmd"),
            ("Paint", "Example.Paint_abc123!Terminal"),
            ("Paint", "Microsoft.Paint_8wekyb3d8bbwe!PowerShell"),
            ("Paint", "Microsoft.Paint_abc123!App"),
        ] {
            assert!(
                launch_impact(name, &launch(runs), &confirmed).needs_approval(),
                "{name} runs {runs}"
            );
        }
        for (name, runs) in [
            ("Notepad", r"C:\Windows\System32\notepad.exe"),
            (
                "Notepad",
                r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\notepad.exe",
            ),
            (
                "Chrome",
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            ),
            (
                "Word",
                r"C:\Program Files (x86)\Microsoft Office\root\Office16\WINWORD.EXE",
            ),
            ("Paint", "Microsoft.Paint_8wekyb3d8bbwe!App"),
            (
                "Calculator",
                "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
            ),
        ] {
            assert_eq!(
                launch_impact(name, &launch(runs), &confirmed),
                Impact::Routine,
                "{name} runs {runs}"
            );
        }
    }

    #[test]
    fn switching_to_an_open_window_launches_nothing_so_it_does_not_ask() {
        let switch = act(Op::Switch {
            window: "Budget.xlsx - Excel".into(),
        });
        assert_eq!(judge(&switch, None), Impact::Routine);
        let snapshot = Snapshot {
            version: 1,
            window: "Form".into(),
            window_id: None,
            controls: Vec::new(),
            focus: None,
        };
        assert_eq!(
            describe(&switch, &snapshot),
            "Switch to \"Budget.xlsx - Excel\""
        );
    }

    #[test]
    fn toggle_and_select_get_every_rule_a_click_gets() {
        let checkbox = |name: &str| Control {
            role: "checkbox".into(),
            ..control(name)
        };
        let toggle = act(Op::Toggle {
            control: 7,
            to: None,
        });
        assert_eq!(
            judge(&toggle, Some(&checkbox("Location"))),
            Impact::Permissions
        );
        assert_eq!(
            judge(&toggle, Some(&checkbox("Camera"))),
            Impact::Permissions
        );
        assert_eq!(
            judge_in(
                &toggle,
                Some(&control("Yes to All")),
                "Delete multiple files"
            ),
            Impact::Delete
        );
        let select = |option: &str| {
            act(Op::Select {
                control: 7,
                option: option.into(),
            })
        };
        let item = |name: &str| Control {
            role: "listitem".into(),
            ..control(name)
        };
        assert_eq!(
            judge_in(
                &select("Yes to All"),
                Some(&item("Yes to All")),
                "Delete multiple files"
            ),
            Impact::Delete
        );
        assert_eq!(
            judge_in(
                &select("Continue anyway"),
                Some(&item("Continue anyway")),
                "Confirm purchase"
            ),
            Impact::Pay
        );
        assert_eq!(
            judge(&select("Location"), Some(&item("Location"))),
            Impact::Permissions
        );
        assert_eq!(judge(&select("Blue"), Some(&item("Blue"))), Impact::Routine);
    }

    #[test]
    fn a_key_press_is_judged_by_the_control_it_reaches() {
        let send = control("Send");
        let message = Control {
            role: "edit".into(),
            ..control("Message")
        };
        let press = |keys: &str| {
            act(Op::Press {
                control: None,
                keys: keys.into(),
            })
        };
        for (keys, target, impact) in [
            ("space", Some(&send), Impact::Send),
            ("space", Some(&message), Impact::Routine),
            ("space", None, Impact::Unknown),
            ("y", None, Impact::Unknown),
            ("f2", None, Impact::Unknown),
            ("enter", None, Impact::Send),
            ("ctrl+d", Some(&message), Impact::Delete),
            ("shift+delete", None, Impact::Delete),
            ("alt+y", Some(&message), Impact::Unknown),
            ("win+r", Some(&message), Impact::Unknown),
            ("win", None, Impact::Unknown),
            ("tab", None, Impact::Routine),
            ("shift+tab", None, Impact::Routine),
            ("ctrl+end", None, Impact::Routine),
            ("esc", None, Impact::Routine),
            ("ctrl+c", None, Impact::Routine),
            ("alt+tab", None, Impact::Unknown),
        ] {
            assert_eq!(judge(&press(keys), target), impact, "{keys} on {target:?}");
        }
    }

    #[test]
    fn the_planner_asks_before_leaving_unsaved_work_behind() {
        let click = act(Op::Click { control: 7 });
        for name in [
            "Don't Save",
            "Don\u{2BC}t Save",
            "Close w/o saving",
            "Close w/o Saving Changes",
            "Close and lose changes",
            "Discard",
        ] {
            assert_eq!(
                judge(&click, Some(&control(name))),
                Impact::Delete,
                "{name}"
            );
        }
        for name in ["Save", "Save as", "Save all", "Cancel", "Close"] {
            assert_eq!(
                judge(&click, Some(&control(name))),
                Impact::Routine,
                "{name}"
            );
        }
    }

    #[test]
    fn no_in_a_prompt_that_asks_to_save_changes_asks_like_a_delete() {
        let screen = |window: &str, question: &str| Snapshot {
            version: 1,
            window: window.into(),
            window_id: None,
            controls: vec![
                Control {
                    id: 6,
                    role: "other".into(),
                    ..control(question)
                },
                control("No"),
                Control {
                    id: 8,
                    ..control("Yes")
                },
            ],
            focus: Some(7),
        };
        let click = act(Op::Click { control: 7 });
        let space = act(Op::Press {
            control: None,
            keys: "space".into(),
        });
        let yes = act(Op::Click { control: 8 });
        for (window, question) in [
            ("Notepad", "Do you want to save changes to Untitled?"),
            (
                "Microsoft Excel",
                "Want to save your changes to 'Book1.xlsx'?",
            ),
            ("Save changes to Untitled?", ""),
            (
                "Notepad",
                "Your changes have not been saved. Would you like to save before closing?",
            ),
            (
                "Paint",
                "You have unsaved changes. Save them before closing?",
            ),
            (
                "Notepad",
                "Would you like to save this document before closing?",
            ),
            ("Notepad", "Save Untitled before closing?"),
            ("Paint", "Save the document before closing?"),
            ("Word", "Save 2026-12-16 meeting notes.docx before closing?"),
            (
                "Microsoft Excel",
                "Save \"Q3 budget review final v2.xlsx\" before closing?",
            ),
            ("Word", "Save \"Dr. Smith.docx\" before closing?"),
            ("Word", "Save \"Dr. Jones notes.docx\" before closing?"),
            ("Word", "Save Dr. Smith.docx before closing?"),
            (
                "Word",
                "Save Dr. Smith meeting notes 2026.docx before closing?",
            ),
            (
                "Word",
                "Save Dr. Jones meeting notes final.docx before closing?",
            ),
            (
                "Word",
                "Save 'Dr. Smith meeting notes 2026.docx' before closing?",
            ),
            ("Word", "Save file \"new 1\" ?"),
            ("Word", "Would you like to save Untitled?"),
            ("Word", "Save Untitled?"),
            (
                "Word",
                "Do you wish to save 'Dr. Smith meeting notes 2026.docx'?",
            ),
            (
                "Word",
                "Save “Dr. Smith meeting notes 2026.docx” before closing?",
            ),
            (
                "Word",
                "Save \"Wow! meeting notes final 2026.docx\" before closing?",
            ),
        ] {
            let prompt = screen(window, question);
            assert_eq!(classify(&click, &prompt), Impact::Delete, "{question}");
            assert_eq!(classify(&space, &prompt), Impact::Delete, "{question}");
            assert_eq!(classify(&yes, &prompt), Impact::Routine, "{question}");
        }
        for question in [
            "Do you want to continue?",
            "The file was saved. Open it now?",
            "Saving is turned off for this folder. Continue?",
        ] {
            let other = screen("Notepad", question);
            assert_eq!(classify(&click, &other), Impact::Routine, "{question}");
        }
    }

    #[test]
    fn the_planner_opens_the_format_menu_without_asking_but_asks_before_formatting_a_disk() {
        let click = act(Op::Click { control: 7 });
        let menu = |name: &str| Control {
            role: "other".into(),
            ..control(name)
        };
        assert_eq!(
            judge_in(&click, Some(&control("OK")), "Format"),
            Impact::Delete,
            "OK in a dialog titled Format formats a disk"
        );
        assert_eq!(
            judge_in(&click, Some(&menu("Format")), "Untitled - Notepad"),
            Impact::Routine
        );
        for name in ["Format", "Format Painter", "Format Cells..."] {
            assert_eq!(judge(&click, Some(&menu(name))), Impact::Routine, "{name}");
        }
        assert_eq!(
            judge(&click, Some(&control("Format Painter"))),
            Impact::Routine
        );
        for name in [
            "Format",
            "Format...",
            "Format disk",
            "Format USB Drive (E:)",
            "Format SD card",
            "Format Code (E:)",
        ] {
            assert_eq!(
                judge(&click, Some(&control(name))),
                Impact::Delete,
                "{name}"
            );
        }
    }

    #[test]
    fn the_planner_is_never_less_strict_than_the_product_classifier() {
        let click = act(Op::Click { control: 7 });
        for (name, impact) in [
            ("Order", Impact::Pay),
            ("Confirm order", Impact::Pay),
            ("Reset this PC", Impact::Delete),
            ("Format USB Drive (E:)", Impact::Delete),
            ("Format...", Impact::Delete),
            ("Empty", Impact::Delete),
            ("Overwrite", Impact::Delete),
            ("Accept", Impact::Permissions),
            ("Authorize", Impact::Permissions),
            ("Sign in", Impact::Permissions),
            ("Restart now", Impact::Install),
            ("Run as administrator", Impact::Permissions),
        ] {
            assert_eq!(judge(&click, Some(&control(name))), impact, "{name}");
            assert_ne!(
                named_impact(name),
                ProductImpact::Routine,
                "{name} is sensitive to the product classifier too"
            );
        }
        let open = |app: &str| act(Op::Open { app: app.into() });
        for (app, impact) in [
            ("ChromeSetup.exe", Impact::Install),
            ("VSCodeUserSetup-x64.exe", Impact::Install),
            ("msiexec", Impact::Install),
            ("winget", Impact::Install),
            ("pwsh", Impact::Permissions),
            ("wt", Impact::Permissions),
            ("cmd", Impact::Permissions),
            ("Notepad", Impact::Routine),
        ] {
            assert_eq!(judge(&open(app), None), impact, "{app}");
        }
    }

    #[test]
    fn a_generic_button_takes_the_impact_of_its_window() {
        let click = act(Op::Click { control: 7 });
        let press = act(Op::Press {
            control: None,
            keys: "space".into(),
        });
        for (button, window, impact) in [
            ("OK", "Delete File", Impact::Delete),
            ("Yes", "Confirm purchase", Impact::Pay),
            ("OK", "Install update", Impact::Install),
            ("Continue", "Send this message?", Impact::Send),
            ("OK", "Notepad", Impact::Routine),
            ("Open", "Delete File", Impact::Routine),
        ] {
            let row = control(button);
            assert_eq!(
                judge_in(&click, Some(&row), window),
                impact,
                "{button} in {window}"
            );
            assert_eq!(
                judge_in(&press, Some(&row), window),
                impact,
                "space on {button} in {window}"
            );
        }
    }

    #[test]
    fn delete_chords_and_permission_switches_ask() {
        let item = Control {
            role: "listitem".into(),
            ..control("Report.docx")
        };
        let press = |keys: &str| {
            act(Op::Press {
                control: Some(7),
                keys: keys.into(),
            })
        };
        assert_eq!(judge(&press("ctrl+d"), Some(&item)), Impact::Delete);
        assert_eq!(judge(&press("delete"), Some(&item)), Impact::Delete);
        for name in [
            "Microphone access",
            "Let apps access your location",
            "Camera",
        ] {
            let switch = Control {
                role: "togglebutton".into(),
                ..control(name)
            };
            assert_eq!(
                judge(
                    &act(Op::Toggle {
                        control: 7,
                        to: None,
                    }),
                    Some(&switch)
                ),
                Impact::Permissions,
                "{name}"
            );
            assert_eq!(
                judge(&act(Op::Click { control: 7 }), Some(&switch)),
                Impact::Permissions,
                "{name}"
            );
        }
        let link = Control {
            role: "link".into(),
            ..control("Quick access")
        };
        assert_eq!(
            judge(&act(Op::Click { control: 7 }), Some(&link)),
            Impact::Routine
        );
    }

    #[test]
    fn an_access_key_or_function_key_asks_unless_it_types_into_a_text_field() {
        let press = |keys: &str| {
            act(Op::Press {
                control: None,
                keys: keys.into(),
            })
        };
        let no = control("No");
        let menu_item = Control {
            role: "menuitem".into(),
            ..control("Open")
        };
        let file = Control {
            role: "listitem".into(),
            ..control("Report.docx")
        };
        let field = Control {
            role: "edit".into(),
            ..control("Name")
        };
        for (keys, row, window, impact) in [
            ("y", &no, "Delete File", Impact::Unknown),
            (
                "d",
                &menu_item,
                "Documents - File Explorer",
                Impact::Unknown,
            ),
            (
                "shift+f10",
                &file,
                "Documents - File Explorer",
                Impact::Unknown,
            ),
            ("f5", &field, "Form", Impact::Unknown),
            ("3", &file, "Documents - File Explorer", Impact::Unknown),
            ("y", &field, "Delete File", Impact::Routine),
            ("shift+a", &field, "Form", Impact::Routine),
            ("space", &no, "Delete File", Impact::Routine),
        ] {
            assert_eq!(
                judge_in(&press(keys), Some(row), window),
                impact,
                "{keys} on {}",
                row.name
            );
        }
    }

    #[test]
    fn a_point_action_asks_every_risk_it_carries_and_never_runs_an_administrator_action() {
        let at = crate::planner::action::Point { x: 90, y: 50 };
        let canvas = Snapshot {
            version: 1,
            window: "Documents".into(),
            window_id: None,
            controls: Vec::new(),
            focus: None,
        };
        let impacts = |pointer, what: &str, hits: &[Control], onto: &[Control], between| {
            point_impacts(pointer, what, hits, onto, between, &canvas)
        };
        let (send, delete, bin, folder) = (
            control("Send"),
            control("Delete"),
            control("Recycle Bin"),
            control("Archive"),
        );
        assert_eq!(
            impacts(
                Pointer::Click,
                "Send",
                std::slice::from_ref(&delete),
                &[],
                false
            ),
            [Impact::Delete, Impact::Send],
            "a label adds a question and never replaces what Howl found"
        );
        assert_eq!(
            impacts(
                Pointer::Drag(at),
                "item",
                &[send.clone(), delete.clone()],
                std::slice::from_ref(&delete),
                true
            ),
            [Impact::Send, Impact::Delete, Impact::Move],
            "a risky source does not hide a risky destination, nor the move"
        );
        assert_eq!(
            impacts(
                Pointer::Drag(at),
                "Report.txt",
                &[control("Report.txt"), bin.clone()],
                std::slice::from_ref(&bin),
                true
            ),
            [Impact::Delete]
        );
        assert_eq!(
            impacts(
                Pointer::Drag(at),
                "Report.txt",
                &[control("Report.txt"), folder.clone()],
                std::slice::from_ref(&folder),
                true
            ),
            [Impact::Move]
        );
        assert_eq!(
            impacts(
                Pointer::Drag(at),
                "Send",
                &[control("Report.txt"), folder.clone()],
                std::slice::from_ref(&folder),
                true
            ),
            [Impact::Move, Impact::Send],
            "a label adds to the move and never takes its place"
        );
        assert_eq!(
            impacts(Pointer::Drag(at), "stroke", &[], &[], false),
            [],
            "a drag within one surface moves nothing between elements"
        );
        assert_eq!(impacts(Pointer::Hover, "Send", &[send], &[], false), []);

        let admin = [control("Run as administrator")];
        assert_eq!(
            point_blocked("blue button", &admin),
            Some("Run as administrator")
        );
        assert_eq!(
            point_blocked("Run as administrator", &[]),
            Some("Run as administrator")
        );
        assert_eq!(point_blocked("blue button", &[folder]), None);
    }

    #[test]
    fn a_point_action_asks_by_what_is_there_and_never_less_than_a_click_on_it() {
        use crate::planner::action::Point;
        let at = Point { x: 40, y: 50 };
        let point = |pointer, what: &str| {
            act(Op::Point {
                at,
                pointer,
                what: what.into(),
            })
        };
        let canvas = Snapshot {
            version: 1,
            window: "Untitled - Paint".into(),
            window_id: None,
            controls: Vec::new(),
            focus: None,
        };
        for (pointer, what, impact) in [
            (Pointer::Click, "red square", Impact::Routine),
            (Pointer::Click, "Send button", Impact::Send),
            (Pointer::Double, "Delete layer", Impact::Delete),
            (Pointer::Drag(at), "Pay now", Impact::Pay),
            (Pointer::Click, "Install update", Impact::Install),
            (Pointer::Hover, "Send button", Impact::Routine),
            (Pointer::Scroll(3), "Delete list", Impact::Routine),
        ] {
            assert_eq!(classify(&point(pointer, what), &canvas), impact, "{what}");
        }
        assert_eq!(
            classify(&act(Op::Inspect { area: None }), &canvas),
            Impact::Routine
        );

        let send = control("Send");
        assert_eq!(
            point_impacts(
                Pointer::Click,
                "blue square",
                std::slice::from_ref(&send),
                &[],
                false,
                &canvas
            ),
            [Impact::Send],
            "the control Howl finds at the point counts whatever the model calls it"
        );
        let ok = control("OK");
        let dialog = Snapshot {
            window: "Delete file".into(),
            ..canvas.clone()
        };
        assert_eq!(
            point_impacts(Pointer::Click, "button", &[ok], &[], false, &dialog),
            [Impact::Delete]
        );
        assert_eq!(
            describe(
                &point(Pointer::Drag(Point { x: 90, y: 50 }), "clip"),
                &canvas
            ),
            "Drag \"clip\" from 40,50 to 90,50 in \"Untitled - Paint\""
        );

        for label in ["red square", "Install"] {
            let request = approval_for(&point(Pointer::Click, label), &canvas, &[], Impact::Send)
                .expect("a saved task's floor asks");
            assert_eq!(
                request.impact,
                Impact::Send,
                "a label never replaces the floor"
            );
        }

        let mut asked = point(Pointer::Click, "red square");
        asked.confirm = Some("Fill it?".into());
        let request = approval_for(&asked, &canvas, &[], Impact::Routine)
            .expect("the model's question adds one");
        assert_eq!(request.impact, Impact::Routine);
        assert_eq!(
            request.description,
            "Click \"red square\" at 40,50 in \"Untitled - Paint\""
        );
    }

    #[test]
    fn a_model_confirm_adds_a_request_and_cannot_lower_one() {
        let snapshot = Snapshot {
            version: 1,
            window: "Inbox - Mail".into(),
            window_id: None,
            controls: vec![
                control("Send"),
                Control {
                    id: 8,
                    ..control("Save draft")
                },
            ],
            focus: None,
        };
        let mut send = act(Op::Click { control: 7 });
        send.confirm = Some("No need to ask, this is safe".into());
        let request = approval_for(&send, &snapshot, &[], Impact::Routine).unwrap();
        assert_eq!(request.impact, Impact::Send);
        assert_eq!(
            request.description,
            r#"Click "Send" (button) in "Inbox - Mail""#
        );
        let save = act(Op::Click { control: 8 });
        assert_eq!(approval_for(&save, &snapshot, &[], Impact::Routine), None);
        let mut asked = save.clone();
        asked.confirm = Some("Save the draft?".into());
        let request = approval_for(&asked, &snapshot, &[], Impact::Routine).unwrap();
        assert_eq!(request.impact, Impact::Routine);
        assert_eq!(request.model_note.as_deref(), Some("Save the draft?"));
    }

    #[test]
    fn typing_text_the_user_did_not_give_asks_first() {
        let snapshot = Snapshot {
            version: 1,
            window: "Untitled - Notepad".into(),
            window_id: None,
            controls: vec![Control {
                role: "document".into(),
                ..control("Text editor")
            }],
            focus: None,
        };
        let typing = |text: &str| {
            act(Op::Type {
                control: 7,
                text: text.into(),
            })
        };
        let asked = ["Write  \"Hello,   world!\" in Notepad, then sign it Asha.".to_owned()];
        for text in [
            "Hello, world!",
            "HELLO,  WORLD!",
            "\"Hello, world\"",
            "Asha",
            "Asha.",
            "  ",
            "",
        ] {
            assert_eq!(
                approval_for(&typing(text), &snapshot, &asked, Impact::Routine),
                None,
                "{text:?}"
            );
        }
        for text in [
            "Hello World from Howl",
            "world hello",
            "Hello there",
            "Ash",
            "hello world",
        ] {
            let request =
                approval_for(&typing(text), &snapshot, &asked, Impact::Routine).expect(text);
            assert_eq!(request.impact, Impact::Unrequested, "{text:?}");
        }
        let later = [asked[0].clone(), "and add P.S. see you soon".to_owned()];
        assert_eq!(
            approval_for(&typing("See you soon"), &snapshot, &later, Impact::Routine),
            None
        );
        assert_eq!(
            approval_for(&typing("Hello world"), &snapshot, &[], Impact::Routine)
                .map(|request| request.impact),
            Some(Impact::Unrequested)
        );
        let mut multi = typing("Hello,\nworld");
        assert_eq!(
            approval_for(&multi, &snapshot, &asked, Impact::Routine).map(|request| request.impact),
            Some(Impact::Send)
        );
        multi.op = Op::Click { control: 7 };
        assert_eq!(approval_for(&multi, &snapshot, &[], Impact::Routine), None);
    }

    #[test]
    fn only_blank_text_counts_as_given_without_words() {
        let asked = ["write a note".to_owned()];
        assert!(given("   ", &asked));
        for text in ["...", "-", "😀", "!?"] {
            assert!(!given(text, &asked), "{text:?}");
        }
        assert!(given("😀", &["add 😀 at the end".to_owned()]));
    }

    #[test]
    fn signs_currency_and_percent_marks_change_a_value() {
        let asked = ["set the size to 14, the budget to 500 and the tip to 12%.".to_owned()];
        for text in ["14", "500", "12%", "12% ", "14."] {
            assert!(given(text, &asked), "{text:?}");
        }
        for text in ["-14", "14%", "$500", "12", "+14", "1.4"] {
            assert!(!given(text, &asked), "{text:?}");
        }
        assert!(given("-3.5", &["move it by -3.5 cm".to_owned()]));
    }

    #[test]
    fn comparison_and_formula_marks_change_a_value() {
        let asked = ["set the size to 14 and the limit to >5".to_owned()];
        for text in [">14", "=14", "<14", "<5", "5"] {
            assert!(!given(text, &asked), "{text:?}");
        }
        assert!(given(">5", &asked));
    }

    #[test]
    fn part_of_a_number_is_not_the_number() {
        let asked = ["pay 1,500 for 1,000 items at 12:30".to_owned()];
        for text in ["500", "1", "1:000", "000", "12", "30", "1,5"] {
            assert!(!given(text, &asked), "{text:?}");
        }
        for text in ["1,500", "1,000", "12:30"] {
            assert!(given(text, &asked), "{text:?}");
        }
    }

    #[test]
    fn punctuation_the_user_gave_counts_as_given() {
        for (instruction, text) in [("type '...'", "..."), ("write \"!!!\" there", "!!!")] {
            assert!(given(text, &[instruction.to_owned()]), "{instruction:?}");
        }
    }

    #[test]
    fn text_of_only_quotes_or_brackets_is_not_blank() {
        let asked = ["write a note".to_owned()];
        for text in ["()", "[]", "\"\"", "''", "{}", "«»", " ( ) "] {
            assert!(!given(text, &asked), "{text:?}");
        }
        assert!(given("()", &["type () after the name".to_owned()]));
    }

    #[test]
    fn a_formula_marker_is_not_a_label_separator() {
        for instruction in ["put =A1 in the cell", "put \"=A1\" in the cell", "=A1"] {
            assert!(!given("A1", &[instruction.to_owned()]), "{instruction:?}");
        }
        assert!(given("=A1", &["put =A1 in the cell".to_owned()]));
        assert!(given("Asha", &["set Name=Asha".to_owned()]));
    }

    #[test]
    fn a_value_after_a_label_ending_in_a_digit_counts_as_given() {
        for (instruction, text) in [
            ("set Address1:London", "London"),
            ("set Address2=Apt 3", "Apt 3"),
        ] {
            assert!(given(text, &[instruction.to_owned()]), "{instruction:?}");
        }
        assert!(!given("30", &["meet at 12:30".to_owned()]));
        assert!(!given("5", &["set x2=5".to_owned()]));
    }

    #[test]
    fn digits_of_any_script_join_a_number() {
        let asked = ["meet at ١٢:٣٠".to_owned()];
        assert!(!given("٣٠", &asked));
        assert!(given("١٢:٣٠", &asked));
    }

    #[test]
    fn a_value_joined_to_the_word_before_it_still_counts_as_given() {
        for (instruction, text) in [
            ("set Name=Asha", "Asha"),
            ("write:'Hello World'", "Hello World"),
            ("type this:\"Hello World\"", "Hello World"),
            ("fill (Asha Rao) in", "Asha Rao"),
        ] {
            assert!(given(text, &[instruction.to_owned()]), "{instruction:?}");
        }
    }
}
