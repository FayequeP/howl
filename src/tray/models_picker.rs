//! The Models picker: one list of everything that can plan tasks, and a detail
//! pane for the picked one. The in-use line follows
//! [`planner::choose`](crate::planner::choose) exactly, so the window can never
//! show two answers to "which model is on": a provider saved in models.json
//! wins, then the local model, then Off.

use howlpc::{
    brain::models::{ModelSettings, accepted_server, is_local_server_url},
    llm::{
        LocalSettings, ModelSpec,
        catalog::{CATALOG, KNOWN, RUNTIME_BYTES},
        install::OnDisk,
    },
};

pub const ON_THIS_PC: &str = "On this PC · nothing leaves the PC";
pub const ONLINE: &str = "Online";
pub const NONE: &str = "None";
/// The badge beside the in-use line.
pub const PRIVATE: &str = "Nothing leaves this PC";
pub const GOES_ONLINE: &str = "Goes online";
pub const IN_USE: &str = "In use now";

/// Bytes as the window shows them.
pub fn gigabytes(bytes: u64) -> String {
    let mib = 1024 * 1024;
    if bytes >= 1024 * mib {
        format!("{:.1} GB", bytes as f64 / (1024 * mib) as f64)
    } else {
        format!("{} MB", bytes.div_ceil(mib))
    }
}

/// Bytes still to download for `spec`.
pub fn download_bytes(spec: &ModelSpec, on_disk: OnDisk) -> u64 {
    (if on_disk.runtime { 0 } else { RUNTIME_BYTES }) + if on_disk.model { 0 } else { spec.bytes }
}

/// One entry of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Local(&'static ModelSpec),
    LocalServer,
    ChatGpt,
    OpenAi,
    Anthropic,
    OpenCode,
    Off,
}

impl Item {
    /// Every entry, in list order.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn all() -> Vec<Item> {
        let mut items: Vec<Item> = CATALOG.into_iter().map(Item::Local).collect();
        items.extend([
            Item::LocalServer,
            Item::ChatGpt,
            Item::OpenAi,
            Item::Anthropic,
            Item::OpenCode,
            Item::Off,
        ]);
        items
    }

    /// The entry's name in the list and as a heading.
    pub fn title(self) -> &'static str {
        match self {
            Item::Local(spec) => spec.name,
            Item::LocalServer => "Your model server",
            Item::ChatGpt => "ChatGPT",
            Item::OpenAi => "OpenAI-compatible",
            Item::Anthropic => "Anthropic",
            Item::OpenCode => "OpenCode",
            Item::Off => "Off",
        }
    }

    /// The heading over the detail pane.
    pub fn detail_title(self) -> &'static str {
        match self {
            Item::LocalServer => "Your model server",
            Item::OpenAi => "OpenAI-compatible service",
            other => other.title(),
        }
    }

    /// The entry for a saved provider choice.
    pub fn of(settings: &ModelSettings) -> Item {
        match settings {
            ModelSettings::Off => Item::Off,
            ModelSettings::ChatGpt { .. } => Item::ChatGpt,
            ModelSettings::OpenAiCompatible { .. } => Item::OpenAi,
            ModelSettings::Anthropic { .. } => Item::Anthropic,
            ModelSettings::Local { .. } => Item::LocalServer,
            ModelSettings::OpenCode { .. } => Item::OpenCode,
        }
    }
}

/// A list line: a group heading or an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Header(&'static str),
    Item(Item),
}

/// The one model a task will use, as the planner chooses it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InUse {
    /// The list entry that plans the next task, or `None` when nothing can run.
    pub item: Option<Item>,
    /// The model's name, or what is chosen when it cannot run yet.
    pub name: String,
    /// A short word on where it is, under the name.
    pub note: String,
    /// Whether the note needs its own line under the name: something is
    /// chosen but cannot run yet, or the settings could not be read.
    pub explains: bool,
    /// Whether anything leaves this PC with it.
    pub private: bool,
}

/// A running local-model download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    pub model: &'static str,
    pub percent: u8,
    pub done: u64,
    pub total: u64,
}

impl Download {
    /// "46% · 0.9 of 2.0 GB": both sizes in the unit the whole download uses.
    pub fn detail(&self) -> String {
        let gib = 1024 * 1024 * 1024;
        let sizes = if self.total >= gib {
            format!(
                "{:.1} of {:.1} GB",
                self.done as f64 / gib as f64,
                self.total as f64 / gib as f64
            )
        } else {
            format!(
                "{} of {} MB",
                self.done.div_ceil(1024 * 1024),
                self.total.div_ceil(1024 * 1024)
            )
        };
        format!("{}% · {sizes}", self.percent)
    }
}

/// An input the picked entry shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Address,
    Model,
    Key,
}

impl Field {
    pub fn label(self) -> &'static str {
        match self {
            Field::Address => "Address",
            Field::Model => "Model name",
            Field::Key => "API key",
        }
    }
}

/// What the one primary button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    UseModel,
    SignInChatGpt,
    SignInOpenCode,
    Download,
    CancelDownload,
    TurnOff,
}

/// The one primary action: always enabled, or not shown at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Primary {
    pub press: Press,
    pub label: String,
}

/// Everything the picker shows. The host fills it in and hands it over after
/// every change.
#[derive(Clone, Debug)]
pub struct View {
    /// models.json: the provider switched on.
    pub settings: ModelSettings,
    /// Whether models.json could not be read: nothing runs until it is fixed.
    pub settings_error: bool,
    /// local-model.json: whether the local model is on, and which one.
    pub local: LocalSettings,
    /// What is on disk for each model of [`KNOWN`], in its order.
    pub on_disk: Vec<OnDisk>,
    /// The ChatGPT account signed in, if any.
    pub chatgpt: Option<String>,
    /// Whether an OpenCode key is saved.
    pub opencode_signed_in: bool,
    /// Whether a key is saved for the picked key provider at its address.
    pub saved_key: bool,
    /// The address the picked entry's field shows.
    pub address: String,
    /// The model name the picked entry's field shows.
    pub model: String,
    /// The key box's text (never saved unless the user switches it on).
    pub key: String,
    /// The key field's label: OpenCode names its own.
    pub key_label: &'static str,
    /// What is saved for the picked provider, in plain words.
    pub key_note: String,
    pub download: Option<Download>,
    /// A sign-in is running: no button, just a line.
    pub busy: bool,
    pub message: String,
    pub picked: Item,
}

impl Default for View {
    fn default() -> Self {
        Self {
            settings: ModelSettings::Off,
            settings_error: false,
            local: LocalSettings {
                enabled: false,
                model: CATALOG[0].name.to_owned(),
            },
            on_disk: vec![
                OnDisk {
                    runtime: false,
                    model: false,
                };
                CATALOG.len()
            ],
            chatgpt: None,
            opencode_signed_in: false,
            saved_key: false,
            address: String::new(),
            model: String::new(),
            key: String::new(),
            key_label: "API key",
            key_note: String::new(),
            download: None,
            busy: false,
            message: String::new(),
            picked: Item::Off,
        }
    }
}

impl View {
    /// What is on disk for `spec`.
    pub fn on_disk(&self, spec: &ModelSpec) -> OnDisk {
        KNOWN
            .iter()
            .position(|entry| entry.name == spec.name)
            .and_then(|index| self.on_disk.get(index).copied())
            .unwrap_or(OnDisk {
                runtime: false,
                model: false,
            })
    }

    /// Whether the runtime and `spec` are both complete on disk.
    pub fn is_downloaded(&self, spec: &ModelSpec) -> bool {
        download_bytes(spec, self.on_disk(spec)) == 0
    }

    /// The one model a task will use. The same precedence as
    /// [`crate::planner::choose`]: the saved provider, then the local model,
    /// then nothing.
    pub fn in_use(&self) -> InUse {
        if self.settings_error {
            // An unreadable models.json runs nothing, whatever is on disk.
            return InUse {
                item: None,
                name: "Nothing yet".to_owned(),
                note: "The model settings could not be read".to_owned(),
                explains: true,
                private: true,
            };
        }
        let (item, name, note, explains, private) = match &self.settings {
            ModelSettings::Off if self.local.enabled => {
                let spec = self.local.spec().unwrap_or(CATALOG[0]);
                let downloaded = self.is_downloaded(spec);
                (
                    downloaded.then_some(Item::Local(spec)),
                    if downloaded {
                        spec.name.to_owned()
                    } else {
                        "Nothing yet".to_owned()
                    },
                    if downloaded {
                        "on this PC".to_owned()
                    } else {
                        format!("{} is chosen, but not downloaded", spec.name)
                    },
                    !downloaded,
                    true,
                )
            }
            ModelSettings::Off => (
                None,
                "Off".to_owned(),
                "Built-in rules only".to_owned(),
                false,
                true,
            ),
            settings => {
                let item = Item::of(settings);
                let model = match settings {
                    ModelSettings::ChatGpt { model, .. }
                    | ModelSettings::OpenAiCompatible { model, .. }
                    | ModelSettings::Anthropic { model }
                    | ModelSettings::OpenCode { model, .. }
                    | ModelSettings::Local { model, .. } => model,
                    ModelSettings::Off => unreachable!("handled above"),
                };
                let name = if model.trim().is_empty() {
                    item.title().to_owned()
                } else {
                    model.clone()
                };
                (
                    Some(item),
                    name,
                    item.title().to_owned(),
                    false,
                    !settings.is_remote(),
                )
            }
        };
        InUse {
            item,
            name,
            note,
            explains,
            private,
        }
    }

    /// The row the window opens on: what plans the next task, else the local
    /// model that is chosen but not downloaded yet, else Off. A local model the
    /// list does not offer has no row, so Off, which turns it off, is picked.
    pub fn opening_item(&self) -> Item {
        let item = match self.in_use().item {
            Some(item) => item,
            None if self.settings_error || !self.local.enabled => Item::Off,
            None => self.local.spec().map_or(Item::Off, Item::Local),
        };
        match item {
            Item::Local(spec) if !CATALOG.contains(&spec) => Item::Off,
            item => item,
        }
    }

    /// Whether the badge beside the in-use line says nothing leaves the PC.
    pub fn is_private(&self) -> bool {
        self.in_use().private
    }

    /// The badge beside the in-use line.
    pub fn privacy(&self) -> &'static str {
        if self.is_private() {
            PRIVATE
        } else {
            GOES_ONLINE
        }
    }

    /// The list, grouped.
    pub fn rows(&self) -> Vec<Row> {
        let mut rows = vec![Row::Header(ON_THIS_PC)];
        rows.extend(CATALOG.map(|spec| Row::Item(Item::Local(spec))));
        rows.push(Row::Item(Item::LocalServer));
        rows.push(Row::Header(ONLINE));
        rows.extend([Item::ChatGpt, Item::OpenAi, Item::Anthropic, Item::OpenCode].map(Row::Item));
        rows.push(Row::Header(NONE));
        rows.push(Row::Item(Item::Off));
        rows
    }

    /// The second line of a list entry.
    pub fn subtitle(&self, item: Item) -> String {
        match item {
            Item::Local(spec) => {
                if let Some(download) = &self.download
                    && download.model == spec.name
                {
                    return format!("Downloading · {}%", download.percent);
                }
                let missing = download_bytes(spec, self.on_disk(spec));
                if missing == 0 {
                    "Downloaded".to_owned()
                } else {
                    format!(
                        "{} · needs {} free",
                        gigabytes(missing),
                        gigabytes(spec.min_available)
                    )
                }
            }
            Item::LocalServer => "Ollama, LM Studio".to_owned(),
            Item::ChatGpt => "Your ChatGPT plan".to_owned(),
            Item::OpenAi | Item::Anthropic => "Your API key".to_owned(),
            Item::OpenCode => "Your OpenCode key".to_owned(),
            Item::Off => "Built-in rules only".to_owned(),
        }
    }

    /// The inputs the picked entry shows. Only that provider's own.
    pub fn fields(&self) -> Vec<Field> {
        match self.picked {
            Item::Local(_) | Item::ChatGpt | Item::Off => Vec::new(),
            Item::LocalServer => vec![Field::Address, Field::Model],
            Item::OpenAi => vec![Field::Address, Field::Model, Field::Key],
            Item::Anthropic => vec![Field::Model, Field::Key],
            Item::OpenCode if self.opencode_signed_in => Vec::new(),
            Item::OpenCode => vec![Field::Key],
        }
    }

    /// The heading over the picked entry's detail.
    pub fn detail_title(&self) -> &'static str {
        self.picked.detail_title()
    }

    /// Where the picked entry sends what Howl asks it.
    pub fn where_line(&self) -> String {
        match self.picked {
            Item::Local(_) => "Runs on this PC · nothing leaves the PC".to_owned(),
            Item::LocalServer => match accepted_server(&self.address) {
                Some(server) if is_local_server_url(&self.address) => {
                    format!("Sent to {server} on this PC · nothing leaves the PC")
                }
                _ => "Howl only connects to a model server on this PC.".to_owned(),
            },
            Item::ChatGpt => "Sent to OpenAI · counts toward your ChatGPT plan".to_owned(),
            Item::OpenAi => match accepted_server(&self.address) {
                Some(server) if is_local_server_url(&self.address) => {
                    format!("Sent to {server} on this PC · nothing leaves the PC")
                }
                Some(server) => format!("Sent to {server} with your key · its charges apply"),
                None => "Enter an address Howl can use.".to_owned(),
            },
            Item::Anthropic => "Sent to Anthropic with your key · its charges apply".to_owned(),
            Item::OpenCode => "Sent to OpenCode with your key · its charges apply".to_owned(),
            Item::Off => {
                if self.in_use().item.is_some() {
                    // Something is on right now: say what pressing the button does.
                    "Turn models off: nothing will be sent anywhere.".to_owned()
                } else {
                    "No model is on. Nothing is sent anywhere.".to_owned()
                }
            }
        }
    }

    /// The local model's state in the detail pane.
    pub fn local_note(&self, spec: &'static ModelSpec) -> String {
        if let Some(download) = &self.download
            && download.model == spec.name
        {
            return format!("Downloading {}.", spec.name);
        }
        if !self.is_downloaded(spec) {
            return format!(
                "Not downloaded. Using it needs a {} download and {} free.",
                gigabytes(download_bytes(spec, self.on_disk(spec))),
                gigabytes(spec.min_available)
            );
        }
        if self.in_use().item == Some(Item::Local(spec)) {
            format!("On. {} is downloaded and runs only on this PC.", spec.name)
        } else {
            "Downloaded. Ready to use.".to_owned()
        }
    }

    /// The label of an input the picked entry shows.
    pub fn field_label(&self, field: Field) -> &'static str {
        match field {
            Field::Key => self.key_label,
            other => other.label(),
        }
    }

    /// Whether no model is on at all: models.json says Off and the local model is off.
    pub fn models_are_off(&self) -> bool {
        self.settings == ModelSettings::Off && !self.local.enabled
    }

    /// Whether the picked entry is the one in use.
    pub fn picked_is_in_use(&self) -> bool {
        self.in_use().item == Some(self.picked)
    }

    /// The one primary action, or `None` when there is nothing to do:
    /// the entry is in use, or a sign-in or another model's download is running.
    pub fn primary(&self) -> Option<Primary> {
        if self.busy {
            return None;
        }
        let action = |press, label: &str| Primary {
            press,
            label: label.to_owned(),
        };
        Some(match self.picked {
            Item::Off if self.models_are_off() => return None,
            Item::Off => action(Press::TurnOff, "Turn models off"),
            Item::Local(spec) => {
                if let Some(download) = &self.download {
                    if download.model == spec.name {
                        return Some(action(Press::CancelDownload, "Cancel download"));
                    }
                    return None;
                }
                if self.picked_is_in_use() {
                    return None;
                }
                let missing = download_bytes(spec, self.on_disk(spec));
                if missing > 0 {
                    action(Press::Download, &format!("Download {}", gigabytes(missing)))
                } else {
                    action(Press::UseModel, "Use this model")
                }
            }
            Item::ChatGpt if self.chatgpt.is_none() => {
                action(Press::SignInChatGpt, "Sign in with ChatGPT")
            }
            Item::OpenCode if !self.opencode_signed_in => {
                action(Press::SignInOpenCode, "Sign in with OpenCode")
            }
            _ if self.picked_is_in_use() => return None,
            _ => action(Press::UseModel, "Use this model"),
        })
    }

    /// Whether pressing `press` in this state leads somewhere: never a button
    /// that would only fail.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn can_press(&self, press: Press) -> bool {
        match press {
            Press::UseModel => self.picked != Item::Off && !self.picked_is_in_use(),
            Press::SignInChatGpt => self.picked == Item::ChatGpt && self.chatgpt.is_none(),
            Press::SignInOpenCode => self.picked == Item::OpenCode && !self.opencode_signed_in,
            Press::Download => {
                matches!(self.picked, Item::Local(spec) if !self.is_downloaded(spec))
                    && self.download.is_none()
            }
            Press::CancelDownload => self.download.as_ref().is_some_and(
                |download| matches!(self.picked, Item::Local(spec) if download.model == spec.name),
            ),
            Press::TurnOff => !self.models_are_off(),
        }
    }

    /// What the line beside the primary button says when there is no button.
    pub fn state_line(&self) -> String {
        if self.busy {
            return "Signing in…".to_owned();
        }
        if let Some(download) = &self.download
            && !matches!(self.picked, Item::Local(spec) if download.model == spec.name)
        {
            return format!("Downloading {}…", download.model);
        }
        if self.picked == Item::Off && self.models_are_off() {
            return "Models are off".to_owned();
        }
        if self.picked_is_in_use() {
            return IN_USE.to_owned();
        }
        String::new()
    }
}

const LINK_ID: usize = 2120;

/// The small text actions beside the primary button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Secondary {
    ForgetKey,
    SignOut,
    WhatIsSent,
}

impl Secondary {
    const ALL: [Self; 3] = [Self::ForgetKey, Self::SignOut, Self::WhatIsSent];

    fn link_id(self) -> usize {
        LINK_ID
            + match self {
                Self::ForgetKey => 0,
                Self::SignOut => 1,
                Self::WhatIsSent => 2,
            }
    }

    fn from_link_id(id: usize) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.link_id() == id)
    }
}

/// A text action as the window shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub secondary: Secondary,
    pub label: String,
}

impl View {
    /// The text actions for the picked entry: a way to undo a saved key or
    /// sign-in, and always what would be sent.
    pub fn links(&self) -> Vec<Link> {
        let mut links = Vec::new();
        match self.picked {
            Item::OpenCode if self.opencode_signed_in => links.push(Link {
                secondary: Secondary::SignOut,
                label: "Sign out".to_owned(),
            }),
            Item::OpenAi | Item::Anthropic if self.saved_key => links.push(Link {
                secondary: Secondary::ForgetKey,
                label: "Forget key".to_owned(),
            }),
            _ => {}
        }
        links.push(Link {
            secondary: Secondary::WhatIsSent,
            label: "What is sent?".to_owned(),
        });
        links
    }
}

/// The action a link button sends, if that action is still shown.
fn link_click(view: &View, id: usize) -> Option<Secondary> {
    let action = Secondary::from_link_id(id)?;
    view.links()
        .iter()
        .any(|link| link.secondary == action)
        .then_some(action)
}

/// A rectangle in physical pixels, in the picker's client area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(self) -> i32 {
        self.right - self.left
    }

    pub fn height(self) -> i32 {
        self.bottom - self.top
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }

    fn row(left: i32, top: i32, right: i32, height: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom: top + height,
        }
    }
}

/// The list is this wide (96-dpi units): the longest model name and its In use tag fit.
pub const LIST_WIDTH: i32 = 304;
/// The narrowest list before it gives room to the detail pane.
const LIST_MIN: i32 = 140;
/// The narrowest the detail pane is kept in a tight window.
const DETAIL_MIN: i32 = 240;
const LIST_PAD: i32 = 8;
const GROUP_ROW: i32 = 26;
/// A row, sized so the whole list fits the pane at 100, 125 and 150%.
const ITEM_ROW: i32 = 36;
/// Where a row's title starts, and the room its In use tag takes (96-dpi units).
pub const ROW_ICON_LEFT: i32 = 30;
pub const ROW_PAD_RIGHT: i32 = 8;
#[cfg_attr(not(test), allow(dead_code))]
pub const IN_USE_TAG: i32 = 46;
const DETAIL_PAD: i32 = 16;
const FIELD_GAP: i32 = 6;
const FIELD_HEIGHT: i32 = 28;
const LABEL_HEIGHT: i32 = 14;
const LINE_HEIGHT: i32 = 18;
const ACTION_HEIGHT: i32 = 36;
const IN_USE_ROW: i32 = 24;
const LINK_ROW: i32 = 24;
/// One wheel notch, as Windows sends it.
pub const WHEEL_NOTCH: i32 = 120;

/// A conservative width for `text` in a `px` font, as a percentage of the font
/// size per character. Used to reserve rows before GDI measures the text.
fn text_px(dpi: i32, px: i32, percent: i32, text: &str) -> i32 {
    scale(dpi, (text.chars().count() as i32 * px * percent + 99) / 100)
}

/// Vertical spacing (96-dpi units) that tightens when the window is shorter
/// than the full layout needs.
#[derive(Clone, Copy)]
struct Spacing {
    pad: i32,
    in_use_gap: i32,
    title_gap: i32,
    divider_gap: i32,
    where_gap: i32,
    where_extra: i32,
    field_top_gap: i32,
    field_gap: i32,
    progress_text_gap: i32,
    band_gap_top: i32,
    band_gap_bottom: i32,
    primary_gap: i32,
    link_gap: i32,
    action_row_gap: i32,
    link_row: i32,
    collapse_progress: bool,
    compact: bool,
}

const NORMAL: Spacing = Spacing {
    pad: DETAIL_PAD,
    in_use_gap: 12,
    title_gap: 8,
    divider_gap: 10,
    where_gap: 4,
    where_extra: 4,
    field_top_gap: FIELD_GAP,
    field_gap: FIELD_GAP,
    progress_text_gap: 4,
    band_gap_top: 6,
    band_gap_bottom: 6,
    primary_gap: 16,
    link_gap: 12,
    action_row_gap: 4,
    link_row: LINK_ROW,
    collapse_progress: false,
    compact: false,
};

const COMPACT: Spacing = Spacing {
    pad: 6,
    in_use_gap: 8,
    title_gap: 2,
    divider_gap: 4,
    where_gap: 1,
    where_extra: 0,
    field_top_gap: 1,
    field_gap: 1,
    progress_text_gap: 1,
    band_gap_top: 4,
    band_gap_bottom: 1,
    primary_gap: 8,
    link_gap: 6,
    action_row_gap: 1,
    link_row: 20,
    collapse_progress: true,
    compact: true,
};

/// How far to scroll for a wheel `delta`: a high-resolution wheel or a
/// touchpad sends less than a notch at a time, so the rest is kept in `rest`
/// for the next event instead of being divided away.
pub fn wheel_lines(delta: i32, rest: &mut i32, line: i32) -> i32 {
    *rest += delta;
    let notches = *rest / WHEEL_NOTCH;
    *rest -= notches * WHEEL_NOTCH;
    notches * line
}

/// An estimate of the lines `text` takes in `width` at `dpi`, used to reserve
/// room before anything is drawn. Drawing only ever breaks inside that room.
pub fn wrapped_lines(dpi: i32, width: i32, text: &str) -> i32 {
    // A wide average, so a long address is never given too little room.
    let per_line = (width / scale(dpi, 8)).max(1) as usize;
    let mut lines = 1;
    let mut used = 0;
    for word in text.split_whitespace() {
        let length = word.chars().count();
        if used > 0 && used + 1 + length <= per_line {
            used += 1 + length;
        } else if used > 0 || length > per_line {
            lines += 1;
            used = length;
        } else {
            used = length;
        }
    }
    lines
}

/// Where everything in the picker goes, in physical pixels.
#[derive(Clone, Debug)]
pub struct Layout {
    pub list: Rect,
    pub detail: Rect,
    /// Every list line, with the scroll offset applied.
    pub rows: Vec<(Row, Rect)>,
    /// The full height of the list's lines, for scrolling.
    pub content_height: i32,
    pub in_use: Rect,
    /// The in-use label's row; the whole band when all three fit on one row.
    pub in_use_label: Rect,
    /// Where the in-use name draws (wrapped onto its own row when narrow).
    pub in_use_name: Rect,
    /// The row the badge draws in, right-aligned.
    pub in_use_badge: Rect,
    /// The note under the name, when the in-use model needs one.
    pub in_use_note: Rect,
    pub title: Rect,
    pub divider: Rect,
    pub where_line: Rect,
    pub fields: Vec<(Field, Rect)>,
    pub note: Rect,
    pub progress: Rect,
    pub progress_text: Rect,
    pub message: Rect,
    /// The bottom row: the primary button, then the links.
    pub actions: Rect,
    /// The links moved onto a second row under the primary button.
    pub actions_wrapped: bool,
    /// The compact spacing was used to fit a short window.
    pub compact: bool,
}

/// The box a button's label is drawn in: the button, inset by equal padding.
pub fn label_box(rect: Rect, dpi: i32) -> Rect {
    let pad = scale(dpi, 12);
    Rect {
        left: rect.left + pad,
        right: rect.right - pad,
        ..rect
    }
}

/// One 96-dpi value in the window's DPI.
pub fn scale(dpi: i32, value: i32) -> i32 {
    (value * dpi + 48) / 96
}

/// Whether the picked entry says anything under its fields.
fn note_shown(view: &View) -> bool {
    matches!(view.picked, Item::Local(_) | Item::ChatGpt | Item::OpenCode)
        || !view.key_note.is_empty()
}

/// The width the action buttons and links need on one row.
fn actions_need(dpi: i32, view: &View, spacing: &Spacing) -> i32 {
    let s = |value: i32| scale(dpi, value);
    let mut need = 0;
    if let Some(primary) = view.primary() {
        need += text_px(dpi, 14, 58, &primary.label) + s(28);
        need += s(spacing.primary_gap);
    }
    for (index, link) in view.links().iter().enumerate() {
        if index > 0 {
            need += s(spacing.link_gap);
        }
        need += text_px(dpi, 14, 58, &link.label) + s(8);
    }
    need
}

/// Lay the picker out for a client of `width` by `height` at `dpi`.
pub fn layout(width: i32, height: i32, dpi: i32, view: &View, scroll: i32) -> Layout {
    let normal = layout_with(width, height, dpi, view, scroll, &NORMAL);
    let line = scale(dpi, LINE_HEIGHT);
    let band = normal.note.height() + normal.message.height();
    let needed_band = if !view.message.is_empty() || note_shown(view) {
        2 * line
    } else {
        line
    };
    if normal.progress_text.bottom <= normal.actions.top && band >= needed_band {
        normal
    } else {
        layout_with(width, height, dpi, view, scroll, &COMPACT)
    }
}

fn layout_with(
    width: i32,
    height: i32,
    dpi: i32,
    view: &View,
    scroll: i32,
    spacing: &Spacing,
) -> Layout {
    let s = |value: i32| scale(dpi, value);
    let list_cap = s(LIST_WIDTH);
    let detail_min = s(DETAIL_MIN);
    let list_min = s(LIST_MIN);
    let list_width = if width >= detail_min + list_min {
        list_cap.min(width - detail_min)
    } else {
        // Too narrow for the detail minimum: keep the old share of the width.
        list_cap.min(width * 3 / 5)
    };
    let list = Rect {
        left: 0,
        top: 0,
        right: list_width,
        bottom: height,
    };
    let detail = Rect {
        left: list_width,
        top: 0,
        right: width,
        bottom: height,
    };

    let pad = s(LIST_PAD);
    let mut rows = Vec::new();
    let mut top = pad - scroll;
    for row in view.rows() {
        let row_height = match row {
            Row::Header(_) => s(GROUP_ROW),
            Row::Item(_) => s(ITEM_ROW),
        };
        rows.push((row, Rect::row(pad, top, list_width - pad, row_height)));
        top += row_height;
    }
    let content_height = top + scroll + pad;

    let inner = Rect {
        left: detail.left + s(spacing.pad),
        top: s(spacing.pad),
        right: detail.right - s(spacing.pad),
        bottom: height - s(spacing.pad),
    };
    let line = s(LINE_HEIGHT);
    // The in-use line keeps the label and badge readable. When the name does
    // not fit beside them it takes its own row, and the badge a row of its own
    // only when the window is narrower still.
    let header = view.in_use();
    let gap = s(spacing.in_use_gap);
    let label_width = text_px(dpi, 13, 50, IN_USE);
    let badge_width = text_px(dpi, 12, 50, view.privacy()) + s(22);
    let name_width = text_px(dpi, 14, 55, &header.name);
    let row = s(IN_USE_ROW);
    let one_row = label_width + gap + name_width + badge_width <= inner.width();
    let two_rows = !one_row && label_width + gap + badge_width <= inner.width();
    let mut in_use_height = row;
    if !one_row {
        in_use_height += line;
    }
    if !one_row && !two_rows {
        in_use_height += line;
    }
    let rows_bottom = inner.top + in_use_height;
    let mut in_use_label = Rect::row(inner.left, inner.top, inner.right, row);
    let in_use_badge = if one_row || two_rows {
        Rect {
            left: inner.right - badge_width,
            top: inner.top,
            right: inner.right,
            bottom: inner.top + row,
        }
    } else {
        Rect::row(inner.left, rows_bottom - line, inner.right, line)
    };
    let in_use_name = if one_row {
        Rect {
            left: inner.left + label_width + gap,
            top: inner.top,
            right: inner.right - badge_width,
            bottom: inner.top + row,
        }
    } else {
        Rect::row(inner.left, inner.top + row, inner.right, line)
    };
    let in_use_note = if header.explains {
        Rect::row(inner.left, rows_bottom, inner.right, line)
    } else {
        Rect::row(inner.left, rows_bottom, inner.right, 0)
    };
    let in_use = Rect::row(
        inner.left,
        inner.top,
        inner.right,
        in_use_note.bottom - inner.top,
    );
    if one_row {
        // As before: on one line the label centres over the whole band.
        in_use_label = Rect::row(
            inner.left,
            inner.top,
            inner.right,
            in_use.bottom - inner.top,
        );
    }
    let title = Rect::row(
        inner.left,
        in_use.bottom + s(spacing.title_gap),
        inner.right,
        s(26),
    );
    let divider = Rect {
        left: inner.left,
        top: in_use.bottom + s(spacing.divider_gap),
        right: inner.right,
        bottom: in_use.bottom + s(spacing.divider_gap + 1),
    };
    // The where line gets the room its text needs, so it never runs into the
    // first field's label.
    let where_text = view.where_line();
    let where_height =
        wrapped_lines(dpi, inner.width(), &where_text) * line + s(spacing.where_extra);
    let where_line = Rect::row(
        inner.left,
        title.bottom + s(spacing.where_gap),
        inner.right,
        where_height,
    );
    let actions_wrapped =
        view.primary().is_some() && actions_need(dpi, view, spacing) > inner.width();
    let actions_height = s(ACTION_HEIGHT)
        + if actions_wrapped {
            s(spacing.action_row_gap) + s(spacing.link_row)
        } else {
            0
        };
    let actions = Rect::row(
        inner.left,
        inner.bottom - actions_height,
        inner.right,
        actions_height,
    );
    // Each field keeps the label drawn above it, so labels and boxes never
    // share a band.
    let mut fields = Vec::new();
    let mut field_top = where_line.bottom + s(spacing.field_top_gap);
    for field in view.fields() {
        field_top += s(LABEL_HEIGHT);
        fields.push((
            field,
            Rect::row(inner.left, field_top, inner.right, s(FIELD_HEIGHT)),
        ));
        field_top += s(FIELD_HEIGHT) + s(spacing.field_gap);
    }
    let collapsed = spacing.collapse_progress && view.download.is_none();
    let progress = Rect::row(
        inner.left,
        field_top,
        inner.right,
        if collapsed { 0 } else { s(6) },
    );
    let progress_text_top = progress.bottom
        + if collapsed {
            0
        } else {
            s(spacing.progress_text_gap)
        };
    let progress_text = Rect::row(
        inner.left,
        progress_text_top,
        inner.right,
        if collapsed { 0 } else { s(16) },
    );
    // One band for the note and the message. When both want a line and only
    // one fits, the message wins: it is the latest word on what happened.
    let band_top = progress_text.bottom + s(spacing.band_gap_top);
    let band_bottom = (actions.top - s(spacing.band_gap_bottom)).max(band_top);
    let band = band_bottom - band_top;
    let has_message = !view.message.is_empty();
    let note_height = if has_message {
        if band >= 2 * line { line } else { 0 }
    } else {
        (band / line).clamp(0, 2) * line
    };
    let note = Rect::row(inner.left, band_top, inner.right, note_height);
    let message = Rect {
        left: inner.left,
        top: note.bottom,
        right: inner.right,
        bottom: band_bottom,
    };
    Layout {
        list,
        detail,
        rows,
        content_height,
        in_use,
        in_use_label,
        in_use_name,
        in_use_badge,
        in_use_note,
        title,
        divider,
        where_line,
        fields,
        note,
        progress,
        progress_text,
        message,
        actions,
        actions_wrapped,
        compact: spacing.compact,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::{Choice, choose};

    fn downloaded() -> OnDisk {
        OnDisk {
            runtime: true,
            model: true,
        }
    }

    fn nothing() -> OnDisk {
        OnDisk {
            runtime: false,
            model: false,
        }
    }

    fn local_view() -> View {
        View {
            local: LocalSettings {
                enabled: true,
                model: "Qwen3.5-4B".to_owned(),
            },
            on_disk: vec![downloaded(); CATALOG.len()],
            ..View::default()
        }
    }

    /// The list entry the planner's real choice stands for.
    fn chosen(choice: &Choice) -> Option<Item> {
        match choice {
            Choice::Cloud(settings) => Some(Item::of(settings)),
            Choice::Local(spec) => Some(Item::Local(spec)),
            Choice::None(_) => None,
        }
    }

    #[test]
    fn models_window_shows_one_in_use_line() {
        // The owner's screenshot: a model server on this PC saved, and the local
        // model also ticked. Only one of them plans tasks, and it is the server.
        let mut view = local_view();
        view.settings = ModelSettings::Local {
            url: "http://127.0.0.1:11434/v1".to_owned(),
            model: "qwen3.5:4b".to_owned(),
        };
        let line = view.in_use();
        assert_eq!(line.item, Some(Item::LocalServer));
        assert_eq!(line.name, "qwen3.5:4b");
        let marked: Vec<Item> = Item::all()
            .into_iter()
            .filter(|item| view.in_use().item == Some(*item))
            .collect();
        assert_eq!(
            marked,
            vec![Item::LocalServer],
            "exactly one row says In use"
        );

        // The line is what the planner will use, over a table of states.
        let providers = [
            ModelSettings::Off,
            ModelSettings::ChatGpt {
                account: "account".to_owned(),
                model: "gpt-5-mini".to_owned(),
            },
            ModelSettings::OpenAiCompatible {
                base_url: "https://api.openai.com/v1".to_owned(),
                model: "gpt-5-mini".to_owned(),
            },
            ModelSettings::Anthropic {
                model: "claude-haiku-4-5".to_owned(),
            },
            ModelSettings::Local {
                url: "http://127.0.0.1:11434/v1".to_owned(),
                model: "qwen3.5:4b".to_owned(),
            },
            ModelSettings::OpenCode {
                model: "kimi-k3".to_owned(),
                go: true,
            },
        ];
        for settings in providers {
            for enabled in [false, true] {
                for ready in [false, true] {
                    let mut view = View {
                        settings: settings.clone(),
                        ..View::default()
                    };
                    view.local.enabled = enabled;
                    view.on_disk =
                        vec![if ready { downloaded() } else { nothing() }; CATALOG.len()];
                    let choice = choose(Ok(settings.clone()), view.local.active(), |_| {
                        if ready {
                            Ok(())
                        } else {
                            Err(local_not_ready())
                        }
                    });
                    assert_eq!(
                        view.in_use().item,
                        chosen(&choice),
                        "{settings:?} local {enabled} ready {ready}"
                    );
                }
            }
        }
        // A models.json that cannot be read: the planner runs nothing, and
        // the window says nothing is in use, whatever is on disk.
        let mut view = local_view();
        view.settings_error = true;
        let choice = choose(
            Err(howlpc::brain::models::ModelFailure::InvalidSettings),
            view.local.active(),
            |_| Ok(()),
        );
        assert_eq!(
            view.in_use().item,
            chosen(&choice),
            "an unreadable models.json"
        );
    }

    fn local_not_ready() -> howlpc::llm::LocalModelError {
        howlpc::llm::LocalModelError::NotDownloaded {
            item: "Qwen3.5-4B".to_owned(),
        }
    }

    #[test]
    fn picking_a_provider_shows_only_its_fields() {
        let view = View::default();
        let expected = [
            (Item::Local(CATALOG[0]), vec![]),
            (Item::LocalServer, vec![Field::Address, Field::Model]),
            (Item::ChatGpt, vec![]),
            (Item::OpenAi, vec![Field::Address, Field::Model, Field::Key]),
            (Item::Anthropic, vec![Field::Model, Field::Key]),
            (Item::OpenCode, vec![Field::Key]),
            (Item::Off, vec![]),
        ];
        for (item, fields) in expected {
            let view = View {
                picked: item,
                ..view.clone()
            };
            assert_eq!(view.fields(), fields, "{item:?}");
        }
        // One provider's fields are never another's.
        let openai = View {
            picked: Item::OpenAi,
            ..view.clone()
        };
        assert!(!openai.fields().is_empty());
        for item in [Item::ChatGpt, Item::Anthropic, Item::LocalServer] {
            let view = View {
                picked: item,
                ..view.clone()
            };
            if item == Item::Anthropic {
                assert!(!view.fields().contains(&Field::Address));
            } else {
                assert!(!view.fields().contains(&Field::Key), "{item:?}");
            }
        }
        // Signed in to OpenCode, its key field goes too.
        let signed_in = View {
            picked: Item::OpenCode,
            opencode_signed_in: true,
            ..view
        };
        assert!(signed_in.fields().is_empty());
    }

    #[test]
    fn every_link_sends_the_action_its_label_names() {
        type LinkExpectation = (&'static str, Secondary);
        let cases: [(&str, View, &[LinkExpectation]); 5] = [
            (
                "local model picked",
                View {
                    picked: Item::Local(CATALOG[0]),
                    ..View::default()
                },
                &[("What is sent?", Secondary::WhatIsSent)],
            ),
            (
                "OpenAI-compatible with a saved key",
                View {
                    picked: Item::OpenAi,
                    saved_key: true,
                    ..View::default()
                },
                &[
                    ("Forget key", Secondary::ForgetKey),
                    ("What is sent?", Secondary::WhatIsSent),
                ],
            ),
            (
                "Anthropic with a saved key",
                View {
                    picked: Item::Anthropic,
                    saved_key: true,
                    ..View::default()
                },
                &[
                    ("Forget key", Secondary::ForgetKey),
                    ("What is sent?", Secondary::WhatIsSent),
                ],
            ),
            (
                "OpenCode signed in",
                View {
                    picked: Item::OpenCode,
                    opencode_signed_in: true,
                    ..View::default()
                },
                &[
                    ("Sign out", Secondary::SignOut),
                    ("What is sent?", Secondary::WhatIsSent),
                ],
            ),
            (
                "provider without a saved key",
                View {
                    picked: Item::OpenAi,
                    saved_key: false,
                    ..View::default()
                },
                &[("What is sent?", Secondary::WhatIsSent)],
            ),
        ];
        let mut wrong = Vec::new();
        for (name, view, expected) in cases {
            let links = view.links();
            let drawn: Vec<&str> = links.iter().map(|link| link.label.as_str()).collect();
            let labels: Vec<&str> = expected.iter().map(|(label, _)| *label).collect();
            assert_eq!(drawn, labels, "{name}: links drawn");
            for (label, action) in expected {
                let Some(link) = links.iter().find(|link| link.label == *label) else {
                    wrong.push(format!("{name}: missing link {label:?}"));
                    continue;
                };
                if link.secondary != *action {
                    wrong.push(format!(
                        "{name}: label {label:?} is bound to {:?}, expected {action:?}",
                        link.secondary
                    ));
                    continue;
                }
                let sent = link_click(&view, link.secondary.link_id());
                if sent != Some(*action) {
                    wrong.push(format!(
                        "{name}: clicking {label:?} (id {}) sends {sent:?}, expected {action:?}",
                        link.secondary.link_id()
                    ));
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "wrong link actions:\n{}",
            wrong.join("\n")
        );
    }

    #[test]
    fn a_link_action_no_longer_shown_ignores_clicks() {
        let no_key = View {
            picked: Item::OpenAi,
            saved_key: false,
            ..View::default()
        };
        assert_eq!(link_click(&no_key, Secondary::ForgetKey.link_id()), None);
        assert_eq!(
            link_click(&no_key, Secondary::WhatIsSent.link_id()),
            Some(Secondary::WhatIsSent)
        );
        assert_eq!(link_click(&no_key, usize::MAX), None);

        let signed_out = View {
            picked: Item::OpenCode,
            opencode_signed_in: false,
            ..View::default()
        };
        assert_eq!(link_click(&signed_out, Secondary::SignOut.link_id()), None);
    }

    #[test]
    fn held_what_is_sent_keeps_its_action_after_opencode_sign_in_completes() {
        let before = View {
            picked: Item::OpenCode,
            opencode_signed_in: false,
            ..View::default()
        };
        let held = before
            .links()
            .into_iter()
            .find(|link| link.secondary == Secondary::WhatIsSent)
            .expect("What is sent? is shown before signing in");
        let after = View {
            picked: Item::OpenCode,
            opencode_signed_in: true,
            ..before
        };
        assert_eq!(
            link_click(&after, held.secondary.link_id()),
            Some(Secondary::WhatIsSent)
        );
    }

    #[test]
    fn no_button_is_shown_disabled() {
        let providers = [
            ModelSettings::Off,
            ModelSettings::ChatGpt {
                account: "account".to_owned(),
                model: "gpt-5-mini".to_owned(),
            },
            ModelSettings::OpenAiCompatible {
                base_url: "https://api.openai.com/v1".to_owned(),
                model: "gpt-5-mini".to_owned(),
            },
            ModelSettings::Local {
                url: "http://127.0.0.1:11434/v1".to_owned(),
                model: "qwen3.5:4b".to_owned(),
            },
            ModelSettings::OpenCode {
                model: "kimi-k3".to_owned(),
                go: false,
            },
        ];
        let mut states = 0;
        for settings in providers {
            for ready in [false, true] {
                for chatgpt in [false, true] {
                    for opencode in [false, true] {
                        for busy in [false, true] {
                            for running in [false, true] {
                                for item in Item::all() {
                                    let view = View {
                                        settings: settings.clone(),
                                        chatgpt: chatgpt.then(|| "me@example.com".to_owned()),
                                        opencode_signed_in: opencode,
                                        busy,
                                        download: running.then(|| Download {
                                            model: CATALOG[0].name,
                                            percent: 46,
                                            done: 966_000_000,
                                            total: 2_100_000_000,
                                        }),
                                        on_disk: vec![
                                            if ready { downloaded() } else { nothing() };
                                            CATALOG.len()
                                        ],
                                        picked: item,
                                        ..View::default()
                                    };
                                    states += 1;
                                    match view.primary() {
                                        Some(primary) => {
                                            assert!(
                                                view.can_press(primary.press),
                                                "{item:?} {settings:?}: {primary:?}"
                                            );
                                            let words = primary.label.split_whitespace().count();
                                            assert!(
                                                (1..=4).contains(&words)
                                                    && !primary.label.is_empty(),
                                                "{:?}",
                                                primary.label
                                            );
                                        }
                                        None => assert!(
                                            !view.state_line().is_empty(),
                                            "{item:?} {settings:?}: no button and no line"
                                        ),
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(states > 500, "{states}");
    }

    #[test]
    fn local_model_on_says_nothing_leaves_this_pc() {
        let view = local_view();
        assert_eq!(view.privacy(), "Nothing leaves this PC");
        assert!(view.is_private());
        // A model server on this PC is private too, and so is a loopback key service.
        for settings in [
            ModelSettings::Local {
                url: "http://127.0.0.1:11434/v1".to_owned(),
                model: "qwen3.5:4b".to_owned(),
            },
            ModelSettings::OpenAiCompatible {
                base_url: "http://127.0.0.1:8080/v1".to_owned(),
                model: "tiny".to_owned(),
            },
            ModelSettings::Off,
        ] {
            let view = View {
                settings,
                ..local_view()
            };
            assert_eq!(view.privacy(), "Nothing leaves this PC");
        }
    }

    #[test]
    fn a_cloud_provider_says_goes_online() {
        let cloud = [
            ModelSettings::ChatGpt {
                account: "account".to_owned(),
                model: "gpt-5-mini".to_owned(),
            },
            ModelSettings::OpenAiCompatible {
                base_url: "https://api.openai.com/v1".to_owned(),
                model: "gpt-5-mini".to_owned(),
            },
            ModelSettings::Anthropic {
                model: "claude-haiku-4-5".to_owned(),
            },
            ModelSettings::OpenCode {
                model: "kimi-k3".to_owned(),
                go: true,
            },
        ];
        for settings in cloud {
            // Even with the local model on: the provider is the one in use.
            let view = View {
                settings,
                ..local_view()
            };
            assert_eq!(view.privacy(), "Goes online");
            assert!(!view.is_private());
        }
    }

    #[test]
    fn download_progress_reads_percent_and_gigabytes() {
        let download = Download {
            model: CATALOG[0].name,
            percent: 46,
            done: 966_000_000,
            total: 2_100_000_000,
        };
        assert_eq!(download.detail(), "46% · 0.9 of 2.0 GB");
        let view = View {
            picked: Item::Local(CATALOG[0]),
            download: Some(download),
            ..View::default()
        };
        assert_eq!(
            view.primary(),
            Some(Primary {
                press: Press::CancelDownload,
                label: "Cancel download".to_owned()
            })
        );
        assert_eq!(view.subtitle(Item::Local(CATALOG[0])), "Downloading · 46%");
    }

    #[test]
    fn the_full_layout_is_unchanged_at_each_scale() {
        let mut cloud = local_view();
        cloud.picked = Item::OpenAi;
        cloud.address = "https://api.openai.com/v1".to_owned();
        cloud.saved_key = true;
        for dpi in [96, 120, 144, 192] {
            let layout = layout(scale(dpi, 712), scale(dpi, 420), dpi, &cloud, 0);
            assert!(!layout.compact, "{dpi}");
            assert!(!layout.actions_wrapped, "{dpi}");
            assert_eq!(layout.list.width(), scale(dpi, LIST_WIDTH), "{dpi}");
            assert_eq!(layout.in_use.height(), scale(dpi, 24), "{dpi}");
            assert_eq!(layout.actions.height(), scale(dpi, ACTION_HEIGHT), "{dpi}");
            assert!(
                layout.in_use_name.right <= layout.in_use_badge.left,
                "{dpi}"
            );
        }
    }

    #[test]
    fn the_layout_scales_with_dpi_and_stays_inside_the_panel() {
        let view = View {
            picked: Item::OpenAi,
            ..View::default()
        };
        // The window is 712x420 at 96 dpi and the same physical size times the DPI.
        let at = |dpi| layout(scale(dpi, 712), scale(dpi, 420), dpi, &view, 0);
        let (at_96, at_120, at_144) = (at(96), at(120), at(144));
        assert_eq!(at_96.list.width(), LIST_WIDTH);
        assert_eq!(at_120.list.width(), 380, "125%");
        assert_eq!(at_144.list.width(), 456, "150%");
        for (layout, dpi) in [(&at_96, 96), (&at_120, 120), (&at_144, 144)] {
            for (_, row) in &layout.rows {
                assert!(row.left >= layout.list.left, "{dpi}");
                assert!(row.right <= layout.list.right, "{dpi}");
            }
            assert_eq!(layout.fields.len(), 3, "{dpi}");
            for (_, field) in &layout.fields {
                assert!(field.left >= layout.detail.left, "{dpi}");
                assert!(field.right <= layout.detail.right, "{dpi}");
            }
            assert!(layout.actions.bottom <= layout.detail.bottom, "{dpi}");
            assert!(layout.actions.top >= layout.message.bottom, "{dpi}");
            assert!(
                layout.rows.last().unwrap().1.bottom <= layout.content_height,
                "{dpi}"
            );
        }
        // A window too narrow for the list keeps the detail usable.
        let narrow = layout(300, 420, 96, &view, 0);
        assert_eq!(narrow.list.width(), 180);
        // Scrolling moves the lines up by the offset and keeps the full height.
        let scrolled = layout(712, 420, 96, &view, 36);
        assert_eq!(at_96.rows[0].1.top - scrolled.rows[0].1.top, 36);
        assert_eq!(at_96.content_height, scrolled.content_height);
    }

    #[test]
    fn the_divider_stays_above_the_title_in_every_layout() {
        let mut cloud = local_view();
        cloud.picked = Item::OpenAi;
        cloud.address = "https://api.openai.com/v1".to_owned();
        cloud.saved_key = true;
        cloud.key_note = "A key is saved for this address.".to_owned();
        cloud.message = "The key could not be saved: it was refused.".to_owned();
        let local_not_downloaded = View {
            local: LocalSettings {
                enabled: true,
                model: CATALOG[0].name.to_owned(),
            },
            picked: Item::Local(CATALOG[0]),
            ..View::default()
        };
        let views = [local_view(), local_not_downloaded, cloud];
        let sizes = [(712, 420), (712, 360), (712, 332), (464, 354)];
        let mut saw_normal = [false; 4];
        let mut saw_compact = [false; 4];
        for (index, dpi) in [96, 120, 144, 192].into_iter().enumerate() {
            for view in &views {
                for (width, height) in sizes {
                    let layout = layout(scale(dpi, width), scale(dpi, height), dpi, view, 0);
                    if layout.compact {
                        saw_compact[index] = true;
                    } else {
                        saw_normal[index] = true;
                    }
                    // The 18-unit heading's first ink sits at least 6 units below
                    // the top of its row (7 px at 100%, 13 px at 200% in the
                    // hosted Windows renders). The divider must end a further
                    // 2 units above that ink, leaving a visible gap.
                    let title_ink_top = layout.title.top + scale(dpi, 6);
                    let gap = title_ink_top - layout.divider.bottom;
                    assert!(
                        gap >= scale(dpi, 2),
                        "{dpi} dpi {width}x{height} compact={}: divider {:?} crosses the title {:?} (ink near {title_ink_top}, gap {gap})",
                        layout.compact,
                        layout.divider,
                        layout.title,
                    );
                }
            }
            assert!(saw_normal[index], "{dpi}: no normal layout was checked");
            assert!(saw_compact[index], "{dpi}: no compact layout was checked");
        }
    }

    /// The width a label takes, a little over the real Segoe UI average so a row
    /// that passes here fits on Windows.
    fn estimate(dpi: i32, px: i32, percent: i32, text: &str) -> i32 {
        scale(dpi, (text.chars().count() as i32 * px * percent + 99) / 100)
    }

    fn actions_need(dpi: i32, view: &View, primary_gap: i32, link_gap: i32) -> i32 {
        let mut need = 0;
        if let Some(primary) = view.primary() {
            need += estimate(dpi, 14, 60, &primary.label) + scale(dpi, 28);
            need += scale(dpi, primary_gap);
        }
        for (index, link) in view.links().iter().enumerate() {
            if index > 0 {
                need += scale(dpi, link_gap);
            }
            need += estimate(dpi, 14, 60, &link.label) + scale(dpi, 8);
        }
        need
    }

    #[test]
    fn the_detail_keeps_its_words_at_the_minimum_widths() {
        let mut downloading = local_view();
        downloading.picked = Item::Local(CATALOG[0]);
        downloading.on_disk = vec![nothing(); CATALOG.len()];
        let mut cloud = local_view();
        cloud.picked = Item::OpenAi;
        cloud.address = "https://api.openai.com/v1".to_owned();
        cloud.saved_key = true;
        for dpi in [96, 120, 144, 192] {
            for (width, height) in [(416, 328), (464, 354)] {
                for view in [&downloading, &cloud] {
                    let layout = layout(scale(dpi, width), scale(dpi, height), dpi, view, 0);
                    let inner = layout.detail.width() - scale(dpi, 12);
                    let in_use_row = estimate(dpi, 13, 50, IN_USE)
                        + scale(dpi, 8)
                        + estimate(dpi, 12, 50, view.privacy())
                        + scale(dpi, 22);
                    assert!(
                        inner >= in_use_row,
                        "{dpi} {width}x{height}: {} px of detail, the in-use row needs {in_use_row} px",
                        layout.detail.width()
                    );
                    let disjoint = |a: Rect, b: Rect| {
                        a.right <= b.left
                            || b.right <= a.left
                            || a.bottom <= b.top
                            || b.bottom <= a.top
                    };
                    assert!(
                        disjoint(layout.in_use_name, layout.in_use_badge),
                        "{dpi} {width}: the in-use name and badge overlap"
                    );
                    for rect in [
                        layout.in_use_label,
                        layout.in_use_name,
                        layout.in_use_badge,
                        layout.in_use_note,
                    ] {
                        assert!(
                            rect.left >= layout.detail.left && rect.right <= layout.detail.right,
                            "{dpi} {width}: an in-use row leaves the detail pane"
                        );
                    }
                    let one_row = actions_need(dpi, view, 8, 6);
                    if inner < one_row {
                        assert!(
                            layout.actions.height() > scale(dpi, ACTION_HEIGHT),
                            "{dpi} {width}x{height}: actions need {one_row} px in {inner} px and never wrap"
                        );
                    }
                    assert!(layout.actions.bottom <= layout.detail.bottom);
                }
            }
        }
    }

    #[test]
    fn the_detail_fits_a_short_window_at_150_and_200_percent() {
        let mut cloud = local_view();
        cloud.picked = Item::OpenAi;
        cloud.address = "https://api.openai.com/v1".to_owned();
        cloud.saved_key = true;
        cloud.key_note = "A key is saved for this address.".to_owned();
        cloud.message = "The key could not be saved: it was refused.".to_owned();
        for dpi in [96, 120, 144, 192] {
            for (width, height) in [(712, 332), (712, 360)] {
                let layout = layout(scale(dpi, width), scale(dpi, height), dpi, &cloud, 0);
                let first = layout.fields.first().expect("OpenAI has fields").1;
                let last = layout.fields.last().expect("OpenAI has fields").1;
                assert!(
                    layout.where_line.bottom <= first.top - scale(dpi, LABEL_HEIGHT),
                    "{dpi} {height}: the where line runs into the Address label"
                );
                assert!(
                    last.bottom <= layout.actions.top,
                    "{dpi} {height}: the last field at {} runs into the actions at {}",
                    last.bottom,
                    layout.actions.top
                );
                assert!(
                    layout.progress_text.bottom <= layout.actions.top,
                    "{dpi} {height}: progress runs into the actions"
                );
                assert!(
                    layout.note.bottom <= layout.message.top,
                    "{dpi} {height}: the note and the message share a band"
                );
                assert!(
                    layout.message.bottom <= layout.actions.top,
                    "{dpi} {height}: the message runs into the actions"
                );
            }
        }
    }

    #[test]
    fn long_names_stay_inside_the_list_and_detail() {
        // The longest strings the window can show, against the widths the layout
        // gives them (96 dpi). The estimate is the wizard's: 15 px Segoe UI is
        // about 7.5 px a character, so 14 px is about 7.
        let fits = |text: &str, width: i32, font: i32| {
            text.chars().count() as f32 * (font as f32 / 2.0) <= width as f32
        };
        let longest = CATALOG
            .iter()
            .map(|spec| spec.name)
            .max_by_key(|name| name.len())
            .unwrap();
        assert_eq!(longest, "Ministral-3-3B-Instruct-2512");
        // The title column of a real row, in the narrow list.
        let view = local_view();
        let layout = layout(712, 420, 96, &view, 0);
        let row = layout
            .rows
            .iter()
            .find(|(row, _)| matches!(row, Row::Item(Item::Local(_))))
            .unwrap()
            .1;
        let title_width = row.width() - ROW_ICON_LEFT - ROW_PAD_RIGHT - IN_USE_TAG;
        assert!(fits(longest, title_width, 14), "{title_width} px");
        for subtitle in [
            view.subtitle(Item::Local(CATALOG[0])),
            "Downloading · 100%".to_owned(),
        ] {
            assert!(fits(&subtitle, title_width, 12), "{subtitle}");
        }
        let typed = "m".repeat(200);
        assert!(!fits(&typed, 380, 13), "a 200-character model name is cut");
        assert!(fits(ON_THIS_PC, 250, 13));
        assert!(fits(PRIVATE, 200, 13));
        assert!(fits(GOES_ONLINE, 120, 13));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "renders the Models picker to PNGs; needs a Windows desktop"]
    fn models_picker_renders_each_state_to_png() {
        let dir = std::path::PathBuf::from("target/models-picker-renders");
        let files = ui::render_states(&dir).unwrap();
        assert_eq!(files.len(), 12, "{files:?}");
        for file in &files {
            let size = std::fs::metadata(file).unwrap().len();
            assert!(size > 1000, "{} is {size} bytes", file.display());
        }
        // The same state at two DPIs is not the same picture: the layout scales.
        let small = std::fs::read(dir.join("local-in-use.png")).unwrap();
        let large = std::fs::read(dir.join("local-in-use-150.png")).unwrap();
        assert_ne!(small, large);
    }

    #[test]
    fn each_provider_keeps_its_own_detail() {
        // Address and model are read from the view, so the where line never
        // shows another provider's server.
        let view = View {
            picked: Item::OpenAi,
            address: "https://models.example.com/v1".to_owned(),
            ..View::default()
        };
        assert_eq!(
            view.where_line(),
            "Sent to models.example.com with your key · its charges apply"
        );
        let local = View {
            picked: Item::LocalServer,
            address: "http://127.0.0.1:11434/v1".to_owned(),
            ..View::default()
        };
        assert_eq!(
            local.where_line(),
            "Sent to 127.0.0.1:11434 on this PC · nothing leaves the PC"
        );
    }

    #[test]
    fn your_model_server_row_only_claims_this_pc_for_an_accepted_local_address() {
        let cases = [
            (
                "http://remote.example/v1",
                "Howl only connects to a model server on this PC.",
            ),
            (
                "https://remote.example?key=abc",
                "Howl only connects to a model server on this PC.",
            ),
            (
                "https://bob:pa/ss@h.example",
                "Howl only connects to a model server on this PC.",
            ),
            (
                "https://localhost:1@remote.example/v1",
                "Howl only connects to a model server on this PC.",
            ),
            ("", "Howl only connects to a model server on this PC."),
            (
                "127.0.0.1:11434/v1",
                "Howl only connects to a model server on this PC.",
            ),
            (
                "https://api.openai.com/v1",
                "Howl only connects to a model server on this PC.",
            ),
            (
                "http://127.0.0.1:11434/v1",
                "Sent to 127.0.0.1:11434 on this PC · nothing leaves the PC",
            ),
            (
                "http://[::1]:11434/v1",
                "Sent to [::1]:11434 on this PC · nothing leaves the PC",
            ),
            (
                "https://192.0.2.40/v1",
                "Howl only connects to a model server on this PC.",
            ),
            (
                "http://localhost:11434/v1",
                "Sent to localhost:11434 on this PC · nothing leaves the PC",
            ),
        ];
        for (address, expected) in cases {
            let view = View {
                picked: Item::LocalServer,
                address: address.to_owned(),
                ..View::default()
            };
            let line = view.where_line();
            assert_eq!(line, expected, "address {address:?}");
            assert!(!line.contains('@'), "{address:?}: {line}");
            for secret in [
                "localhost:1@",
                "remote.example",
                "bob:pa",
                "ss@h.example",
                "192.0.2.40",
                "key=abc",
                "?key",
                "api.openai.com",
            ] {
                assert!(!line.contains(secret), "{secret:?} in {line}");
            }
        }
    }

    #[test]
    fn openai_row_only_claims_this_pc_for_an_accepted_local_address() {
        let cases = [
            ("http://remote.example/v1", "Enter an address Howl can use."),
            (
                "https://remote.example?key=abc",
                "Enter an address Howl can use.",
            ),
            (
                "https://bob:pa/ss@h.example",
                "Sent to bob with your key · its charges apply",
            ),
            (
                "https://localhost:1@remote.example/v1",
                "Enter an address Howl can use.",
            ),
            ("", "Enter an address Howl can use."),
            ("127.0.0.1:11434/v1", "Enter an address Howl can use."),
            (
                "https://api.openai.com/v1",
                "Sent to api.openai.com with your key · its charges apply",
            ),
            (
                "http://127.0.0.1:11434/v1",
                "Sent to 127.0.0.1:11434 on this PC · nothing leaves the PC",
            ),
            (
                "http://[::1]:11434/v1",
                "Sent to [::1]:11434 on this PC · nothing leaves the PC",
            ),
            (
                "https://192.0.2.40/v1",
                "Sent to 192.0.2.40 with your key · its charges apply",
            ),
            (
                "http://localhost:11434/v1",
                "Sent to localhost:11434 on this PC · nothing leaves the PC",
            ),
        ];
        for (address, expected) in cases {
            let view = View {
                picked: Item::OpenAi,
                address: address.to_owned(),
                ..View::default()
            };
            let line = view.where_line();
            assert_eq!(line, expected, "address {address:?}");
            assert!(!line.contains('@'), "{address:?}: {line}");
            for secret in [
                "localhost:1@",
                "remote.example",
                "bob:pa",
                "ss@h.example",
                "key=abc",
                "?key",
            ] {
                assert!(!line.contains(secret), "{secret:?} in {line}");
            }
        }
    }

    #[test]
    fn a_pair_named_in_the_settings_file_is_in_use_but_never_offered() {
        let pair = KNOWN[CATALOG.len()];
        let mut view = View {
            local: LocalSettings {
                enabled: true,
                model: pair.name.to_owned(),
            },
            on_disk: vec![downloaded(); KNOWN.len()],
            ..View::default()
        };
        let line = view.in_use();
        assert_eq!((line.name.as_str(), line.private), (pair.name, true));
        assert!(!view.rows().contains(&Row::Item(Item::Local(pair))));

        for on_disk in [downloaded(), nothing()] {
            view.on_disk = vec![on_disk; KNOWN.len()];
            view.picked = view.opening_item();
            assert_eq!(
                view.primary().map(|primary| primary.press),
                Some(Press::TurnOff),
                "no download is offered: {on_disk:?}"
            );
        }
    }

    #[test]
    fn first_run_with_the_local_model_not_downloaded_offers_its_download() {
        // A fresh 8 GB+ PC: the local model is chosen by default, nothing is
        // downloaded, and there is no models.json.
        let mut view = View {
            local: LocalSettings {
                enabled: true,
                model: CATALOG[0].name.to_owned(),
            },
            ..View::default()
        };
        view.picked = view.opening_item();
        assert_eq!(view.picked, Item::Local(CATALOG[0]));
        assert_eq!(
            view.primary().map(|primary| primary.press),
            Some(Press::Download)
        );
        assert!(!view.where_line().contains("No model is on"));
        assert_eq!(
            view.in_use().note,
            format!("{} is chosen, but not downloaded", CATALOG[0].name),
            "the detail can say why nothing runs yet"
        );
        assert_eq!(view.in_use().item, None, "the planner runs nothing yet");
    }

    #[test]
    fn the_off_row_never_claims_nothing_is_sent_while_a_cloud_provider_is_on() {
        let view = View {
            settings: ModelSettings::Anthropic {
                model: "claude-haiku-4-5".to_owned(),
            },
            picked: Item::Off,
            ..View::default()
        };
        assert_eq!(view.privacy(), GOES_ONLINE);
        assert!(
            !view.where_line().contains("Nothing is sent anywhere"),
            "Off row says {:?} while {:?} goes online",
            view.where_line(),
            view.in_use().name
        );
        assert!(view.where_line().contains("Turn models off"));
        // With nothing on, the plain sentence is true and stays.
        let view = View {
            picked: Item::Off,
            ..View::default()
        };
        assert_eq!(
            view.where_line(),
            "No model is on. Nothing is sent anywhere."
        );
    }

    #[test]
    fn a_long_address_keeps_the_where_line_above_its_fields() {
        for dpi in [96, 120, 144] {
            let view = View {
                picked: Item::OpenAi,
                address: "https://a-very-long-subdomain.models.example-company.com/v1".to_owned(),
                saved_key: true,
                key_note: "A key is saved for this address.".to_owned(),
                message: "The key could not be saved: it was refused.".to_owned(),
                ..View::default()
            };
            let layout = layout(scale(dpi, 712), scale(dpi, 420), dpi, &view, 0);
            let first = layout.fields.first().expect("OpenAI has fields").1;
            let label_top = first.top - scale(dpi, LABEL_HEIGHT);
            assert!(
                layout.where_line.bottom <= label_top,
                "{dpi}: the where line runs into the Address label"
            );
            assert!(
                first.bottom <= layout.note.top,
                "{dpi}: the last field runs into the note"
            );
            assert!(
                layout.note.bottom <= layout.message.top,
                "{dpi}: the note and the message share a band"
            );
            assert!(
                layout.message.height() >= scale(dpi, LINE_HEIGHT),
                "{dpi}: no room left for a message"
            );
            assert!(
                layout.message.bottom <= layout.actions.top,
                "{dpi}: the message runs into the button"
            );
        }
    }

    #[test]
    fn the_primary_label_is_centred_with_padding() {
        let button = Rect {
            left: 10,
            top: 20,
            right: 210,
            bottom: 56,
        };
        for dpi in [96, 120, 144] {
            let label = label_box(button, dpi);
            assert_eq!(
                label.left - button.left,
                button.right - label.right,
                "even padding at {dpi}"
            );
            assert!(
                label.left - button.left >= scale(dpi, 8),
                "room on the left at {dpi}"
            );
            assert_eq!(
                (label.left + label.right) / 2,
                (button.left + button.right) / 2,
                "centred at {dpi}"
            );
        }
    }

    #[test]
    fn the_whole_list_fits_or_shows_a_scrollbar() {
        for dpi in [96, 120, 144] {
            let layout = layout(scale(dpi, 712), scale(dpi, 420), dpi, &View::default(), 0);
            assert!(
                layout.content_height <= layout.list.height(),
                "{dpi}: {} px of list in {} px",
                layout.content_height,
                layout.list.height()
            );
        }
    }

    #[test]
    fn a_slow_wheel_accumulates_until_it_scrolls() {
        // A precision touchpad sends deltas under one notch: none is lost.
        let mut rest = 0;
        assert_eq!(wheel_lines(30, &mut rest, 48), 0);
        assert_eq!(wheel_lines(30, &mut rest, 48), 0);
        assert_eq!(wheel_lines(60, &mut rest, 48), 48);
        assert_eq!(rest, 0);
        // The other direction keeps its own remainder too.
        assert_eq!(wheel_lines(-90, &mut rest, 48), 0);
        assert_eq!(wheel_lines(-30, &mut rest, 48), -48);
        assert_eq!(rest, 0);
    }
}

#[cfg(windows)]
pub use ui::{Event, Host, create, dialog_message, focus_list, set_view};
#[cfg(all(windows, test))]
pub(crate) use ui::{primary_button, save_window_png, save_window_png_region};

#[cfg(windows)]
#[allow(unsafe_code)]
mod ui {
    use super::*;
    use std::cell::RefCell;
    use windows::{
        Win32::{
            Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM},
            Graphics::Gdi::{
                Arc, BeginPaint, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
                CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
                CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH, DRAW_TEXT_FORMAT, DeleteDC,
                DeleteObject, DrawTextW, Ellipse, EndPaint, FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD,
                FillRect, GetDC, GetStockObject, GetTextExtentPoint32W, HBRUSH, HDC, HFONT,
                HGDIOBJ, IntersectClipRect, InvalidateRect, LineTo, MoveToEx, NULL_BRUSH, NULL_PEN,
                OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, ReleaseDC, RestoreDC, RoundRect,
                SRCCOPY, SaveDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT, WHITE_BRUSH,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                Controls::{DRAWITEMSTRUCT, EM_LIMITTEXT, ODS_FOCUS, ODS_SELECTED, WM_MOUSELEAVE},
                Input::KeyboardAndMouse::{
                    GetFocus, GetKeyState, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
                    VK_DOWN, VK_END, VK_HOME, VK_NEXT, VK_PRIOR, VK_RETURN, VK_SHIFT, VK_TAB,
                    VK_UP,
                },
                WindowsAndMessaging::{
                    BN_CLICKED, BS_OWNERDRAW, CreateWindowExW, DefWindowProcW, EN_CHANGE,
                    ES_AUTOHSCROLL, ES_PASSWORD, GWLP_USERDATA, GetClientRect, GetWindowLongPtrW,
                    GetWindowTextLengthW, GetWindowTextW, HMENU, IDC_ARROW, IDC_HAND, IsChild,
                    IsWindowVisible, LoadCursorW, MSG, MoveWindow, RegisterClassW, SW_HIDE,
                    SW_SHOW, SendMessageW, SetCursor, SetWindowLongPtrW, SetWindowTextW,
                    ShowWindow, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLOREDIT,
                    WM_DRAWITEM, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_MOUSEMOVE,
                    WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_PRINT, WM_PRINTCLIENT,
                    WM_SETCURSOR, WM_SETFOCUS, WM_SIZE, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN,
                    WS_TABSTOP, WS_VISIBLE,
                },
            },
        },
        core::{PCWSTR, w},
    };

    /// What the picker tells its host.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Event {
        Picked(Item),
        Press(Press),
        Text(Field, String),
        Secondary(Secondary),
    }

    /// The host the picker reports to. It fills the [`View`] in and hands it
    /// back with [`set_view`].
    pub trait Host {
        fn event(&mut self, event: Event);
    }

    const CLASS: PCWSTR = w!("HowlModelsPicker");
    const FIELD_ID: usize = 2101;
    const PRIMARY_ID: usize = 2110;

    // The brand palette (assets/brand/README.md), with the preview's neutrals.
    const INK: COLORREF = COLORREF(0x0022_1E1F);
    const INK_2: COLORREF = COLORREF(0x005B_5255);
    const INK_3: COLORREF = COLORREF(0x0075_6A6E);
    const SURFACE: COLORREF = COLORREF(0x00FF_FFFF);
    const BG: COLORREF = COLORREF(0x00F2_F5F7);
    const SUNK: COLORREF = COLORREF(0x00EA_EEF1);
    const SELECTED: COLORREF = COLORREF(0x00E2_E9F6);
    const ACCENT: COLORREF = COLORREF(0x001B_46B4);
    const SIGNAL: COLORREF = COLORREF(0x0020_51CC);
    const GREEN_INK: COLORREF = COLORREF(0x0041_6A1E);
    const ONLINE_INK: COLORREF = COLORREF(0x0000_527A);
    const LINE: COLORREF = COLORREF(0x00E4_E4E4);
    const LINE_2: COLORREF = COLORREF(0x00ED_EDED);

    struct Fonts {
        heading: HFONT,
        strong: HFONT,
        body: HFONT,
        label: HFONT,
        small: HFONT,
        button: HFONT,
        mono: HFONT,
    }

    struct Picker {
        window: HWND,
        view: View,
        dpi: i32,
        fonts: Fonts,
        hover: Option<Item>,
        scroll: i32,
        /// Wheel delta left over from the last event, under one notch.
        wheel_rest: i32,
        leaving: bool,
        edits: Vec<(Field, HWND)>,
        primary: HWND,
        links: Vec<(Secondary, HWND)>,
    }

    struct Window {
        host: RefCell<Box<dyn Host>>,
        picker: RefCell<Picker>,
    }

    impl Drop for Picker {
        fn drop(&mut self) {
            unsafe {
                for font in [
                    self.fonts.heading,
                    self.fonts.strong,
                    self.fonts.body,
                    self.fonts.label,
                    self.fonts.small,
                    self.fonts.button,
                    self.fonts.mono,
                ] {
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
            }
        }
    }

    fn font(dpi: i32, size: i32, weight: i32, face: PCWSTR) -> HFONT {
        unsafe {
            CreateFontW(
                -scale(dpi, size),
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
                face,
            )
        }
    }

    impl Fonts {
        fn new(dpi: i32) -> Self {
            Self {
                heading: font(dpi, 18, FW_SEMIBOLD.0 as i32, w!("Segoe UI")),
                strong: font(dpi, 14, FW_SEMIBOLD.0 as i32, w!("Segoe UI")),
                body: font(dpi, 14, FW_NORMAL.0 as i32, w!("Segoe UI")),
                label: font(dpi, 13, FW_MEDIUM.0 as i32, w!("Segoe UI")),
                small: font(dpi, 12, FW_NORMAL.0 as i32, w!("Segoe UI")),
                button: font(dpi, 14, FW_SEMIBOLD.0 as i32, w!("Segoe UI")),
                mono: font(dpi, 13, FW_NORMAL.0 as i32, w!("Consolas")),
            }
        }
    }

    /// Create the picker inside `parent` at `rect`, at `dpi`.
    pub fn create(parent: HWND, rect: Rect, dpi: i32, host: Box<dyn Host>) -> Option<HWND> {
        unsafe {
            let instance = GetModuleHandleW(None).ok()?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW).ok()?,
                hbrBackground: HBRUSH(GetStockObject(NULL_BRUSH).0),
                lpszClassName: CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
            let window = Box::new(Window {
                host: RefCell::new(host),
                picker: RefCell::new(Picker {
                    window: HWND::default(),
                    view: View::default(),
                    dpi,
                    fonts: Fonts::new(dpi),
                    hover: None,
                    scroll: 0,
                    wheel_rest: 0,
                    leaving: false,
                    edits: Vec::new(),
                    primary: HWND::default(),
                    links: Vec::new(),
                }),
            });
            let pointer = Box::into_raw(window);
            match CreateWindowExW(
                Default::default(),
                CLASS,
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_CLIPCHILDREN,
                rect.left,
                rect.top,
                rect.width(),
                rect.height(),
                Some(parent),
                None,
                Some(instance),
                Some(pointer as *mut _),
            ) {
                Ok(hwnd) => Some(hwnd),
                Err(_) => {
                    drop(Box::from_raw(pointer));
                    None
                }
            }
        }
    }

    /// Show `view`, moving the fields and buttons to match.
    pub fn set_view(window: HWND, view: View) {
        let Some(window_ref) = (unsafe { window_of(window) }) else {
            return;
        };
        let Ok(mut picker) = window_ref.picker.try_borrow_mut() else {
            return;
        };
        picker.view = view;
        picker.clamp_scroll();
        picker.reveal_picked();
        picker.layout_children();
        unsafe {
            let _ = InvalidateRect(Some(window), None, true);
        }
    }

    /// Tab and Enter for the picker and its fields, before the message reaches them.
    pub fn dialog_message(window: HWND, msg: &MSG) -> bool {
        if msg.message != WM_KEYDOWN {
            return false;
        }
        unsafe {
            let focus = GetFocus();
            if focus != window && !IsChild(window, focus).as_bool() {
                return false;
            }
            match msg.wParam.0 as u16 {
                key if key == VK_TAB.0 => {
                    let back = GetKeyState(VK_SHIFT.0 as i32) < 0;
                    tab(window, back);
                    true
                }
                key if key == VK_RETURN.0 => {
                    let primary = window_of(window)
                        .and_then(|window| window.picker.try_borrow().ok())
                        .and_then(|picker| picker.view.primary());
                    if let Some(primary) = primary {
                        dispatch(window, Event::Press(primary.press));
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            }
        }
    }

    /// Put the keyboard on the list.
    pub fn focus_list(window: HWND) {
        unsafe {
            let _ = SetFocus(Some(window));
        }
    }

    unsafe fn window_of<'a>(window: HWND) -> Option<&'a Window> {
        let pointer = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const Window;
        unsafe { pointer.as_ref() }
    }

    fn dispatch(window: HWND, event: Event) {
        if let Some(window) = unsafe { window_of(window) }
            && let Ok(mut host) = window.host.try_borrow_mut()
        {
            host.event(event);
        }
    }

    fn text(window: HWND) -> String {
        unsafe {
            let mut buffer = vec![0u16; GetWindowTextLengthW(window).max(0) as usize + 1];
            let len = GetWindowTextW(window, &mut buffer).max(0) as usize;
            String::from_utf16_lossy(&buffer[..len])
        }
    }

    /// Move the keyboard to the next (or previous) control in the picker.
    fn tab(window: HWND, back: bool) {
        let Some(window_ref) = (unsafe { window_of(window) }) else {
            return;
        };
        let Ok(picker) = window_ref.picker.try_borrow() else {
            return;
        };
        let order = picker.focus_order();
        let focus = unsafe { GetFocus() };
        let at = order
            .iter()
            .position(|control| *control == focus)
            .unwrap_or(0);
        let next = if back {
            (at + order.len() - 1) % order.len()
        } else {
            (at + 1) % order.len()
        };
        unsafe {
            let _ = SetFocus(Some(order[next]));
        }
    }

    impl Picker {
        fn focus_order(&self) -> Vec<HWND> {
            let mut order = vec![self.window];
            for (field, edit) in &self.edits {
                if self.view.fields().contains(field) {
                    order.push(*edit);
                }
            }
            if unsafe { IsWindowVisible(self.primary).as_bool() } {
                order.push(self.primary);
            }
            for (_, link) in &self.links {
                if unsafe { IsWindowVisible(*link).as_bool() } {
                    order.push(*link);
                }
            }
            order
        }

        fn layout(&self) -> Layout {
            let mut client = RECT::default();
            let _ = unsafe { GetClientRect(self.window, &mut client) };
            layout(
                client.right,
                client.bottom,
                self.dpi,
                &self.view,
                self.scroll,
            )
        }

        fn clamp_scroll(&mut self) {
            let layout = self.layout();
            let max = (layout.content_height - layout.list.height()).max(0);
            self.scroll = self.scroll.clamp(0, max);
        }

        /// Scroll only when the picked row is out of view, so the user's own
        /// scrolling is not undone on every update.
        fn reveal_picked(&mut self) {
            let layout = self.layout();
            let Some((_, row)) = layout
                .rows
                .iter()
                .find(|(row, _)| *row == Row::Item(self.view.picked))
            else {
                return;
            };
            if row.top < layout.list.top || row.bottom > layout.list.bottom {
                self.ensure_visible(self.view.picked);
            }
        }

        fn ensure_visible(&mut self, item: Item) {
            let layout = self.layout();
            let Some((_, row)) = layout.rows.iter().find(|(row, _)| *row == Row::Item(item)) else {
                return;
            };
            if row.top < layout.list.top + 4 {
                self.scroll -= layout.list.top + 4 - row.top;
            } else if row.bottom > layout.list.bottom - 4 {
                self.scroll += row.bottom - (layout.list.bottom - 4);
            }
            self.clamp_scroll();
        }

        /// Move the list selection to the next entry and tell the host.
        fn step(&mut self, delta: isize) -> Option<Event> {
            let items: Vec<Item> = self
                .view
                .rows()
                .into_iter()
                .filter_map(|row| match row {
                    Row::Item(item) => Some(item),
                    Row::Header(_) => None,
                })
                .collect();
            let at = items
                .iter()
                .position(|item| *item == self.view.picked)
                .unwrap_or(0);
            let next = (at as isize + delta).clamp(0, items.len() as isize - 1) as usize;
            self.select(items[next])
        }

        fn edge(&mut self, end: bool) -> Option<Event> {
            let items: Vec<Item> = self
                .view
                .rows()
                .into_iter()
                .filter_map(|row| match row {
                    Row::Item(item) => Some(item),
                    Row::Header(_) => None,
                })
                .collect();
            let item = if end { *items.last()? } else { *items.first()? };
            self.select(item)
        }

        fn select(&mut self, item: Item) -> Option<Event> {
            self.ensure_visible(item);
            if self.view.picked == item {
                return None;
            }
            self.view.picked = item;
            Some(Event::Picked(item))
        }

        fn click(&mut self, x: i32, y: i32) -> Option<Event> {
            let layout = self.layout();
            let row = layout
                .rows
                .iter()
                .find(|(_, rect)| rect.contains(x, y))
                .map(|(row, _)| *row)?;
            match row {
                Row::Item(item) => self.select(item),
                Row::Header(_) => None,
            }
        }

        fn wheel(&mut self, delta: i32) {
            let layout = self.layout();
            let max = (layout.content_height - layout.list.height()).max(0);
            let step = scale(self.dpi, 48);
            let lines = wheel_lines(delta, &mut self.wheel_rest, step);
            self.scroll = (self.scroll - lines).clamp(0, max);
            unsafe {
                let _ = InvalidateRect(Some(self.window), None, true);
            }
        }

        fn hover(&mut self, x: i32, y: i32) {
            let layout = self.layout();
            let item = layout
                .rows
                .iter()
                .find(|(_, rect)| rect.contains(x, y))
                .and_then(|(row, _)| match row {
                    Row::Item(item) => Some(*item),
                    Row::Header(_) => None,
                });
            if self.hover != item {
                self.hover = item;
                unsafe {
                    let _ = InvalidateRect(Some(self.window), None, false);
                }
            }
            if item.is_some() && !self.leaving {
                self.leaving = true;
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.window,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut track);
                }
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
                WM_NCCREATE => {
                    let create = &*(lparam.0
                        as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
                    if let Some(window) = window_of(hwnd) {
                        window.picker.borrow_mut().window = hwnd;
                    }
                    return DefWindowProcW(hwnd, message, wparam, lparam);
                }
                WM_CREATE => {
                    if let Some(window) = window_of(hwnd) {
                        let picker = window.picker.borrow();
                        let instance = GetModuleHandleW(None).unwrap_or_default().into();
                        let mut edits = Vec::new();
                        for (index, field) in [Field::Address, Field::Model, Field::Key]
                            .into_iter()
                            .enumerate()
                        {
                            let style = WS_CHILD.0 | ES_AUTOHSCROLL as u32;
                            let edit = CreateWindowExW(
                                Default::default(),
                                w!("EDIT"),
                                PCWSTR::null(),
                                WINDOW_STYLE(style),
                                0,
                                0,
                                0,
                                0,
                                Some(hwnd),
                                Some(HMENU((FIELD_ID + index) as *mut _)),
                                Some(instance),
                                None,
                            )
                            .unwrap_or_default();
                            SendMessageW(
                                edit,
                                windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                                Some(WPARAM(picker.fonts.mono.0 as usize)),
                                Some(LPARAM(1)),
                            );
                            if field == Field::Key {
                                let password = ES_PASSWORD as u32;
                                SendMessageW(
                                    edit,
                                    windows::Win32::UI::Controls::EM_SETPASSWORDCHAR,
                                    Some(WPARAM('•' as usize)),
                                    None,
                                );
                                let _ = password;
                                SendMessageW(edit, EM_LIMITTEXT, Some(WPARAM(2048)), None);
                            }
                            edits.push((field, edit));
                        }
                        drop(picker);
                        let mut picker = window.picker.borrow_mut();
                        picker.edits = edits;
                        picker.primary =
                            create_button(hwnd, instance, PRIMARY_ID, picker.fonts.button);
                        let font = picker.fonts.button;
                        picker.links = Secondary::ALL
                            .into_iter()
                            .map(|secondary| {
                                (
                                    secondary,
                                    create_button(hwnd, instance, secondary.link_id(), font),
                                )
                            })
                            .collect();
                    }
                }
                WM_SIZE => {
                    if let Some(window) = window_of(hwnd)
                        && let Ok(mut picker) = window.picker.try_borrow_mut()
                    {
                        picker.clamp_scroll();
                        picker.layout_children();
                    }
                }
                WM_PAINT => {
                    let mut paint = PAINTSTRUCT::default();
                    let hdc = BeginPaint(hwnd, &mut paint);
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    let memory = CreateCompatibleDC(Some(hdc));
                    let bitmap = CreateCompatibleBitmap(hdc, client.right, client.bottom);
                    let old = SelectObject(memory, HGDIOBJ(bitmap.0));
                    if let Some(window) = window_of(hwnd)
                        && let Ok(picker) = window.picker.try_borrow()
                    {
                        picker.paint(memory, client);
                    }
                    let _ = BitBlt(
                        hdc,
                        0,
                        0,
                        client.right,
                        client.bottom,
                        Some(memory),
                        0,
                        0,
                        SRCCOPY,
                    );
                    SelectObject(memory, old);
                    let _ = DeleteObject(HGDIOBJ(bitmap.0));
                    let _ = DeleteDC(memory);
                    let _ = EndPaint(hwnd, &paint);
                }
                WM_PRINTCLIENT => {
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    if let Some(window) = window_of(hwnd)
                        && let Ok(picker) = window.picker.try_borrow()
                    {
                        picker.paint(HDC(wparam.0 as *mut _), client);
                    }
                }
                WM_PRINT => return DefWindowProcW(hwnd, message, wparam, lparam),
                WM_KEYDOWN => {
                    let event = if let Some(window) = window_of(hwnd)
                        && let Ok(mut picker) = window.picker.try_borrow_mut()
                    {
                        match wparam.0 as u16 {
                            key if key == VK_UP.0 => picker.step(-1),
                            key if key == VK_DOWN.0 => picker.step(1),
                            key if key == VK_HOME.0 => picker.edge(false),
                            key if key == VK_END.0 => picker.edge(true),
                            key if key == VK_PRIOR.0 => picker.step(-4),
                            key if key == VK_NEXT.0 => picker.step(4),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some(event) = event {
                        dispatch(hwnd, event);
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                }
                WM_LBUTTONDOWN => {
                    let (x, y) = point(lparam);
                    let event = if let Some(window) = window_of(hwnd)
                        && let Ok(mut picker) = window.picker.try_borrow_mut()
                    {
                        picker.click(x, y)
                    } else {
                        None
                    };
                    let _ = SetFocus(Some(hwnd));
                    if let Some(event) = event {
                        dispatch(hwnd, event);
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                }
                WM_MOUSEMOVE => {
                    let (x, y) = point(lparam);
                    if let Some(window) = window_of(hwnd)
                        && let Ok(mut picker) = window.picker.try_borrow_mut()
                    {
                        picker.hover(x, y);
                    }
                }
                WM_MOUSELEAVE => {
                    if let Some(window) = window_of(hwnd)
                        && let Ok(mut picker) = window.picker.try_borrow_mut()
                    {
                        picker.leaving = false;
                        picker.hover = None;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                WM_MOUSEWHEEL => {
                    let delta = ((wparam.0 >> 16) & 0xffff) as u16 as i16 as i32;
                    if let Some(window) = window_of(hwnd)
                        && let Ok(mut picker) = window.picker.try_borrow_mut()
                    {
                        picker.wheel(delta);
                    }
                }
                WM_SETCURSOR => {
                    let hand = window_of(hwnd)
                        .and_then(|window| {
                            window.picker.try_borrow().ok().map(|p| p.hover.is_some())
                        })
                        .unwrap_or(false);
                    let cursor = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW })
                        .unwrap_or_default();
                    SetCursor(Some(cursor));
                    return LRESULT(1);
                }
                WM_SETFOCUS | WM_KILLFOCUS => {
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
                WM_CTLCOLOREDIT => {
                    let hdc = HDC(wparam.0 as *mut _);
                    SetTextColor(hdc, INK);
                    SetBkMode(hdc, TRANSPARENT);
                    return LRESULT(GetStockObject(WHITE_BRUSH).0 as isize);
                }
                WM_COMMAND => {
                    let id = wparam.0 & 0xffff;
                    let code = (wparam.0 >> 16) as u32;
                    let event = if let Some(window) = window_of(hwnd) {
                        if let Ok(picker) = window.picker.try_borrow() {
                            if (FIELD_ID..FIELD_ID + 3).contains(&id) && code == EN_CHANGE {
                                let field = picker.edits[id - FIELD_ID].0;
                                drop(picker);
                                let edit = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(
                                    Some(hwnd),
                                    id as i32,
                                )
                                .unwrap_or_default();
                                Some(Event::Text(field, text(edit)))
                            } else if id == PRIMARY_ID && code == BN_CLICKED {
                                picker
                                    .view
                                    .primary()
                                    .map(|primary| Event::Press(primary.press))
                            } else if code == BN_CLICKED {
                                link_click(&picker.view, id).map(Event::Secondary)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(event) = event {
                        dispatch(hwnd, event);
                    }
                }
                WM_DRAWITEM => {
                    let draw = &*(lparam.0 as *const DRAWITEMSTRUCT);
                    if let Some(window) = window_of(hwnd)
                        && let Ok(picker) = window.picker.try_borrow()
                    {
                        picker.draw_button(draw);
                    }
                    return LRESULT(1);
                }
                WM_CLOSE => {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                WM_NCDESTROY => {
                    let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    if pointer != 0 {
                        drop(Box::from_raw(pointer as *mut Window));
                    }
                }
                _ => return DefWindowProcW(hwnd, message, wparam, lparam),
            }
            LRESULT(0)
        }
    }

    fn create_button(
        parent: HWND,
        instance: windows::Win32::Foundation::HINSTANCE,
        id: usize,
        font: HFONT,
    ) -> HWND {
        unsafe {
            let button = CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                PCWSTR::null(),
                WS_CHILD | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                0,
                0,
                0,
                0,
                Some(parent),
                Some(HMENU(id as *mut _)),
                Some(instance),
                None,
            )
            .unwrap_or_default();
            SendMessageW(
                button,
                windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            button
        }
    }

    fn point(lparam: LPARAM) -> (i32, i32) {
        let x = (lparam.0 & 0xffff) as u16 as i16 as i32;
        let y = ((lparam.0 >> 16) & 0xffff) as u16 as i16 as i32;
        (x, y)
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn terminated(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn fill(hdc: HDC, rect: Rect, color: COLORREF) {
        unsafe {
            let brush = CreateSolidBrush(color);
            let rect = RECT {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            };
            FillRect(hdc, &rect, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
    }

    fn frame(hdc: HDC, rect: Rect, color: COLORREF, radius: i32) {
        unsafe {
            let pen = CreatePen(PS_SOLID, 1, color);
            let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
            let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            let _ = RoundRect(
                hdc,
                rect.left,
                rect.top,
                rect.right,
                rect.bottom,
                radius,
                radius,
            );
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    fn measure(hdc: HDC, font: HFONT, text: &str) -> i32 {
        unsafe {
            let old = SelectObject(hdc, HGDIOBJ(font.0));
            let mut size = SIZE::default();
            let text = wide(text);
            let _ = GetTextExtentPoint32W(hdc, &text, &mut size);
            SelectObject(hdc, old);
            size.cx
        }
    }

    const CENTER: u32 = 0x01;
    const SINGLE: u32 = 0x20;
    const V_CENTER: u32 = 0x04;
    const WORD_BREAK: u32 = 0x10;
    const NO_PREFIX: u32 = 0x800;
    const END_ELLIPSIS: u32 = 0x8000;

    fn draw(hdc: HDC, font: HFONT, color: COLORREF, rect: Rect, text: &str, flags: u32) {
        if text.is_empty() {
            return;
        }
        unsafe {
            let old = SelectObject(hdc, HGDIOBJ(font.0));
            SetTextColor(hdc, color);
            SetBkMode(hdc, TRANSPARENT);
            let mut text = wide(text);
            let mut rect = RECT {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            };
            DrawTextW(
                hdc,
                &mut text,
                &mut rect,
                DRAW_TEXT_FORMAT(flags | NO_PREFIX),
            );
            SelectObject(hdc, old);
        }
    }

    impl Picker {
        fn layout_children(&mut self) {
            let layout = self.layout();
            let hdc = unsafe { GetDC(Some(self.window)) };
            for (field, edit) in &self.edits {
                let shown = layout
                    .fields
                    .iter()
                    .find(|(shown, _)| shown == field)
                    .map(|(_, rect)| *rect);
                let value = match field {
                    Field::Address => &self.view.address,
                    Field::Model => &self.view.model,
                    Field::Key => &self.view.key,
                };
                unsafe {
                    match shown {
                        Some(rect) => {
                            if text(*edit) != *value {
                                let value = terminated(value);
                                let _ = SetWindowTextW(*edit, PCWSTR(value.as_ptr()));
                            }
                            MoveWindow(
                                *edit,
                                rect.left + scale(self.dpi, 8),
                                rect.top + scale(self.dpi, 8),
                                rect.width() - scale(self.dpi, 16),
                                scale(self.dpi, 20),
                                true,
                            )
                            .ok();
                            let _ = ShowWindow(*edit, SW_SHOW);
                        }
                        None => {
                            let _ = ShowWindow(*edit, SW_HIDE);
                        }
                    }
                }
            }
            let spacing = if layout.compact { COMPACT } else { NORMAL };
            let primary_height = scale(self.dpi, ACTION_HEIGHT);
            let mut left = layout.actions.left;
            let mut link_top = layout.actions.top;
            let mut link_height = layout.actions.height();
            let primary = self.view.primary();
            unsafe {
                match primary {
                    Some(primary) => {
                        let width =
                            measure(hdc, self.fonts.button, &primary.label) + scale(self.dpi, 28);
                        MoveWindow(
                            self.primary,
                            left,
                            layout.actions.top,
                            width,
                            primary_height,
                            true,
                        )
                        .ok();
                        let label = terminated(&primary.label);
                        let _ = SetWindowTextW(self.primary, PCWSTR(label.as_ptr()));
                        let _ = ShowWindow(self.primary, SW_SHOW);
                        left += width + scale(self.dpi, spacing.primary_gap);
                        if layout.actions_wrapped {
                            left = layout.actions.left;
                            link_top = layout.actions.top
                                + primary_height
                                + scale(self.dpi, spacing.action_row_gap);
                            link_height = scale(self.dpi, spacing.link_row);
                        }
                    }
                    None => {
                        let _ = ShowWindow(self.primary, SW_HIDE);
                    }
                }
                let links = self.view.links();
                for link in &links {
                    if let Some((_, button)) = self
                        .links
                        .iter()
                        .find(|(action, _)| *action == link.secondary)
                    {
                        let width =
                            measure(hdc, self.fonts.button, &link.label) + scale(self.dpi, 8);
                        MoveWindow(*button, left, link_top, width, link_height, true).ok();
                        let label = terminated(&link.label);
                        let _ = SetWindowTextW(*button, PCWSTR(label.as_ptr()));
                        let _ = ShowWindow(*button, SW_SHOW);
                        left += width + scale(self.dpi, spacing.link_gap);
                    }
                }
                for (action, button) in &self.links {
                    if !links.iter().any(|link| link.secondary == *action) {
                        let _ = ShowWindow(*button, SW_HIDE);
                    }
                }
            }
            unsafe {
                ReleaseDC(Some(self.window), hdc);
            }
        }

        fn draw_button(&self, button: &DRAWITEMSTRUCT) {
            let hdc = button.hDC;
            let rect = Rect {
                left: button.rcItem.left,
                top: button.rcItem.top,
                right: button.rcItem.right,
                bottom: button.rcItem.bottom,
            };
            let label = text(button.hwndItem);
            let focus = button.itemState.0 & ODS_FOCUS.0 != 0;
            let pressed = button.itemState.0 & ODS_SELECTED.0 != 0;
            if button.CtlID as usize == PRIMARY_ID {
                // Cancel is the outlined secondary style; everything else is
                // the accent primary.
                let cancel = self
                    .view
                    .primary()
                    .is_some_and(|primary| primary.press == Press::CancelDownload);
                fill(hdc, rect, SURFACE);
                let radius = scale(self.dpi, 12);
                if cancel {
                    frame(hdc, rect, ACCENT, radius);
                    draw(
                        hdc,
                        self.fonts.button,
                        ACCENT,
                        label_box(rect, self.dpi),
                        &label,
                        SINGLE | V_CENTER | CENTER,
                    );
                } else {
                    unsafe {
                        let brush = CreateSolidBrush(if pressed {
                            COLORREF(0x0017_3C99)
                        } else {
                            ACCENT
                        });
                        let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
                        let old_pen = SelectObject(hdc, GetStockObject(NULL_PEN));
                        let _ = RoundRect(
                            hdc,
                            rect.left,
                            rect.top,
                            rect.right,
                            rect.bottom,
                            radius,
                            radius,
                        );
                        SelectObject(hdc, old_pen);
                        SelectObject(hdc, old_brush);
                        let _ = DeleteObject(HGDIOBJ(brush.0));
                    }
                    draw(
                        hdc,
                        self.fonts.button,
                        COLORREF(0x00FF_FFFF),
                        label_box(rect, self.dpi),
                        &label,
                        SINGLE | V_CENTER | CENTER,
                    );
                }
                if focus {
                    focus_ring(hdc, rect);
                }
            } else {
                fill(hdc, rect, SURFACE);
                draw(
                    hdc,
                    self.fonts.button,
                    ACCENT,
                    rect,
                    &label,
                    SINGLE | V_CENTER | CENTER,
                );
                let width = measure(hdc, self.fonts.button, &label);
                let x = rect.left + (rect.width() - width) / 2;
                let y = rect.top + rect.height() / 2 + scale(self.dpi, 6);
                unsafe {
                    let pen = CreatePen(PS_SOLID, 1, ACCENT);
                    let old = SelectObject(hdc, HGDIOBJ(pen.0));
                    let _ = MoveToEx(hdc, x, y, None);
                    let _ = LineTo(hdc, x + width, y);
                    SelectObject(hdc, old);
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                }
                if focus {
                    focus_ring(hdc, rect);
                }
            }
        }

        fn paint(&self, hdc: HDC, client: RECT) {
            let all = Rect {
                left: 0,
                top: 0,
                right: client.right,
                bottom: client.bottom,
            };
            fill(hdc, all, SURFACE);
            let layout = self.layout();
            fill(hdc, layout.list, BG);
            fill(hdc, layout.detail, SURFACE);
            fill(
                hdc,
                Rect {
                    left: layout.list.right - 1,
                    top: layout.list.top,
                    right: layout.list.right,
                    bottom: layout.list.bottom,
                },
                LINE,
            );
            self.paint_rows(hdc, &layout);
            self.paint_detail(hdc, &layout);
        }

        fn paint_rows(&self, hdc: HDC, layout: &Layout) {
            let saved = unsafe { SaveDC(hdc) };
            unsafe {
                IntersectClipRect(
                    hdc,
                    layout.list.left,
                    layout.list.top,
                    layout.list.right,
                    layout.list.bottom,
                );
            }
            for (row, rect) in &layout.rows {
                if rect.bottom < layout.list.top || rect.top > layout.list.bottom {
                    continue;
                }
                match row {
                    Row::Header(heading) => draw(
                        hdc,
                        self.fonts.label,
                        INK_2,
                        Rect {
                            left: rect.left + scale(self.dpi, 2),
                            top: rect.top,
                            right: rect.right,
                            bottom: rect.bottom - scale(self.dpi, 2),
                        },
                        heading,
                        SINGLE | 0x8 | END_ELLIPSIS,
                    ),
                    Row::Item(item) => self.paint_item(hdc, *item, *rect),
                }
            }
            if layout.content_height > layout.list.height() {
                let track = Rect {
                    left: layout.list.right - scale(self.dpi, 4),
                    top: layout.list.top + scale(self.dpi, 4),
                    right: layout.list.right - scale(self.dpi, 1),
                    bottom: layout.list.bottom - scale(self.dpi, 4),
                };
                fill(hdc, track, LINE_2);
                let room = (layout.content_height - layout.list.height()).max(1);
                let thumb = (track.height() * layout.list.height() / layout.content_height)
                    .max(scale(self.dpi, 12));
                let offset = (track.height() - thumb) * self.scroll / room;
                fill(
                    hdc,
                    Rect {
                        top: track.top + offset,
                        bottom: track.top + offset + thumb,
                        ..track
                    },
                    INK_3,
                );
            }
            unsafe {
                let _ = RestoreDC(hdc, saved);
            }
        }

        fn paint_item(&self, hdc: HDC, item: Item, rect: Rect) {
            let in_use = self.view.in_use().item == Some(item);
            let selected = self.view.picked == item;
            if selected {
                unsafe {
                    let brush = CreateSolidBrush(SURFACE);
                    let old = SelectObject(hdc, HGDIOBJ(brush.0));
                    let old_pen = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                    let _ = RoundRect(
                        hdc,
                        rect.left,
                        rect.top + 2,
                        rect.right,
                        rect.bottom - 2,
                        8,
                        8,
                    );
                    SelectObject(hdc, old_pen);
                    SelectObject(hdc, old);
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                }
                frame(hdc, rect_inset(rect, 0, 2), LINE, 8);
            } else if self.hover == Some(item) {
                fill(hdc, rect_inset(rect, 2, 4), SELECTED);
            }
            let icon = Rect {
                left: rect.left + scale(self.dpi, 8),
                top: rect.top + scale(self.dpi, 12),
                right: rect.left + scale(self.dpi, 24),
                bottom: rect.top + scale(self.dpi, 28),
            };
            self.paint_icon(hdc, item, icon, INK_2);
            let tag = if in_use { "In use" } else { "" };
            let tag_width = if in_use {
                measure(hdc, self.fonts.small, tag) + scale(self.dpi, 12)
            } else {
                0
            };
            let text_right = rect.right - scale(self.dpi, ROW_PAD_RIGHT) - tag_width;
            draw(
                hdc,
                self.fonts.body,
                INK,
                Rect {
                    left: rect.left + scale(self.dpi, ROW_ICON_LEFT),
                    top: rect.top + scale(self.dpi, 4),
                    right: text_right,
                    bottom: rect.top + scale(self.dpi, 24),
                },
                item.title(),
                SINGLE | 0x8 | END_ELLIPSIS,
            );
            draw(
                hdc,
                self.fonts.small,
                INK_3,
                Rect {
                    left: rect.left + scale(self.dpi, ROW_ICON_LEFT),
                    top: rect.top + scale(self.dpi, 22),
                    right: text_right,
                    bottom: rect.top + scale(self.dpi, 38),
                },
                &self.view.subtitle(item),
                SINGLE | 0x8 | END_ELLIPSIS,
            );
            if in_use {
                draw(
                    hdc,
                    self.fonts.small,
                    GREEN_INK,
                    Rect {
                        left: rect.right - scale(self.dpi, 8) - tag_width,
                        top: rect.top + scale(self.dpi, 12),
                        right: rect.right - scale(self.dpi, 8),
                        bottom: rect.top + scale(self.dpi, 28),
                    },
                    tag,
                    SINGLE | V_CENTER,
                );
            }
        }

        /// The entry's icon, drawn in outline: a cube, a server, a cloud, a
        /// circle with a slash. Every offset, stroke and radius is scaled, so
        /// the shapes keep their proportions at every DPI.
        fn paint_icon(&self, hdc: HDC, item: Item, rect: Rect, color: COLORREF) {
            let p = |value: i32| scale(self.dpi, value);
            let (left, top) = (rect.left, rect.top);
            let at = |x: i32, y: i32| (left + p(x), top + p(y));
            let width = p(1).max(1);
            unsafe {
                let pen = CreatePen(PS_SOLID, width, color);
                let old = SelectObject(hdc, HGDIOBJ(pen.0));
                let empty = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                match item {
                    Item::Local(_) => {
                        // A cube: a front face and the edges behind it.
                        let (x1, y1) = at(3, 6);
                        let (x2, y2) = at(12, 15);
                        let _ = RoundRect(hdc, x1, y1, x2, y2, p(2), p(2));
                        let (bx, by) = at(15, 12);
                        let (tx, ty) = at(6, 3);
                        let _ = MoveToEx(hdc, x1, y1, None);
                        let _ = LineTo(hdc, tx, ty);
                        let _ = LineTo(hdc, bx, ty);
                        let _ = LineTo(hdc, bx, by);
                        let _ = LineTo(hdc, x2, y2);
                        let mx = at(12, 6).0;
                        let _ = MoveToEx(hdc, mx, y1, None);
                        let _ = LineTo(hdc, bx, ty);
                    }
                    Item::LocalServer => {
                        // Two stacked units, each with a light.
                        for row in [3, 9] {
                            let (x1, y1) = at(2, row);
                            let (x2, y2) = at(14, row + 5);
                            let _ = RoundRect(hdc, x1, y1, x2, y2, p(2), p(2));
                            let brush = CreateSolidBrush(color);
                            let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
                            let (dx, dy) = at(4, row + 2);
                            let (ex, ey) = at(6, row + 4);
                            let _ = Ellipse(hdc, dx, dy, ex, ey);
                            SelectObject(hdc, old_brush);
                            let _ = DeleteObject(HGDIOBJ(brush.0));
                        }
                    }
                    Item::ChatGpt | Item::OpenAi | Item::Anthropic | Item::OpenCode => {
                        // A cloud: two puffs over a base.
                        let (x1, y1) = at(2, 9);
                        let (x2, y2) = at(14, 15);
                        let _ = RoundRect(hdc, x1, y1, x2, y2, p(4), p(4));
                        let (cx, cy) = at(3, 2);
                        let (dx, dy) = at(11, 10);
                        let _ = Ellipse(hdc, cx, cy, dx, dy);
                    }
                    Item::Off => {
                        let (x1, y1) = at(2, 2);
                        let (x2, y2) = at(14, 14);
                        let _ = Ellipse(hdc, x1, y1, x2, y2);
                        let (sx, sy) = at(4, 12);
                        let (ex, ey) = at(12, 4);
                        let _ = MoveToEx(hdc, sx, sy, None);
                        let _ = LineTo(hdc, ex, ey);
                    }
                }
                SelectObject(hdc, empty);
                SelectObject(hdc, old);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
        }

        fn paint_detail(&self, hdc: HDC, layout: &Layout) {
            let view = &self.view;
            let in_use = view.in_use();
            draw(
                hdc,
                self.fonts.label,
                INK_3,
                layout.in_use_label,
                "In use now",
                SINGLE | V_CENTER,
            );
            let badge = view.privacy();
            let badge_width = measure(hdc, self.fonts.small, badge) + scale(self.dpi, 22);
            let badge_rect = Rect {
                left: layout.in_use_badge.right - badge_width,
                top: layout.in_use_badge.top,
                right: layout.in_use_badge.right,
                bottom: layout.in_use_badge.bottom,
            };
            let name_rect = if layout.in_use_name.top == layout.in_use_badge.top {
                Rect {
                    left: layout.in_use_label.left
                        + measure(hdc, self.fonts.label, "In use now")
                        + scale(self.dpi, 12),
                    right: layout.in_use.right - badge_width,
                    ..layout.in_use_name
                }
            } else {
                layout.in_use_name
            };
            draw(
                hdc,
                self.fonts.strong,
                INK,
                name_rect,
                &in_use.name,
                SINGLE | V_CENTER | END_ELLIPSIS,
            );
            if in_use.explains {
                // Its own line: why nothing runs yet.
                draw(
                    hdc,
                    self.fonts.small,
                    INK_3,
                    layout.in_use_note,
                    &in_use.note,
                    SINGLE | END_ELLIPSIS,
                );
            }
            self.paint_badge(hdc, badge_rect, view.is_private(), badge);
            fill(hdc, layout.divider, LINE_2);
            draw(
                hdc,
                self.fonts.heading,
                INK,
                layout.title,
                view.detail_title(),
                SINGLE | END_ELLIPSIS,
            );
            draw(
                hdc,
                self.fonts.body,
                INK_2,
                layout.where_line,
                &view.where_line(),
                WORD_BREAK | END_ELLIPSIS,
            );
            for (field, rect) in &layout.fields {
                draw(
                    hdc,
                    self.fonts.label,
                    INK,
                    Rect {
                        left: rect.left,
                        top: rect.top - scale(self.dpi, LABEL_HEIGHT),
                        right: rect.right,
                        bottom: rect.top,
                    },
                    self.view.field_label(*field),
                    SINGLE | 0x8,
                );
                let focused = unsafe { GetFocus() == edit_of(self, *field) };
                frame(hdc, *rect, if focused { ACCENT } else { INK_3 }, 4);
            }
            if let Item::Local(spec) = view.picked {
                draw(
                    hdc,
                    self.fonts.body,
                    INK_2,
                    layout.note,
                    &view.local_note(spec),
                    WORD_BREAK,
                );
            } else if view.picked == Item::ChatGpt {
                let note = if view.chatgpt.is_some() {
                    "Signed in with ChatGPT."
                } else {
                    "Howl opens your browser to sign in and waits up to three minutes."
                };
                draw(hdc, self.fonts.body, INK_2, layout.note, note, WORD_BREAK);
            } else if view.picked == Item::OpenCode {
                let note = if view.opencode_signed_in {
                    "Signed in to OpenCode."
                } else {
                    "Paste your OpenCode API key, then press Sign in."
                };
                draw(hdc, self.fonts.body, INK_2, layout.note, note, WORD_BREAK);
            } else if !view.key_note.is_empty() {
                draw(
                    hdc,
                    self.fonts.body,
                    INK_2,
                    layout.note,
                    &view.key_note,
                    WORD_BREAK,
                );
            }
            if let Some(download) = &view.download {
                fill(hdc, layout.progress, SUNK);
                let done = Rect {
                    right: layout.progress.left
                        + layout.progress.width() * download.percent as i32 / 100,
                    ..layout.progress
                };
                fill(hdc, done, SIGNAL);
                draw(
                    hdc,
                    self.fonts.small,
                    INK_3,
                    layout.progress_text,
                    &download.detail(),
                    SINGLE,
                );
            }
            draw(
                hdc,
                self.fonts.label,
                INK_2,
                layout.message,
                &view.message,
                WORD_BREAK,
            );
            let state = view.state_line();
            if !state.is_empty() {
                let in_use = view.picked_is_in_use();
                let text = if in_use {
                    format!("✓ {state}")
                } else {
                    state
                };
                draw(
                    hdc,
                    self.fonts.label,
                    if in_use { GREEN_INK } else { INK_2 },
                    layout.actions,
                    &text,
                    SINGLE | V_CENTER,
                );
            }
        }

        /// The badge beside the in-use line: a lock, or a cloud, in outline.
        fn paint_badge(&self, hdc: HDC, rect: Rect, private: bool, text: &str) {
            let p = |value: i32| scale(self.dpi, value);
            let color = if private { GREEN_INK } else { ONLINE_INK };
            let icon = Rect {
                left: rect.left,
                top: rect.top + p(4),
                right: rect.left + p(14),
                bottom: rect.top + p(18),
            };
            unsafe {
                let pen = CreatePen(PS_SOLID, p(1).max(1), color);
                let old = SelectObject(hdc, HGDIOBJ(pen.0));
                let empty = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                if private {
                    // A lock: a body and the top half of a shackle.
                    let _ = RoundRect(
                        hdc,
                        icon.left + p(3),
                        icon.top + p(6),
                        icon.right - p(3),
                        icon.bottom - p(1),
                        p(2),
                        p(2),
                    );
                    let _ = Arc(
                        hdc,
                        icon.left + p(4),
                        icon.top + p(1),
                        icon.right - p(4),
                        icon.top + p(9),
                        icon.right - p(4),
                        icon.top + p(5),
                        icon.left + p(4),
                        icon.top + p(5),
                    );
                } else {
                    // A cloud, the same shape as the online entries.
                    let _ = RoundRect(
                        hdc,
                        icon.left + p(1),
                        icon.top + p(8),
                        icon.right - p(1),
                        icon.bottom - p(1),
                        p(4),
                        p(4),
                    );
                    let _ = Ellipse(
                        hdc,
                        icon.left + p(4),
                        icon.top + p(2),
                        icon.left + p(12),
                        icon.top + p(10),
                    );
                }
                SelectObject(hdc, empty);
                SelectObject(hdc, old);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
            draw(
                hdc,
                self.fonts.small,
                color,
                Rect {
                    left: rect.left + p(18),
                    ..rect
                },
                text,
                SINGLE | V_CENTER,
            );
        }
    }

    fn edit_of(picker: &Picker, field: Field) -> HWND {
        picker
            .edits
            .iter()
            .find(|(shown, _)| *shown == field)
            .map(|(_, edit)| *edit)
            .unwrap_or_default()
    }

    fn rect_inset(rect: Rect, x: i32, y: i32) -> Rect {
        Rect {
            left: rect.left + x,
            top: rect.top + y,
            right: rect.right - x,
            bottom: rect.bottom - y,
        }
    }

    /// The states the render harness draws: name, DPI and view.
    #[cfg(test)]
    fn render_views() -> Vec<(String, i32, View)> {
        let downloaded = vec![
            OnDisk {
                runtime: true,
                model: true,
            };
            CATALOG.len()
        ];
        let local = LocalSettings {
            enabled: true,
            model: "Qwen3.5-4B".to_owned(),
        };
        let cloud = View {
            local: local.clone(),
            on_disk: downloaded.clone(),
            picked: Item::OpenAi,
            address: "https://api.openai.com/v1".to_owned(),
            model: "gpt-5-mini".to_owned(),
            saved_key: true,
            ..View::default()
        };
        let downloading = View {
            local: local.clone(),
            on_disk: vec![
                downloaded[0],
                OnDisk {
                    runtime: true,
                    model: false,
                },
                downloaded[2],
            ],
            picked: Item::Local(CATALOG[1]),
            download: Some(Download {
                model: CATALOG[1].name,
                percent: 46,
                done: 966_000_000,
                total: 2_147_023_008,
            }),
            ..View::default()
        };
        let local_in_use = View {
            local: local.clone(),
            on_disk: downloaded.clone(),
            picked: Item::Local(CATALOG[0]),
            ..View::default()
        };
        let chatgpt = View {
            local: local.clone(),
            on_disk: downloaded.clone(),
            picked: Item::ChatGpt,
            ..View::default()
        };
        let off = View {
            picked: Item::Off,
            ..View::default()
        };
        let long = View {
            local,
            on_disk: downloaded,
            picked: Item::OpenAi,
            address: "https://a-very-long-subdomain.models.example-company.com/openai/v1"
                .to_owned(),
            model: "m".repeat(200),
            ..View::default()
        };
        let mut views = vec![
            ("local-in-use".to_owned(), 96, local_in_use.clone()),
            ("cloud-selected".to_owned(), 96, cloud.clone()),
            ("download-progress".to_owned(), 96, downloading.clone()),
            ("chatgpt-signed-out".to_owned(), 96, chatgpt),
            ("off".to_owned(), 96, off),
            ("long-text".to_owned(), 96, long),
        ];
        for (name, view) in [
            ("local-in-use", local_in_use),
            ("cloud-selected", cloud),
            ("download-progress", downloading),
        ] {
            views.push((format!("{name}-125"), 120, view.clone()));
            views.push((format!("{name}-150"), 144, view));
        }
        views
    }

    /// Draw each state in a real window and save one PNG per state, returning
    /// the files written. Runs on Windows only; CI uploads them for review.
    #[cfg(test)]
    pub fn render_states(dir: &std::path::Path) -> std::io::Result<Vec<std::path::PathBuf>> {
        std::fs::create_dir_all(dir)?;
        let mut files = Vec::new();
        for (name, dpi, view) in render_views() {
            let (width, height) = (scale(dpi, 712), scale(dpi, 420));
            let (window, picker) = unsafe { render_window(width, height, dpi) };
            set_view(picker, view);
            unsafe {
                let mut client = RECT::default();
                let _ = GetClientRect(picker, &mut client);
                assert_eq!(
                    (client.right, client.bottom),
                    (width, height),
                    "picker size"
                );
            }
            unsafe {
                // Paint the window and its fields now: the test runs no message loop.
                let _ = windows::Win32::Graphics::Gdi::RedrawWindow(
                    Some(window),
                    None,
                    None,
                    windows::Win32::Graphics::Gdi::RDW_INVALIDATE
                        | windows::Win32::Graphics::Gdi::RDW_UPDATENOW
                        | windows::Win32::Graphics::Gdi::RDW_ALLCHILDREN,
                );
            }
            let pixels = unsafe { capture(window, width, height) };
            files.push(write_png(dir, &name, width, height, &pixels)?);
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(window);
            }
        }
        Ok(files)
    }

    /// A host that does nothing, for the render harness.
    #[cfg(test)]
    struct Quiet;

    #[cfg(test)]
    impl Host for Quiet {
        fn event(&mut self, _event: Event) {}
    }

    #[cfg(test)]
    unsafe fn render_window(width: i32, height: i32, dpi: i32) -> (HWND, HWND) {
        use windows::Win32::UI::WindowsAndMessaging::WS_POPUP;
        unsafe {
            let instance = GetModuleHandleW(None).unwrap();
            let class = WNDCLASSW {
                lpfnWndProc: Some(render_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap(),
                hbrBackground: HBRUSH(GetStockObject(NULL_BRUSH).0),
                lpszClassName: w!("HowlModelsRender"),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
            let window = CreateWindowExW(
                Default::default(),
                w!("HowlModelsRender"),
                PCWSTR::null(),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                width,
                height,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .unwrap();
            let picker = create(
                window,
                Rect {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
                dpi,
                Box::new(Quiet),
            )
            .unwrap();
            (window, picker)
        }
    }

    #[cfg(test)]
    unsafe extern "system" fn render_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    /// The primary button, for the interaction test.
    #[cfg(test)]
    pub fn primary_button(window: HWND) -> HWND {
        unsafe { window_of(window) }
            .and_then(|window| window.picker.try_borrow().ok().map(|picker| picker.primary))
            .unwrap_or_default()
    }

    /// Save the window's current pixels as `dir/name.png`, for the harness.
    #[cfg(test)]
    pub(crate) fn save_window_png(
        window: HWND,
        dir: &std::path::Path,
        name: &str,
    ) -> std::io::Result<std::path::PathBuf> {
        let mut client = RECT::default();
        unsafe { GetClientRect(window, &mut client)? };
        let pixels = unsafe { capture(window, client.right, client.bottom) };
        std::fs::create_dir_all(dir)?;
        write_png(dir, name, client.right, client.bottom, &pixels)
    }

    /// Save only `region` (in client coordinates) of the window's pixels.
    #[cfg(test)]
    pub(crate) fn save_window_png_region(
        window: HWND,
        dir: &std::path::Path,
        name: &str,
        region: Rect,
    ) -> std::io::Result<std::path::PathBuf> {
        let mut client = RECT::default();
        unsafe { GetClientRect(window, &mut client)? };
        let left = region.left.clamp(0, client.right);
        let right = region.right.clamp(0, client.right);
        let top = region.top.clamp(0, client.bottom);
        let bottom = region.bottom.clamp(0, client.bottom);
        if right <= left || bottom <= top {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the visible region is empty",
            ));
        }
        let pixels = unsafe { capture(window, client.right, client.bottom) };
        let row = (client.right * 4) as usize;
        let mut shown = Vec::with_capacity(((right - left) * (bottom - top) * 4) as usize);
        for y in top..bottom {
            let start = y as usize * row + (left * 4) as usize;
            shown.extend_from_slice(&pixels[start..start + ((right - left) * 4) as usize]);
        }
        std::fs::create_dir_all(dir)?;
        write_png(dir, name, right - left, bottom - top, &shown)
    }

    /// The window as RGBA rows, top row first.
    #[cfg(test)]
    unsafe fn capture(window: HWND, width: i32, height: i32) -> Vec<u8> {
        use windows::Win32::Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDIBits,
        };
        use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
        unsafe {
            let screen = GetDC(Some(window));
            let memory = CreateCompatibleDC(Some(screen));
            let bitmap = CreateCompatibleBitmap(screen, width, height);
            let old = SelectObject(memory, HGDIOBJ(bitmap.0));
            // What the window really painted, as the overlay screenshots do it.
            // PrintWindow under Wine draws nothing for this window, so the
            // bitmap comes from the window's own DC after a paint.
            let _ = PrintWindow(window, memory, PRINT_WINDOW_FLAGS(0));
            let painted = BitBlt(memory, 0, 0, width, height, Some(screen), 0, 0, SRCCOPY).is_ok();
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels = vec![0u8; (width * height * 4) as usize];
            let lines = GetDIBits(
                memory,
                bitmap,
                0,
                height as u32,
                Some(pixels.as_mut_ptr() as *mut _),
                &mut info,
                DIB_RGB_COLORS,
            );
            SelectObject(memory, old);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(memory);
            ReleaseDC(Some(window), screen);
            assert!(painted, "the window could not be read");
            assert_eq!(lines, height, "the window bitmap was not read");
            for pixel in pixels.chunks_mut(4) {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
            let colors: std::collections::HashSet<&[u8]> = pixels.chunks(4).collect();
            assert!(colors.len() > 8, "the window drew {} colours", colors.len());
            pixels
        }
    }

    #[cfg(test)]
    fn write_png(
        dir: &std::path::Path,
        name: &str,
        width: i32,
        height: i32,
        pixels: &[u8],
    ) -> std::io::Result<std::path::PathBuf> {
        let path = dir.join(format!("{name}.png"));
        let file = std::fs::File::create(&path)?;
        let mut encoder =
            png::Encoder::new(std::io::BufWriter::new(file), width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
        writer
            .write_image_data(pixels)
            .map_err(std::io::Error::other)?;
        Ok(path)
    }

    fn focus_ring(hdc: HDC, rect: Rect) {
        unsafe {
            let pen = CreatePen(PS_SOLID, 2, ACCENT);
            let old = SelectObject(hdc, HGDIOBJ(pen.0));
            let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            let _ = RoundRect(
                hdc,
                rect.left + 2,
                rect.top + 2,
                rect.right - 2,
                rect.bottom - 2,
                8,
                8,
            );
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }
}
