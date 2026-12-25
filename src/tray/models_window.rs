//! The Models window: switch a planner model on or off, and turn the local model on
//! with a model choice and its download. Nothing is switched on before the user has
//! seen what leaves the PC, and every failure is shown in plain words.

use crate::models_picker::{Item, View};
use howlpc::{
    brain::{
        CredentialStore,
        models::{
            self, KeyProvider, ModelFailure, ModelSettings, OPENAI_BASE_URL, OPENCODE_BASE_URL,
            OPENCODE_KEYS_URL, OpenCodeModel, SettingsFile, SignInFailure,
        },
    },
    llm::{
        LocalModelError, LocalSettings, ModelSpec,
        catalog::{GIB, MIB, RUNTIME_BYTES},
        install::OnDisk,
    },
};

/// The default address of a model server on this PC (Ollama's).
pub const LOCAL_SERVER: &str = "http://127.0.0.1:11434/v1";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Provider {
    #[default]
    Off,
    ChatGpt,
    OpenAiKey,
    AnthropicKey,
    LocalServer,
    OpenCode,
}

#[cfg_attr(not(test), allow(dead_code))]
pub const PROVIDERS: [Provider; 6] = [
    Provider::Off,
    Provider::ChatGpt,
    Provider::OpenAiKey,
    Provider::AnthropicKey,
    Provider::LocalServer,
    Provider::OpenCode,
];

impl Provider {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn label(self) -> &'static str {
        match self {
            Provider::Off => "Off (nothing is sent anywhere)",
            Provider::ChatGpt => "Sign in with ChatGPT",
            Provider::OpenAiKey => "My key for an OpenAI-compatible service",
            Provider::AnthropicKey => "My Anthropic key",
            Provider::LocalServer => "A model server on this PC",
            Provider::OpenCode => "Sign in with OpenCode",
        }
    }

    pub fn of(settings: &ModelSettings) -> Self {
        match settings {
            ModelSettings::Off => Provider::Off,
            ModelSettings::ChatGpt { .. } => Provider::ChatGpt,
            ModelSettings::OpenAiCompatible { .. } => Provider::OpenAiKey,
            ModelSettings::Anthropic { .. } => Provider::AnthropicKey,
            ModelSettings::Local { .. } => Provider::LocalServer,
            ModelSettings::OpenCode { .. } => Provider::OpenCode,
        }
    }

    pub fn uses_model(self) -> bool {
        self != Provider::Off
    }

    pub fn uses_address(self) -> bool {
        matches!(self, Provider::OpenAiKey | Provider::LocalServer)
    }

    pub fn default_address(self) -> &'static str {
        match self {
            Provider::OpenAiKey => OPENAI_BASE_URL,
            Provider::LocalServer => LOCAL_SERVER,
            _ => "",
        }
    }

    fn key_provider(self) -> Option<KeyProvider> {
        match self {
            Provider::OpenAiKey => Some(KeyProvider::OpenAiCompatible),
            Provider::AnthropicKey => Some(KeyProvider::Anthropic),
            Provider::OpenCode => Some(KeyProvider::OpenCode),
            _ => None,
        }
    }
}

/// The label beside the key box: OpenCode's own words when it is chosen.
pub fn key_label(provider: Provider) -> &'static str {
    match provider {
        Provider::OpenCode => "Paste your OpenCode API key",
        _ => "API &key:",
    }
}

/// What the user entered. The key is only held until it is saved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form {
    pub provider: Provider,
    pub model: String,
    pub address: String,
    pub key: String,
    /// The ChatGPT account signed in for this choice.
    pub account: Option<String>,
    /// The OpenCode models the last sign-in listed, as the model list shows them.
    pub opencode: Vec<OpenCodeModel>,
}

impl Form {
    pub fn from_settings(settings: &ModelSettings) -> Self {
        let provider = Provider::of(settings);
        let (model, address, account, opencode) = match settings {
            ModelSettings::Off => (String::new(), String::new(), None, Vec::new()),
            ModelSettings::ChatGpt { account, model } => (
                model.clone(),
                String::new(),
                Some(account.clone()),
                Vec::new(),
            ),
            ModelSettings::OpenAiCompatible { base_url, model } => {
                (model.clone(), base_url.clone(), None, Vec::new())
            }
            ModelSettings::Anthropic { model } => (model.clone(), String::new(), None, Vec::new()),
            // The live list is not saved, so the window lists the saved model
            // again from the settings, with the plan it was saved for.
            ModelSettings::OpenCode { model, go } => (
                model.clone(),
                String::new(),
                None,
                vec![OpenCodeModel {
                    id: model.clone(),
                    go: *go,
                }],
            ),
            ModelSettings::Local { url, model } => (model.clone(), url.clone(), None, Vec::new()),
        };
        Self {
            provider,
            model,
            address,
            key: String::new(),
            account,
            opencode,
        }
    }

    /// Switch to another provider, keeping what still applies. The OpenCode list
    /// is kept: it is only shown, and only used, while OpenCode is chosen.
    pub fn choose(&mut self, provider: Provider) {
        if provider == self.provider {
            return;
        }
        if self.provider.uses_address() || self.address.trim().is_empty() {
            self.address = provider.default_address().to_owned();
        }
        self.provider = provider;
        self.key.clear();
    }

    fn base_url(&self) -> String {
        match self.provider {
            Provider::AnthropicKey => models::ANTHROPIC_BASE_URL.to_owned(),
            Provider::OpenCode => OPENCODE_BASE_URL.to_owned(),
            _ => self.address.trim().to_owned(),
        }
    }

    /// The settings to save, or what to fix, in plain words.
    pub fn settings(&self) -> Result<ModelSettings, String> {
        let model = self.model.trim().to_owned();
        if self.provider.uses_model() && model.is_empty() {
            return Err("Enter the name of the model to use.".into());
        }
        let address = self.address.trim().to_owned();
        let settings = match self.provider {
            Provider::Off => ModelSettings::Off,
            Provider::ChatGpt => ModelSettings::ChatGpt {
                account: self.account.clone().ok_or("Sign in with ChatGPT first.")?,
                model,
            },
            Provider::OpenAiKey => ModelSettings::OpenAiCompatible {
                base_url: address,
                model,
            },
            Provider::AnthropicKey => ModelSettings::Anthropic { model },
            Provider::LocalServer => ModelSettings::Local {
                url: address,
                model,
            },
            Provider::OpenCode => {
                let chosen = self.opencode.iter().find(|listed| listed.id == model);
                ModelSettings::OpenCode {
                    model: chosen.map_or(model, |listed| listed.id.clone()),
                    go: chosen.is_some_and(|listed| listed.go),
                }
            }
        };
        settings.validate().map_err(|_| self.invalid())?;
        Ok(settings)
    }

    fn invalid(&self) -> String {
        if self.model.trim().chars().any(char::is_control) || self.model.trim().len() > 200 {
            return "The model name is not valid.".into();
        }
        match self.provider {
            Provider::OpenAiKey => {
                "Enter the service address, starting with https:// (http:// only for a server on this PC).".into()
            }
            Provider::LocalServer => {
                "Enter the address of a server on this PC, such as http://127.0.0.1:11434/v1.".into()
            }
            _ => ModelFailure::InvalidSettings.message().into(),
        }
    }

    /// Whether a key is saved for this provider and address, in plain words.
    pub fn key_status(&self, credentials: &CredentialStore) -> String {
        let Some(provider) = self.provider.key_provider() else {
            return String::new();
        };
        match models::has_api_key(credentials, provider, &self.base_url()) {
            Ok(true) => "A key is saved. Leave the box empty to keep it.".into(),
            Ok(false) => "No key is saved for this service yet.".into(),
            Err(failure) => failure.message().into(),
        }
    }

    /// Whether an OpenCode key is saved, so the window offers sign-out.
    pub fn has_opencode_key(&self, credentials: &CredentialStore) -> bool {
        models::has_api_key(credentials, KeyProvider::OpenCode, OPENCODE_BASE_URL).unwrap_or(false)
    }

    /// What the OpenCode button says for the saved state. Signing out is the
    /// Forget button's job, so this button never repeats it.
    // Used by the sign-out test, which runs off Windows only.
    #[allow(dead_code)]
    pub fn opencode_button(&self, credentials: &CredentialStore, opened: bool) -> &'static str {
        if !opened || self.has_opencode_key(credentials) {
            "Sign in with OpenCode"
        } else {
            "Sign in"
        }
    }

    /// What pressing the OpenCode button does. The key in the box is checked only
    /// while OpenCode is the chosen provider, so another provider's key is never
    /// sent to OpenCode.
    pub fn opencode_press(&self, opened: bool) -> OpenCodePress {
        if self.provider != Provider::OpenCode {
            return OpenCodePress::Refuse;
        }
        if !opened {
            OpenCodePress::Open
        } else if self.key.trim().is_empty() {
            OpenCodePress::Empty
        } else {
            OpenCodePress::Check
        }
    }

    /// The result of pressing Sign in, as the label to show. A success fills the
    /// model list and clears the key box, since the key is now saved; it changes
    /// the model only while OpenCode is still the chosen provider.
    pub fn opencode_signed_in(
        &mut self,
        result: Result<Vec<OpenCodeModel>, SignInFailure>,
    ) -> String {
        match result {
            Ok(listed) => {
                if self.provider == Provider::OpenCode {
                    self.model = listed
                        .first()
                        .map(|model| model.id.clone())
                        .unwrap_or_default();
                }
                self.opencode = listed;
                self.key.clear();
                "Signed in to OpenCode".into()
            }
            Err(failure) => failure.message().into(),
        }
    }

    /// Sign out: forget the saved key and the models it listed.
    pub fn sign_out_opencode(&mut self, credentials: &CredentialStore) -> String {
        match models::forget_api_key(credentials, KeyProvider::OpenCode, OPENCODE_BASE_URL) {
            Ok(_) => {
                self.opencode.clear();
                "Signed out of OpenCode.".into()
            }
            Err(failure) => failure.message().into(),
        }
    }
}

/// What pressing the OpenCode button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenCodePress {
    /// Open the Console and wait for a key.
    Open,
    /// Check the pasted key with OpenCode.
    Check,
    /// The box is empty: ask for the key.
    Empty,
    /// Another provider is chosen: never send its key to OpenCode.
    Refuse,
}

/// What saving the form does next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// Switch every model off; nothing is sent, so nothing needs confirming.
    SwitchOff,
    /// Show this privacy notice, and switch on only when the user accepts it.
    Notice(String),
}

/// Check the form before anything is saved or shown.
pub fn check(form: &Form, credentials: &CredentialStore) -> Result<Next, String> {
    let settings = form.settings()?;
    if settings == ModelSettings::Off {
        return Ok(Next::SwitchOff);
    }
    if form.provider == Provider::OpenCode {
        // The key is checked, and saved, by Sign in only; the box is never saved
        // unchecked, so Switch on uses only the saved key.
        match models::has_api_key(credentials, KeyProvider::OpenCode, &form.base_url()) {
            Ok(true) => {}
            Ok(false) => return Err("Sign in with OpenCode first.".into()),
            Err(failure) => return Err(failure.message().into()),
        }
    } else if let Some(provider) = form.provider.key_provider()
        && form.key.trim().is_empty()
    {
        match models::has_api_key(credentials, provider, &form.base_url()) {
            Ok(true) => {}
            Ok(false) => return Err("Paste your API key, then press Use this model.".into()),
            Err(failure) => return Err(failure.message().into()),
        }
    }
    Ok(Next::Notice(models::privacy_notice(&settings)))
}

/// What "What is sent?" explains for the picked entry.
pub fn what_is_sent(view: &View, form: &Form) -> String {
    match view.picked {
        Item::Off | Item::Local(_) => view.where_line(),
        picked => form
            .settings()
            .ok()
            .filter(|settings| Item::of(settings) == picked)
            .map(|settings| models::privacy_notice(&settings))
            .unwrap_or_else(|| view.where_line()),
    }
}

/// Save Off and keep the provider that was on, so its fields come back after a
/// restart. This is the only write on the switch-off path; nothing is written
/// when models.json already says Off.
pub fn keep_last_and_turn_off(file: &SettingsFile, saved: &ModelSettings) -> Result<(), String> {
    if *saved == ModelSettings::Off {
        return Ok(());
    }
    file.save_with_last(&ModelSettings::Off, Some(saved))
        .map_err(|failure| failure.message().to_owned())
}

/// What a cancelled download leaves behind, in plain words. The runtime may
/// already be installed before the model part is cancelled.
pub fn canceled_message(runtime_installed: bool) -> &'static str {
    if runtime_installed {
        "Download canceled. The runtime is installed, but the model was not kept."
    } else {
        "Download canceled. Nothing was kept."
    }
}

/// Save what [`check`] allowed. `accepted` is the user's answer to the notice.
pub fn commit(
    form: &Form,
    next: &Next,
    accepted: bool,
    file: &SettingsFile,
    credentials: &CredentialStore,
) -> Result<String, String> {
    let settings = form.settings()?;
    match next {
        Next::SwitchOff => {
            models::switch_off(file).map_err(|failure| failure.message().to_owned())?;
            Ok("Models are off. Nothing is sent anywhere.".into())
        }
        Next::Notice(_) if !accepted => Ok("Nothing was switched on.".into()),
        Next::Notice(_) => {
            let key = form.key.trim();
            let key = (form.provider != Provider::OpenCode && !key.is_empty()).then_some(key);
            models::switch_on(file, credentials, &settings, key)
                .map_err(|failure| failure.message().to_owned())?;
            Ok(format!("Switched on: {}.", settings.label()))
        }
    }
}

/// [`check`] then [`commit`], with `confirm` answering the notice, as the window
/// does across its question box.
#[cfg(all(test, not(windows)))]
pub fn apply(
    form: &Form,
    file: &SettingsFile,
    credentials: &CredentialStore,
    confirm: impl FnOnce(&str) -> bool,
) -> Result<String, String> {
    let next = check(form, credentials)?;
    let accepted = match &next {
        Next::SwitchOff => true,
        Next::Notice(notice) => confirm(notice),
    };
    commit(form, &next, accepted, file, credentials)
}

/// Forget the key saved for the form's provider and the address it shows.
pub fn forget_key(form: &Form, credentials: &CredentialStore) -> String {
    match form.provider.key_provider() {
        Some(provider) => match models::forget_api_key(credentials, provider, &form.base_url()) {
            Ok(true) => "The saved key is forgotten.".into(),
            Ok(false) => "No key is saved for this service, so nothing was forgotten.".into(),
            Err(failure) => failure.message().into(),
        },
        None => String::new(),
    }
}

fn gigabytes(bytes: u64) -> String {
    if bytes >= GIB {
        format!("{:.1} GB", bytes as f64 / GIB as f64)
    } else {
        format!("{} MB", bytes.div_ceil(MIB))
    }
}

/// Editable model combo: CBS_DROPDOWN (2) with CBS_AUTOHSCROLL (0x40). On a combo,
/// 0x80 is CBS_OEMCONVERT, not ES_AUTOHSCROLL, and would stop long typed names.
#[cfg_attr(not(test), allow(dead_code))]
pub const MODEL_COMBO_STYLE: u32 = 0x0002 | 0x0040;
/// Widths in 96-dpi units of the controls whose text the brief fixes.
#[cfg_attr(not(test), allow(dead_code))]
pub const KEY_LABEL_WIDTH: i32 = 216;
#[cfg_attr(not(test), allow(dead_code))]
pub const FORGET_WIDTH: i32 = 152;

/// The window's client size in 96-dpi units. It fits a 1366x768 screen at 125%, whose
/// work area is 708 px tall.
pub const WIDTH: i32 = 760;
pub const HEIGHT: i32 = 520;
/// The top of the Download and Close row, the lowest controls.
pub const BOTTOM_ROW: i32 = 476;
pub const BUTTON_HEIGHT: i32 = 30;
const _: () = assert!(BOTTOM_ROW + BUTTON_HEIGHT < HEIGHT);

/// Where a `width` by `height` window goes in a work area given as left, top, right,
/// bottom: centred, and moved inside it where it would stick out, so its caption and
/// bottom buttons stay on screen.
pub fn place(work: [i32; 4], width: i32, height: i32) -> (i32, i32) {
    let [left, top, right, bottom] = work;
    let fit = |start: i32, end: i32, size: i32| {
        (start + (end - start - size) / 2).clamp(start, (end - size).max(start))
    };
    (fit(left, right, width), fit(top, bottom, height))
}

/// The outer size of the Models window, never larger than the work area it opens in.
pub fn fit_size(work: [i32; 4], width: i32, height: i32) -> (i32, i32) {
    let [left, top, right, bottom] = work;
    (
        width.min((right - left).max(1)),
        height.min((bottom - top).max(1)),
    )
}

const MARGIN: i32 = 24;
const HEADER: i32 = 80;
const LEAD: &str =
    "Pick what plans tasks with several steps. Single commands always use Howl's own rules.";

/// The heading's height for a client of `width`: the lead wraps when narrow.
pub fn header_height(width: i32, dpi: i32) -> i32 {
    let s = |value: i32| (value * dpi + 48) / 96;
    let available = width - 2 * s(MARGIN);
    let lines = crate::models_picker::wrapped_lines(dpi, available.max(0), LEAD).max(1);
    s(HEADER).max(s(48) + lines * s(18) + s(8))
}

/// Where the picker sits inside a Models window client of `width` by `height`.
pub fn picker_bounds(width: i32, height: i32, dpi: i32) -> [i32; 4] {
    let s = |value: i32| (value * dpi + 48) / 96;
    let left = s(MARGIN);
    let top = header_height(width, dpi);
    [
        left,
        top,
        (width - left).max(left),
        (height - s(20)).max(top),
    ]
}

/// One local model as the list shows it.
#[cfg_attr(not(test), allow(dead_code))]
pub fn model_line(spec: &ModelSpec) -> String {
    format!(
        "{} · {} download · needs {} free",
        spec.name,
        gigabytes(spec.bytes),
        gigabytes(spec.min_available)
    )
}

/// Bytes still to download for `spec`.
pub fn download_bytes(spec: &ModelSpec, on_disk: OnDisk) -> u64 {
    (if on_disk.runtime { 0 } else { RUNTIME_BYTES }) + if on_disk.model { 0 } else { spec.bytes }
}

/// The local model's state in plain words.
#[cfg_attr(not(test), allow(dead_code))]
pub fn local_status(settings: &LocalSettings, on_disk: OnDisk) -> String {
    let Some(spec) = settings.spec() else {
        return "Choose a local model.".into();
    };
    let missing = download_bytes(spec, on_disk);
    match (settings.enabled, missing) {
        (true, 0) => format!("On. {} is downloaded and runs only on this PC.", spec.name),
        (false, 0) => format!("Off. {} is downloaded.", spec.name),
        (true, bytes) => format!(
            "On, but not downloaded yet: {} to download. Press Download.",
            gigabytes(bytes)
        ),
        (false, bytes) => format!("Off. Turning it on needs a {} download.", gigabytes(bytes)),
    }
}

/// The question asked before a download starts.
pub fn download_question(spec: &ModelSpec, on_disk: OnDisk) -> Option<String> {
    let bytes = download_bytes(spec, on_disk);
    (bytes > 0).then(|| {
        let mut parts = Vec::new();
        if !on_disk.model {
            parts.push(format!("{} from Hugging Face ({})", spec.name, gigabytes(spec.bytes)));
        }
        if !on_disk.runtime {
            parts.push(format!(
                "the llama.cpp runtime from GitHub ({})",
                gigabytes(RUNTIME_BYTES)
            ));
        }
        format!(
            "Download {}? That is {} in all. Each file is checked against its pinned checksum, and the model then runs only on this PC.",
            parts.join(" and "),
            gigabytes(bytes)
        )
    })
}

/// A local model error as a sentence of its own.
pub fn local_error(error: &LocalModelError) -> String {
    let text = error.to_string();
    let text = text.trim().trim_end_matches('.');
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// What a provider's fields held, kept while the window is open, so picking
/// another entry and coming back restores them.
#[derive(Clone, Debug, Default)]
pub struct Remembered(Vec<(Provider, Kept)>);

/// The fields of one provider, as the user left them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub model: String,
    pub address: String,
}

impl Remembered {
    fn keep(&mut self, provider: Provider, form: &Form) {
        let kept = Kept {
            model: form.model.clone(),
            address: form.address.clone(),
        };
        match self.0.iter_mut().find(|(saved, _)| *saved == provider) {
            Some((_, saved)) => *saved = kept,
            None => self.0.push((provider, kept)),
        }
    }

    fn get(&self, provider: Provider) -> Option<&Kept> {
        self.0
            .iter()
            .find(|(saved, _)| *saved == provider)
            .map(|(_, kept)| kept)
    }
}

/// Move the form to `provider`, keeping what the last one held so it comes
/// back when that provider is picked again. The key box is always cleared:
/// a saved key is read from Credential Manager, never carried in memory.
pub fn switch(form: &mut Form, remembered: &mut Remembered, provider: Provider) {
    if form.provider == provider {
        return;
    }
    remembered.keep(form.provider, form);
    form.choose(provider);
    match remembered.get(provider) {
        Some(kept) => {
            form.model = kept.model.clone();
            form.address = kept.address.clone();
        }
        // A provider not seen yet starts empty; the address keeps the default.
        None => form.model.clear(),
    }
}

#[cfg(windows)]
pub(super) use ui::{dialog_message, embed, in_use_now, open};
#[cfg(all(windows, test))]
pub(super) use ui::{picked_now, set_picked_now};

/// The window itself. It runs on the tray's UI thread; sign-in and downloads run on
/// their own threads and report back through `EVENTS`.
#[cfg(windows)]
#[allow(unsafe_code)]
mod ui {
    use super::*;
    use crate::models_picker::{
        self, Download, Event as PickerEvent, Field, Host, Item, Press, Rect, Secondary, View,
    };
    use howlpc::{
        brain::ChatGptSignIn,
        llm::{LocalInstall, LocalSettingsFile, catalog::KNOWN, memory::system_memory},
    };
    use std::{
        cell::RefCell,
        sync::{
            Arc, Mutex, PoisonError,
            atomic::{AtomicBool, AtomicIsize, Ordering},
        },
        thread,
    };
    use windows::{
        Win32::{
            Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
            Graphics::Gdi::{
                BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush,
                DEFAULT_CHARSET, DEFAULT_PITCH, DeleteObject, EndPaint, FW_NORMAL, FW_SEMIBOLD,
                FillRect, GetStockObject, HBRUSH, HFONT, HGDIOBJ, InvalidateRect, NULL_BRUSH,
                OUT_DEFAULT_PRECIS, PAINTSTRUCT,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                HiDpi::GetDpiForSystem, Input::KeyboardAndMouse::VK_ESCAPE, Shell::ShellExecuteW,
                WindowsAndMessaging::*,
            },
        },
        core::{PCWSTR, w},
    };

    const CLASS: PCWSTR = w!("HowlPCModelsWindow");
    const EVENT: u32 = WM_APP + 41;
    const REFRESH: u32 = WM_APP + 42;

    // The page's colours (assets/brand/README.md and the preview).
    const INK: COLORREF = COLORREF(0x0022_1E1F);
    const INK_2: COLORREF = COLORREF(0x005B_5255);
    const BG: COLORREF = COLORREF(0x00F2_F5F7);

    /// Results from the sign-in and download threads.
    enum Event {
        SignedIn(Result<(String, String, Option<String>), String>),
        OpenCodeSignedIn(Result<Vec<OpenCodeModel>, SignInFailure>),
        Progress { percent: u8, done: u64, total: u64 },
        Downloaded(Result<(), String>),
    }

    /// A question box to show once the window's state is released.
    enum Modal {
        Notice(Next),
        /// The question, the model, and what was on disk when it was asked.
        Download(String, &'static ModelSpec, OnDisk),
        Explain(String),
    }

    impl Modal {
        fn ask(&self, window: HWND) -> bool {
            let (text, title, style) = match self {
                Modal::Notice(Next::Notice(notice)) => (
                    format!("{notice}\r\n\r\nSwitch this model on?"),
                    w!("Howl · What is sent"),
                    MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONINFORMATION,
                ),
                Modal::Notice(Next::SwitchOff) => return true,
                Modal::Download(question, ..) => (
                    question.clone(),
                    w!("Howl · Download the local model"),
                    MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONINFORMATION,
                ),
                Modal::Explain(text) => (
                    text.clone(),
                    w!("Howl · What is sent"),
                    MB_OK | MB_ICONINFORMATION,
                ),
            };
            let text = wide(&text);
            unsafe { MessageBoxW(Some(window), PCWSTR(text.as_ptr()), title, style) == IDOK }
        }
    }

    static EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());
    static WINDOW: AtomicIsize = AtomicIsize::new(0);

    fn post(event: Event) {
        EVENTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
        let window = WINDOW.load(Ordering::Relaxed);
        if window != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(window as *mut _)), EVENT, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// A running local-model download.
    struct Downloading {
        spec: &'static ModelSpec,
        percent: u8,
        done: u64,
        total: u64,
        stop: Arc<AtomicBool>,
        canceled: bool,
    }

    struct Ui {
        window: HWND,
        dpi: i32,
        picker: HWND,
        /// Pickers embedded in other windows, kept in step with this one: one Ui
        /// decides what is in use, so no two pickers can disagree.
        embedded: Vec<HWND>,
        form: Form,
        /// models.json as saved: the one source of truth for what is in use.
        saved: ModelSettings,
        /// Whether models.json could not be read: nothing runs until it is fixed.
        settings_error: bool,
        local: LocalSettings,
        remembered: Remembered,
        picked: Item,
        busy: bool,
        opencode_opened: bool,
        message: String,
        download: Option<Downloading>,
        _fonts: [HFONT; 2],
    }

    thread_local! {
        static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    }

    fn settings_file() -> Option<SettingsFile> {
        SettingsFile::default_location()
    }

    fn local_file() -> Option<LocalSettingsFile> {
        LocalSettingsFile::default_location()
    }

    fn install() -> Option<LocalInstall> {
        LocalInstall::default_root().map(LocalInstall::new)
    }

    fn on_disk(spec: &ModelSpec) -> OnDisk {
        match install() {
            Some(install) => install.on_disk(spec),
            None => OnDisk {
                runtime: false,
                model: false,
            },
        }
    }

    fn provider_of(item: Item) -> Option<Provider> {
        match item {
            Item::Local(_) => None,
            Item::LocalServer => Some(Provider::LocalServer),
            Item::ChatGpt => Some(Provider::ChatGpt),
            Item::OpenAi => Some(Provider::OpenAiKey),
            Item::Anthropic => Some(Provider::AnthropicKey),
            Item::OpenCode => Some(Provider::OpenCode),
            Item::Off => Some(Provider::Off),
        }
    }

    /// The picker's host: every action goes back to the window's state. `owner` is
    /// the window a question's box belongs to.
    struct Events {
        owner: HWND,
    }

    impl Host for Events {
        fn event(&mut self, event: PickerEvent) {
            let mut modal = with_ui(|ui| ui.picker_event(event)).flatten();
            if let Some(question) = modal.take() {
                let yes = question.ask(self.owner);
                with_ui(|ui| ui.answered(question, yes));
            }
            with_ui(|ui| ui.refresh());
        }
    }

    /// Show the window, reading the saved choices again.
    pub fn open() {
        let created = UI.with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else {
                return false;
            };
            // A window destroyed behind the saved handle is made again.
            if slot
                .as_ref()
                .is_some_and(|ui| !unsafe { IsWindow(Some(ui.window)) }.as_bool())
            {
                *slot = None;
            }
            if slot.is_none() {
                match unsafe { create() } {
                    Ok(ui) => *slot = Some(ui),
                    Err(_) => return false,
                }
            }
            if let Some(ui) = slot.as_mut() {
                ui.reload();
                unsafe {
                    let _ = ShowWindow(ui.window, SW_SHOW);
                    let _ = SetForegroundWindow(ui.window);
                }
                models_picker::focus_list(ui.picker);
            }
            true
        });
        if !created {
            unsafe {
                let _ = MessageBoxW(
                    None,
                    w!("Howl could not open the Models window."),
                    w!("Howl · Models"),
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
    }

    /// Host the model picker in another window, sharing this window's state: one Ui
    /// decides what is in use, so the two can never disagree. The Models window itself
    /// stays hidden; it only holds the state and the message queue. Returns the
    /// embedded picker's handle.
    pub fn embed(parent: HWND, rect: Rect, dpi: i32) -> Option<HWND> {
        UI.with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else {
                return None;
            };
            if slot.is_none() {
                match unsafe { create() } {
                    Ok(ui) => *slot = Some(ui),
                    Err(_) => return None,
                }
                if let Some(ui) = slot.as_mut() {
                    // The saved choices, read once: later opens keep what the user
                    // was doing, as the Models window does.
                    ui.reload();
                }
            }
            let ui = slot.as_mut()?;
            let picker =
                models_picker::create(parent, rect, dpi, Box::new(Events { owner: parent }))?;
            ui.embedded.push(picker);
            models_picker::set_view(picker, ui.view());
            Some(picker)
        })
    }

    /// The list entry the window has picked, for a test of another host.
    #[cfg(test)]
    pub fn picked_now() -> Option<Item> {
        with_ui(|ui| ui.picked)
    }

    /// Set the pick for a test of another host, so a key press has a known start.
    #[cfg(test)]
    pub fn set_picked_now(item: Item) {
        with_ui(|ui| {
            ui.picked = item;
            ui.refresh();
        });
    }

    /// The one model a task will use, with whether anything leaves this PC with it:
    /// the same [`View`] the picker draws its "In use now" line from.
    pub fn in_use_now() -> models_picker::InUse {
        if let Some(line) = with_ui(|ui| ui.view().in_use()) {
            return line;
        }
        // No window yet: read what the in-use line needs, from the same files.
        let settings = settings_file()
            .and_then(|file| file.load().ok())
            .unwrap_or(ModelSettings::Off);
        let total = system_memory().map(|memory| memory.total);
        let local = match local_file() {
            Some(file) => file.load_or_default(total),
            None => LocalSettings::default_for(total),
        };
        View {
            settings,
            local,
            on_disk: KNOWN.iter().map(|spec| on_disk(spec)).collect(),
            ..View::default()
        }
        .in_use()
    }

    /// Open the window, paint it and save its pixels, for the render harness.
    #[cfg(test)]
    pub fn render_to_png(dir: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
        open();
        let window = HWND(WINDOW.load(Ordering::Relaxed) as *mut _);
        if window.is_invalid() {
            return Err(std::io::Error::other("the Models window did not open"));
        }
        unsafe {
            // Paint the window, the picker and its fields now: the test runs no message loop.
            let _ = windows::Win32::Graphics::Gdi::RedrawWindow(
                Some(window),
                None,
                None,
                windows::Win32::Graphics::Gdi::RDW_INVALIDATE
                    | windows::Win32::Graphics::Gdi::RDW_UPDATENOW
                    | windows::Win32::Graphics::Gdi::RDW_ALLCHILDREN,
            );
        }
        let file = models_picker::save_window_png(window, dir, "models-window")?;
        unsafe {
            let _ = ShowWindow(window, SW_HIDE);
        }
        Ok(file)
    }

    /// Render the Models window at `dpi` on a work area given as left, top, right,
    /// bottom. Saves only the part of the window inside that work area, as someone
    /// on that screen would see it. Returns the PNG and the window's outer rect.
    #[cfg(test)]
    pub fn render_scaled(
        dir: &std::path::Path,
        name: &str,
        dpi: i32,
        work: [i32; 4],
    ) -> std::io::Result<(std::path::PathBuf, [i32; 4])> {
        let mut ui = unsafe { create_at(dpi, Some(work)) }.map_err(std::io::Error::other)?;
        ui.reload();
        UI.with(|cell| {
            if let Some(old) = cell.borrow_mut().take() {
                unsafe {
                    let _ = DestroyWindow(old.window);
                }
            }
            *cell.borrow_mut() = Some(ui);
        });
        let window = HWND(WINDOW.load(Ordering::Relaxed) as *mut _);
        unsafe {
            let _ = ShowWindow(window, SW_SHOW);
            let _ = windows::Win32::Graphics::Gdi::RedrawWindow(
                Some(window),
                None,
                None,
                windows::Win32::Graphics::Gdi::RDW_INVALIDATE
                    | windows::Win32::Graphics::Gdi::RDW_UPDATENOW
                    | windows::Win32::Graphics::Gdi::RDW_ALLCHILDREN,
            );
        }
        let mut client = RECT::default();
        let mut outer = RECT::default();
        let mut origin = windows::Win32::Foundation::POINT::default();
        unsafe {
            let _ = GetClientRect(window, &mut client);
            let _ = GetWindowRect(window, &mut outer);
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(window, &mut origin);
        }
        let visible = Rect {
            left: (work[0] - origin.x).clamp(0, client.right),
            top: (work[1] - origin.y).clamp(0, client.bottom),
            right: (work[2] - origin.x).clamp(0, client.right),
            bottom: (work[3] - origin.y).clamp(0, client.bottom),
        };
        let file = models_picker::save_window_png_region(window, dir, name, visible)?;
        Ok((file, [outer.left, outer.top, outer.right, outer.bottom]))
    }

    /// Drive the real window: three Up presses pick OpenAI-compatible, then its
    /// one button is pressed with no key saved. Returns the window's message.
    #[cfg(test)]
    pub fn exercise_pick() -> String {
        use windows::Win32::UI::Input::KeyboardAndMouse::VK_UP;
        open();
        // The window opens on the local model when it is chosen by default,
        // so start from a known row for a fixed number of key presses.
        with_ui(|ui| {
            ui.picked = Item::Off;
            ui.refresh();
        });
        let picker = with_ui(|ui| ui.picker).expect("the picker");
        models_picker::focus_list(picker);
        for _ in 0..3 {
            unsafe {
                SendMessageW(
                    picker,
                    WM_KEYDOWN,
                    Some(WPARAM(VK_UP.0 as usize)),
                    Some(LPARAM(0)),
                );
            }
        }
        let picked = with_ui(|ui| ui.picked).expect("the window");
        assert_eq!(picked, Item::OpenAi, "three Up presses from Off");
        let primary = models_picker::primary_button(picker);
        assert!(!primary.is_invalid(), "the one button is shown");
        unsafe {
            SendMessageW(primary, BM_CLICK, None, None);
        }
        let message = with_ui(|ui| ui.message.clone()).expect("the window");
        unsafe {
            let window = HWND(WINDOW.load(Ordering::Relaxed) as *mut _);
            let _ = ShowWindow(window, SW_HIDE);
        }
        message
    }

    /// Close and reopen the window while a download and a sign-in run: both
    /// keep their state, so the Cancel stays reachable.
    #[cfg(test)]
    pub fn exercise_reopen() -> (bool, bool, Option<String>) {
        open();
        let spec = KNOWN[0];
        let stop = Arc::new(AtomicBool::new(false));
        with_ui(|ui| {
            ui.picked = Item::Local(spec);
            ui.download = Some(Downloading {
                spec,
                percent: 46,
                done: 1,
                total: 2,
                stop,
                canceled: false,
            });
            ui.busy = true;
            ui.refresh();
        });
        let window = HWND(WINDOW.load(Ordering::Relaxed) as *mut _);
        unsafe {
            SendMessageW(window, WM_CLOSE, None, None);
        }
        open();
        let (kept, busy, primary) = with_ui(|ui| {
            let kept = ui.download.is_some();
            let busy = ui.busy;
            ui.busy = false;
            ui.refresh();
            (kept, busy, ui.view().primary().map(|primary| primary.label))
        })
        .expect("the window");
        unsafe {
            let _ = ShowWindow(window, SW_HIDE);
        }
        (kept, busy, primary)
    }

    /// The stop matrix: a cancelled question starts nothing, and a cancel
    /// after the download finished is not carried over.
    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    pub fn exercise_cancel() -> (bool, String, bool, bool, String, String, Option<String>) {
        open();
        let spec = KNOWN[0];
        // Before dispatch: the question is answered No.
        let question = with_ui(|ui| {
            ui.picked = Item::Local(spec);
            ui.refresh();
            ui.press(Press::Download)
        })
        .flatten();
        if let Some(modal) = question {
            with_ui(|ui| ui.answered(modal, false));
        }
        let (started, message, offered) = with_ui(|ui| {
            (
                ui.download.is_some(),
                ui.message.clone(),
                ui.view().primary().map(|primary| primary.label),
            )
        })
        .expect("the window");
        // In flight, cancelled, then finished: a late cancel says nothing new.
        let stop = Arc::new(AtomicBool::new(false));
        with_ui(|ui| {
            ui.picked = Item::Local(spec);
            ui.download = Some(Downloading {
                spec,
                percent: 46,
                done: 1,
                total: 2,
                stop: Arc::clone(&stop),
                canceled: false,
            });
            ui.message = "Starting the download…".to_owned();
            ui.refresh();
        });
        with_ui(|ui| ui.press(Press::CancelDownload));
        let (canceled, stopped) = with_ui(|ui| {
            (
                ui.download
                    .as_ref()
                    .is_some_and(|download| download.canceled),
                stop.load(Ordering::Relaxed),
            )
        })
        .expect("the window");
        with_ui(|ui| ui.worker(Event::Downloaded(Ok(()))));
        let finished = with_ui(|ui| ui.message.clone()).expect("the window");
        with_ui(|ui| {
            ui.press(Press::CancelDownload);
        });
        let late = with_ui(|ui| ui.message.clone()).expect("the window");
        let window = HWND(WINDOW.load(Ordering::Relaxed) as *mut _);
        unsafe {
            let _ = ShowWindow(window, SW_HIDE);
        }
        (started, message, canceled, stopped, finished, late, offered)
    }

    /// Tab, Enter and Esc for the window while it is in front.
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
            let picker = UI
                .with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|slot| slot.as_ref().map(|ui| ui.picker))
                })
                .unwrap_or_default();
            if !picker.is_invalid() && models_picker::dialog_message(picker, msg) {
                return true;
            }
            IsDialogMessageW(window, msg).as_bool()
        }
    }

    fn scale(dpi: i32, value: i32) -> i32 {
        (value * dpi + 48) / 96
    }

    /// The desktop's work area, in screen pixels, when Windows reports it.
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
        .is_ok()
        .then_some([work.left, work.top, work.right, work.bottom])
    }

    unsafe fn create() -> windows::core::Result<Ui> {
        let dpi = unsafe { GetDpiForSystem() } as i32;
        unsafe { create_at(dpi, work_area()) }
    }

    unsafe fn create_at(dpi: i32, work: Option<[i32; 4]>) -> windows::core::Result<Ui> {
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: HBRUSH(GetStockObject(NULL_BRUSH).0),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&class);
            let style = WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0);
            let mut frame = RECT {
                right: scale(dpi, WIDTH),
                bottom: scale(dpi, HEIGHT),
                ..Default::default()
            };
            AdjustWindowRectEx(&mut frame, style, false, WS_EX_TOOLWINDOW)?;
            let (width, height) = (frame.right - frame.left, frame.bottom - frame.top);
            let (width, height, x, y) = match work {
                Some(work) => {
                    let (width, height) = fit_size(work, width, height);
                    let (x, y) = place(work, width, height);
                    (width, height, x, y)
                }
                None => (width, height, CW_USEDEFAULT, CW_USEDEFAULT),
            };
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS,
                w!("Howl · Models"),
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
            let body = font(14, FW_NORMAL.0 as i32);
            let heading = font(20, FW_SEMIBOLD.0 as i32);
            let mut client = RECT::default();
            let _ = GetClientRect(window, &mut client);
            let bounds = picker_bounds(client.right, client.bottom, dpi);
            let picker = models_picker::create(
                window,
                Rect {
                    left: bounds[0],
                    top: bounds[1],
                    right: bounds[2],
                    bottom: bounds[3],
                },
                dpi,
                Box::new(Events { owner: window }),
            )
            .unwrap_or_default();
            Ok(Ui {
                window,
                dpi,
                picker,
                embedded: Vec::new(),
                form: Form::default(),
                saved: ModelSettings::Off,
                settings_error: false,
                local: LocalSettings::default_for(None),
                remembered: Remembered::default(),
                picked: Item::Off,
                busy: false,
                opencode_opened: false,
                message: String::new(),
                download: None,
                _fonts: [body, heading],
            })
        }
    }

    fn with_ui<R>(action: impl FnOnce(&mut Ui) -> R) -> Option<R> {
        UI.with(|cell| match cell.try_borrow_mut() {
            Ok(mut slot) => slot.as_mut().map(action),
            Err(_) => None,
        })
    }

    impl Ui {
        /// Read the saved choices again and start from what is in use.
        fn reload(&mut self) {
            let (saved, last, message, settings_error) = match settings_file() {
                Some(file) => match file.load_with_last() {
                    Ok((settings, last)) => (settings, last, String::new(), false),
                    Err(failure) => (ModelSettings::Off, None, failure.message().to_owned(), true),
                },
                None => (
                    ModelSettings::Off,
                    None,
                    "The settings folder is not available, so nothing can be saved.".to_owned(),
                    false,
                ),
            };
            self.saved = saved.clone();
            self.settings_error = settings_error;
            self.form = Form::from_settings(&saved);
            self.message = message;
            self.opencode_opened = false;
            // A running download keeps its Cancel and a sign-in keeps its busy
            // guard: closing the window only hides it.
            let total = system_memory().map(|memory| memory.total);
            self.local = match local_file() {
                Some(file) => file.load_or_default(total),
                None => LocalSettings::default_for(total),
            };
            self.picked = self.view().opening_item();
            // A provider switched off last comes back when it is picked again,
            // even after a restart.
            self.remembered = Remembered::default();
            if let Some(last) = last {
                let last = Form::from_settings(&last);
                self.remembered.keep(last.provider, &last);
            }
            self.refresh();
        }

        /// What the picker shows, from the saved choices and the form.
        fn view(&self) -> View {
            let credentials = CredentialStore::default();
            let saved_key = match self.picked {
                Item::OpenAi => models::has_api_key(
                    &credentials,
                    KeyProvider::OpenAiCompatible,
                    &self.form.address,
                )
                .unwrap_or(false),
                Item::Anthropic => models::has_api_key(
                    &credentials,
                    KeyProvider::Anthropic,
                    models::ANTHROPIC_BASE_URL,
                )
                .unwrap_or(false),
                Item::OpenCode => self.form.has_opencode_key(&credentials),
                _ => false,
            };
            View {
                settings: self.saved.clone(),
                settings_error: self.settings_error,
                local: self.local.clone(),
                on_disk: KNOWN.iter().map(|spec| on_disk(spec)).collect(),
                chatgpt: self.form.account.clone(),
                opencode_signed_in: self.form.has_opencode_key(&credentials),
                saved_key,
                address: self.form.address.clone(),
                model: self.form.model.clone(),
                key: self.form.key.clone(),
                key_label: key_label(self.form.provider),
                key_note: self.form.key_status(&credentials),
                download: self.download.as_ref().map(|download| Download {
                    model: download.spec.name,
                    percent: download.percent,
                    done: download.done,
                    total: download.total,
                }),
                busy: self.busy,
                message: self.message.clone(),
                picked: self.picked,
            }
        }

        fn refresh(&mut self) {
            let view = self.view();
            models_picker::set_view(self.picker, view.clone());
            for picker in &self.embedded {
                models_picker::set_view(*picker, view.clone());
                // The host's sidebar draws the in-use line and the privacy badge
                // from this same state, so it repaints with the picker.
                if let Ok(host) = unsafe { GetParent(*picker) } {
                    unsafe {
                        let _ = InvalidateRect(Some(host), None, false);
                    }
                }
            }
        }

        /// Handle a pick, a typed field, a press or a link.
        fn picker_event(&mut self, event: PickerEvent) -> Option<Modal> {
            match event {
                PickerEvent::Picked(item) => self.pick(item),
                PickerEvent::Text(field, text) => match field {
                    Field::Address => self.form.address = text,
                    Field::Model => self.form.model = text,
                    Field::Key => self.form.key = text,
                },
                PickerEvent::Press(press) => return self.press(press),
                PickerEvent::Secondary(secondary) => return self.secondary(secondary),
            }
            None
        }

        fn pick(&mut self, item: Item) {
            self.picked = item;
            if let Some(provider) = provider_of(item) {
                switch(&mut self.form, &mut self.remembered, provider);
            }
            self.message.clear();
        }

        fn press(&mut self, press: Press) -> Option<Modal> {
            match press {
                Press::UseModel => match self.picked {
                    Item::Local(spec) => {
                        self.use_local(spec);
                        None
                    }
                    _ => self.apply(),
                },
                Press::SignInChatGpt => {
                    self.sign_in();
                    None
                }
                Press::SignInOpenCode => {
                    self.opencode();
                    None
                }
                Press::Download => self.download(),
                Press::CancelDownload => {
                    if let Some(download) = &mut self.download {
                        download.canceled = true;
                        download.stop.store(true, Ordering::Relaxed);
                        self.message = "Stopping the download…".to_owned();
                    }
                    None
                }
                Press::TurnOff => {
                    switch(&mut self.form, &mut self.remembered, Provider::Off);
                    // Nothing is on after this: the local model goes off too.
                    let off = LocalSettings {
                        enabled: false,
                        model: self.local.model.clone(),
                    };
                    if let Some(file) = local_file()
                        && file.save(&off).is_ok()
                    {
                        self.local = off;
                    }
                    // One write, with "last" kept: applying again would save
                    // plain Off over it.
                    self.message = match self.switch_off_keeping_last() {
                        Ok(()) => "Models are off. Nothing is sent anywhere.".to_owned(),
                        Err(problem) => problem,
                    };
                    self.refresh();
                    None
                }
            }
        }

        fn secondary(&mut self, secondary: Secondary) -> Option<Modal> {
            let credentials = CredentialStore::default();
            match secondary {
                Secondary::ForgetKey => self.message = forget_key(&self.form, &credentials),
                Secondary::SignOut => {
                    self.opencode_opened = false;
                    self.message = self.form.sign_out_opencode(&credentials);
                }
                Secondary::WhatIsSent => {
                    let view = self.view();
                    return Some(Modal::Explain(what_is_sent(&view, &self.form)));
                }
            }
            None
        }

        /// A local model picked: it becomes the one in use, so any provider is
        /// switched off (its details are kept for this window's session).
        fn use_local(&mut self, spec: &'static ModelSpec) {
            let chosen = LocalSettings {
                enabled: true,
                model: spec.name.to_owned(),
            };
            let saved = match local_file() {
                Some(file) => file.save(&chosen).map_err(|error| local_error(&error)),
                None => Err("The settings folder is not available, so nothing was saved.".into()),
            };
            match saved {
                Ok(()) => {
                    self.local = chosen;
                    if self.saved != ModelSettings::Off {
                        switch(&mut self.form, &mut self.remembered, Provider::Off);
                    }
                    self.message = match self.switch_off_keeping_last() {
                        Ok(()) => format!("{} is on. It runs only on this PC.", spec.name),
                        Err(problem) => problem,
                    };
                }
                Err(problem) => self.message = problem,
            }
        }

        /// Save Off, remembering the provider that was on so its fields come
        /// back when it is picked again. Nothing is written when it is off.
        fn switch_off_keeping_last(&mut self) -> Result<(), String> {
            if self.saved == ModelSettings::Off {
                return Ok(());
            }
            let file = settings_file()
                .ok_or("The settings folder is not available, so nothing was saved.".to_owned())?;
            keep_last_and_turn_off(&file, &self.saved)?;
            self.saved = ModelSettings::Off;
            Ok(())
        }

        fn apply(&mut self) -> Option<Modal> {
            if settings_file().is_none() {
                self.message =
                    "The settings folder is not available, so nothing was saved.".to_owned();
                return None;
            }
            match check(&self.form, &CredentialStore::default()) {
                Ok(Next::SwitchOff) => {
                    self.finish_apply(&Next::SwitchOff, true);
                    None
                }
                Ok(next @ Next::Notice(_)) => Some(Modal::Notice(next)),
                Err(problem) => {
                    self.message = problem;
                    None
                }
            }
        }

        fn finish_apply(&mut self, next: &Next, accepted: bool) {
            let result = match settings_file() {
                Some(file) => commit(
                    &self.form,
                    next,
                    accepted,
                    &file,
                    &CredentialStore::default(),
                ),
                None => Err("The settings folder is not available, so nothing was saved.".into()),
            };
            self.form.key.clear();
            match result {
                Ok(message) => {
                    self.message = message;
                    if let Some(file) = settings_file()
                        && let Ok(saved) = file.load()
                    {
                        self.saved = saved;
                    }
                    if let Some(download) = &self.download {
                        let _ = download;
                    }
                }
                Err(problem) => self.message = problem,
            }
        }

        fn sign_in(&mut self) {
            self.busy = true;
            self.message =
                "Finish signing in in your browser. Howl waits up to three minutes.".to_owned();
            thread::spawn(|| {
                let sign_in = ChatGptSignIn::new(CredentialStore::default());
                let open_browser = |url: &str| -> std::io::Result<()> {
                    let url = wide(url);
                    let result = unsafe {
                        ShellExecuteW(
                            None,
                            w!("open"),
                            PCWSTR(url.as_ptr()),
                            None,
                            None,
                            SW_SHOWNORMAL,
                        )
                    };
                    if result.0 as isize > 32 {
                        Ok(())
                    } else {
                        Err(std::io::Error::other("the browser did not open"))
                    }
                };
                let result = (|| {
                    let mut account = sign_in.sign_in(None, open_browser).map_err(|_| {
                        "Signing in with ChatGPT did not finish. Try again.".to_owned()
                    })?;
                    if !sign_in.plan_usage_enabled(&account).unwrap_or(false) {
                        account = sign_in
                            .enable_plan_usage(&account, open_browser)
                            .map_err(|_| ModelFailure::NoPlanPermission.message().to_owned())?;
                    }
                    let model = sign_in
                        .list_models(&account)
                        .ok()
                        .and_then(|models| models.into_iter().next())
                        .map(|model| model.slug);
                    let email = account.email().unwrap_or("your ChatGPT account").to_owned();
                    Ok((account.registration_id().to_owned(), email, model))
                })();
                post(Event::SignedIn(result));
            });
        }

        /// Sign in with OpenCode: first open the Console, then check the pasted
        /// key on a thread. What it does is decided by [`Form::opencode_press`].
        fn opencode(&mut self) {
            match self.form.opencode_press(self.opencode_opened) {
                OpenCodePress::Refuse => {}
                OpenCodePress::Empty => {
                    self.message = "Paste your OpenCode API key first.".to_owned();
                }
                OpenCodePress::Open => {
                    switch(&mut self.form, &mut self.remembered, Provider::OpenCode);
                    let url = wide(OPENCODE_KEYS_URL);
                    let opened = unsafe {
                        ShellExecuteW(
                            None,
                            w!("open"),
                            PCWSTR(url.as_ptr()),
                            None,
                            None,
                            SW_SHOWNORMAL,
                        )
                    };
                    self.opencode_opened = true;
                    self.message = if opened.0 as isize > 32 {
                        "Create an API key in your OpenCode Console, then paste it above and press Sign in."
                    } else {
                        "Howl could not open your browser. Go to https://opencode.ai/console, create an API key, then paste it above and press Sign in."
                    }
                    .to_owned();
                }
                OpenCodePress::Check => {
                    let key = self.form.key.clone();
                    self.busy = true;
                    self.message = "Checking your OpenCode key…".to_owned();
                    thread::spawn(move || {
                        let result = models::sign_in_opencode(&CredentialStore::default(), &key);
                        post(Event::OpenCodeSignedIn(result));
                    });
                }
            }
        }

        fn download(&mut self) -> Option<Modal> {
            let Item::Local(spec) = self.picked else {
                return None;
            };
            if install().is_none() {
                self.message =
                    "The settings folder is not available, so nothing can be downloaded."
                        .to_owned();
                return None;
            }
            let seen = on_disk(spec);
            download_question(spec, seen).map(|question| Modal::Download(question, spec, seen))
        }

        fn start_download(&mut self, spec: &'static ModelSpec, approved: OnDisk) {
            let Some(install) = install() else {
                return;
            };
            let stop = Arc::new(AtomicBool::new(false));
            self.download = Some(Downloading {
                spec,
                percent: 0,
                done: 0,
                total: download_bytes(spec, approved),
                stop: Arc::clone(&stop),
                canceled: false,
            });
            self.message = "Starting the download…".to_owned();
            thread::spawn(move || {
                let result = install
                    .download_until(spec, approved, &stop, |progress| {
                        post(Event::Progress {
                            percent: progress.percent,
                            done: progress.done,
                            total: progress.total,
                        });
                    })
                    .map(drop)
                    .map_err(|error| local_error(&error));
                post(Event::Downloaded(result));
            });
        }

        /// The user answered a question box.
        fn answered(&mut self, modal: Modal, yes: bool) {
            match modal {
                Modal::Notice(next) => self.finish_apply(&next, yes),
                Modal::Download(_, spec, approved) if yes => self.start_download(spec, approved),
                Modal::Download(..) => {
                    self.message = "Nothing was downloaded.".to_owned();
                }
                Modal::Explain(_) => {}
            }
        }

        fn worker(&mut self, event: Event) {
            match event {
                Event::SignedIn(result) => {
                    self.busy = false;
                    match result {
                        Ok((account, email, model)) => {
                            self.form.account = Some(account);
                            if self.form.model.trim().is_empty()
                                && let Some(model) = model
                            {
                                self.form.model = model;
                            }
                            self.message = format!(
                                "Signed in as {email}. Press Use this model to switch it on."
                            );
                        }
                        Err(problem) => self.message = problem,
                    }
                }
                Event::OpenCodeSignedIn(result) => {
                    self.busy = false;
                    if result.is_ok() {
                        self.opencode_opened = false;
                    }
                    self.message = self.form.opencode_signed_in(result);
                }
                Event::Progress {
                    percent,
                    done,
                    total,
                } => {
                    if let Some(download) = &mut self.download {
                        download.percent = percent;
                        download.done = done;
                        download.total = total;
                    }
                }
                Event::Downloaded(result) => {
                    let canceled = self
                        .download
                        .as_ref()
                        .is_some_and(|download| download.canceled);
                    let spec = self.download.as_ref().map(|download| download.spec);
                    self.download = None;
                    self.message = match result {
                        Ok(()) => "The download finished and its checksum matches.".to_owned(),
                        Err(_) if canceled => {
                            canceled_message(spec.is_some_and(|spec| on_disk(spec).runtime))
                                .to_owned()
                        }
                        Err(problem) => problem,
                    };
                }
            }
            self.refresh();
        }
    }

    fn drain() {
        loop {
            let next = {
                let mut events = EVENTS.lock().unwrap_or_else(PoisonError::into_inner);
                if events.is_empty() {
                    None
                } else {
                    Some(events.remove(0))
                }
            };
            let Some(event) = next else {
                return;
            };
            let mut event = Some(event);
            if with_ui(|ui| {
                if let Some(event) = event.take() {
                    ui.worker(event);
                }
            })
            .is_none()
            {
                if let Some(event) = event {
                    EVENTS
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(0, event);
                }
                return;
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
                WM_ERASEBKGND => return LRESULT(1),
                WM_PAINT => {
                    let mut paint = PAINTSTRUCT::default();
                    let hdc = BeginPaint(hwnd, &mut paint);
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    let brush = CreateSolidBrush(BG);
                    FillRect(hdc, &client, brush);
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                    let header = UI.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|slot| slot.as_ref().map(|ui| (ui.dpi, ui._fonts)))
                    });
                    if let Some((dpi, [body, heading])) = header {
                        let margin = scale(dpi, MARGIN);
                        text_line(hdc, heading, INK, margin, scale(dpi, 16), "Models");
                        let lead_lines = crate::models_picker::wrapped_lines(
                            dpi,
                            (client.right - 2 * margin).max(0),
                            LEAD,
                        );
                        if lead_lines > 1 {
                            let top = scale(dpi, 48);
                            let rect = RECT {
                                left: margin,
                                top,
                                right: (client.right - margin).max(margin),
                                bottom: top + lead_lines * scale(dpi, 18),
                            };
                            wrapped_text(hdc, body, INK_2, rect, LEAD);
                        } else {
                            text_line(hdc, body, INK_2, margin, scale(dpi, 48), LEAD);
                        }
                    }
                    let _ = EndPaint(hwnd, &paint);
                }
                WM_COMMAND => {}
                EVENT => drain(),
                REFRESH => {
                    with_ui(|ui| ui.refresh());
                }
                _ => return DefWindowProcW(hwnd, message, wparam, lparam),
            }
            LRESULT(0)
        }
    }

    fn text_line(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        font: HFONT,
        color: COLORREF,
        x: i32,
        y: i32,
        text: &str,
    ) {
        use windows::Win32::Graphics::Gdi::{
            GetTextExtentPoint32W, SelectObject, SetBkMode, SetTextColor, TRANSPARENT, TextOutW,
        };
        unsafe {
            let old = SelectObject(hdc, windows::Win32::Graphics::Gdi::HGDIOBJ(font.0));
            SetTextColor(hdc, color);
            SetBkMode(hdc, TRANSPARENT);
            let text: Vec<u16> = text.encode_utf16().collect();
            let mut size = windows::Win32::Foundation::SIZE::default();
            let _ = GetTextExtentPoint32W(hdc, &text, &mut size);
            let _ = TextOutW(hdc, x, y, &text);
            SelectObject(hdc, old);
        }
    }

    fn wrapped_text(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        font: HFONT,
        color: COLORREF,
        mut rect: RECT,
        text: &str,
    ) {
        use windows::Win32::Graphics::Gdi::{
            DRAW_TEXT_FORMAT, DrawTextW, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
        };
        unsafe {
            let old = SelectObject(hdc, windows::Win32::Graphics::Gdi::HGDIOBJ(font.0));
            SetTextColor(hdc, color);
            SetBkMode(hdc, TRANSPARENT);
            let mut text: Vec<u16> = text.encode_utf16().collect();
            let _ = DrawTextW(hdc, &mut text, &mut rect, DRAW_TEXT_FORMAT(0x10 | 0x800));
            SelectObject(hdc, old);
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }
    #[cfg(windows)]
    #[test]
    #[ignore = "renders the Models window to a PNG; needs a Windows desktop"]
    fn models_window_renders_to_png() {
        let dir = std::path::PathBuf::from("target/models-picker-renders");
        let file = ui::render_to_png(&dir).unwrap();
        let size = std::fs::metadata(&file).unwrap().len();
        assert!(size > 1000, "{} is {size} bytes", file.display());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "renders the Models window at each scale; needs a Windows desktop"]
    fn models_window_renders_each_scale_to_png() {
        let dir = std::path::PathBuf::from("target/models-picker-renders");
        // Each is a common screen at that scaling: a 1366x768 laptop at 100, 125
        // and 150%, and a 1920x1080 display at 200%. The taskbar takes 48 units.
        let cases = [
            ("models-window-100", 96, [0, 0, 1366, 720]),
            ("models-window-125", 120, [0, 0, 1366, 708]),
            ("models-window-150", 144, [0, 0, 1366, 696]),
            ("models-window-200", 192, [0, 0, 1920, 984]),
        ];
        let mut shots = Vec::new();
        for (name, dpi, work) in cases {
            let (file, outer) = ui::render_scaled(&dir, name, dpi, work).unwrap();
            let size = std::fs::metadata(&file).unwrap().len();
            assert!(size > 1000, "{} is {size} bytes", file.display());
            shots.push((name, work, outer));
        }
        for (name, work, outer) in shots {
            assert!(
                outer[0] >= work[0]
                    && outer[1] >= work[1]
                    && outer[2] <= work[2]
                    && outer[3] <= work[3],
                "{name}: window {outer:?} sticks out of the work area {work:?}"
            );
        }
    }
    #[cfg(windows)]
    #[test]
    #[ignore = "drives the real Models window; needs a Windows desktop"]
    fn reopening_the_window_keeps_a_running_download_and_its_cancel() {
        let (kept, busy, primary) = ui::exercise_reopen();
        assert!(kept, "the running download and its stop token survive");
        assert!(busy, "the sign-in busy guard survives");
        assert_eq!(primary.as_deref(), Some("Cancel download"));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "drives the real Models window; needs a Windows desktop"]
    fn a_cancelled_download_question_fetches_nothing() {
        let (started, message, _, _, _, _, offered) = ui::exercise_cancel();
        assert!(!started, "answering No starts no download");
        assert_eq!(message, "Nothing was downloaded.");
        assert!(
            offered
                .as_deref()
                .is_some_and(|label| label.starts_with("Download")),
            "the one button still offers the download: {offered:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "drives the real Models window; needs a Windows desktop"]
    fn a_cancel_after_the_download_finishes_is_not_carried_over() {
        let (_, _, canceled, stopped, finished, late, _) = ui::exercise_cancel();
        assert!(canceled, "the running download is marked");
        assert!(stopped, "its stop token is set");
        assert_eq!(finished, "The download finished and its checksum matches.");
        assert_eq!(late, finished, "a late cancel says nothing new");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "drives the real Models window; needs a Windows desktop"]
    fn models_window_picks_a_provider_and_presses_its_one_button() {
        // No key is saved on the runner, so the press explains what is missing
        // instead of switching anything on or sending anything.
        assert_eq!(ui::exercise_pick(), "Enter the name of the model to use.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use howlpc::llm::catalog::{CATALOG, MINISTRAL_3_3B, QWEN3_5_4B};

    // The tests that save or forget keys use the in-memory credential store, which
    // exists only off Windows; on Windows the store is the user's Credential Manager.
    #[cfg(not(windows))]
    fn settings_file(name: &str) -> SettingsFile {
        let dir = std::env::temp_dir().join(format!(
            "howlpc-models-window-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        SettingsFile::at(dir.join("models.json"))
    }

    #[cfg(not(windows))]
    fn key_form() -> Form {
        let mut form = Form::default();
        form.choose(Provider::OpenAiKey);
        form.model = "gpt-test".into();
        form
    }

    #[test]
    fn off_row_explains_turning_off_while_a_cloud_model_is_on() {
        let saved = ModelSettings::Anthropic {
            model: "claude-haiku-4-5".into(),
        };
        let view = View {
            settings: saved,
            picked: Item::Off,
            ..View::default()
        };
        let text = what_is_sent(&view, &Form::default());
        assert_eq!(text, "Turn models off: nothing will be sent anywhere.");
        assert!(!text.contains("Nothing is sent anywhere"), "{text}");
        assert!(!text.contains("No model is on"), "{text}");
        assert!(!text.contains("Anthropic"), "{text}");
    }

    #[test]
    fn local_row_explains_running_on_this_pc_while_a_cloud_model_is_saved() {
        let saved = ModelSettings::Anthropic {
            model: "claude-haiku-4-5".into(),
        };
        let form = Form::from_settings(&saved);
        let view = View {
            settings: saved,
            picked: Item::Local(CATALOG[0]),
            ..View::default()
        };
        let text = what_is_sent(&view, &form);
        assert_eq!(text, "Runs on this PC · nothing leaves the PC");
        assert!(!text.contains("Anthropic"), "{text}");
        assert!(!text.contains("It goes to"), "{text}");
    }

    #[test]
    fn unfinished_provider_explains_its_destination_when_nothing_is_on() {
        let mut form = Form::default();
        form.choose(Provider::OpenAiKey);
        assert!(form.settings().is_err());
        let view = View {
            address: form.address.clone(),
            model: form.model.clone(),
            picked: Item::OpenAi,
            ..View::default()
        };
        let text = what_is_sent(&view, &form);
        assert_eq!(
            text,
            "Sent to api.openai.com with your key · its charges apply"
        );
        assert!(!text.contains("No model is on"), "{text}");
        assert!(!text.contains("Nothing is sent"), "{text}");
    }

    #[test]
    fn unfinished_provider_explains_its_destination_instead_of_the_saved_provider() {
        let saved = ModelSettings::Anthropic {
            model: "claude-haiku-4-5".into(),
        };
        let mut form = Form::from_settings(&saved);
        switch(&mut form, &mut Remembered::default(), Provider::OpenAiKey);
        assert!(form.settings().is_err());
        let view = View {
            settings: saved,
            address: form.address.clone(),
            model: form.model.clone(),
            picked: Item::OpenAi,
            ..View::default()
        };
        let text = what_is_sent(&view, &form);
        assert_eq!(
            text,
            "Sent to api.openai.com with your key · its charges apply"
        );
        assert!(!text.contains("Anthropic"), "{text}");
        assert!(
            !text.contains("Each time the planner needs a reply"),
            "{text}"
        );
    }

    #[test]
    fn complete_provider_form_keeps_the_full_privacy_notice() {
        let mut form = Form::default();
        form.choose(Provider::OpenAiKey);
        form.model = "gpt-test".into();
        let view = View {
            address: form.address.clone(),
            model: form.model.clone(),
            picked: Item::OpenAi,
            ..View::default()
        };
        let settings = form.settings().expect("a complete provider form");
        let text = what_is_sent(&view, &form);
        assert_eq!(text, models::privacy_notice(&settings));
        assert!(text.contains("https://api.openai.com/v1"), "{text}");
        assert!(text.contains("with your API key"), "{text}");
        assert!(
            text.contains("Each time the planner needs a reply"),
            "{text}"
        );
    }

    #[test]
    fn what_is_sent_for_your_model_server_tells_the_truth_for_each_address() {
        let cases = [
            (
                "http://remote.example/v1",
                false,
                "Howl only connects to a model server on this PC.",
            ),
            (
                "https://remote.example?key=abc",
                false,
                "Howl only connects to a model server on this PC.",
            ),
            (
                "https://bob:pa/ss@h.example",
                false,
                "Howl only connects to a model server on this PC.",
            ),
            (
                "https://localhost:1@remote.example/v1",
                false,
                "Howl only connects to a model server on this PC.",
            ),
            (
                "",
                false,
                "Howl only connects to a model server on this PC.",
            ),
            (
                "127.0.0.1:11434/v1",
                false,
                "Howl only connects to a model server on this PC.",
            ),
            (
                "https://api.openai.com/v1",
                false,
                "Howl only connects to a model server on this PC.",
            ),
            (
                "http://127.0.0.1:11434/v1",
                true,
                "Sent to 127.0.0.1:11434 on this PC · nothing leaves the PC",
            ),
            (
                "http://[::1]:11434/v1",
                true,
                "Sent to [::1]:11434 on this PC · nothing leaves the PC",
            ),
            (
                "https://192.0.2.40/v1",
                false,
                "Howl only connects to a model server on this PC.",
            ),
            (
                "http://localhost:11434/v1",
                true,
                "Sent to localhost:11434 on this PC · nothing leaves the PC",
            ),
        ];
        for (address, local, where_line) in cases {
            for model in ["", "qwen"] {
                let mut form = Form::default();
                form.choose(Provider::LocalServer);
                form.address = address.to_owned();
                form.model = model.to_owned();
                let view = View {
                    picked: Item::LocalServer,
                    address: address.to_owned(),
                    model: model.to_owned(),
                    ..View::default()
                };
                let text = what_is_sent(&view, &form);
                let full = local && !model.is_empty();
                let expected = if full {
                    models::privacy_notice(&ModelSettings::Local {
                        url: address.to_owned(),
                        model: model.to_owned(),
                    })
                } else {
                    where_line.to_owned()
                };
                assert_eq!(text, expected, "address {address:?}, model {model:?}");
                if !full {
                    for secret in ["localhost:1@", "remote.example", "key=abc", "bob:pa"] {
                        assert!(!text.contains(secret), "{secret:?} in {text}");
                    }
                }
            }
        }
    }

    #[test]
    fn what_is_sent_for_an_openai_compatible_address_tells_the_truth() {
        let cases = [
            (
                "http://remote.example/v1",
                false,
                "Enter an address Howl can use.",
            ),
            (
                "https://remote.example?key=abc",
                false,
                "Enter an address Howl can use.",
            ),
            (
                "https://bob:pa/ss@h.example",
                true,
                "Sent to bob with your key · its charges apply",
            ),
            (
                "https://localhost:1@remote.example/v1",
                false,
                "Enter an address Howl can use.",
            ),
            ("", false, "Enter an address Howl can use."),
            (
                "127.0.0.1:11434/v1",
                false,
                "Enter an address Howl can use.",
            ),
            (
                "https://api.openai.com/v1",
                true,
                "Sent to api.openai.com with your key · its charges apply",
            ),
            (
                "http://127.0.0.1:11434/v1",
                true,
                "Sent to 127.0.0.1:11434 on this PC · nothing leaves the PC",
            ),
            (
                "http://[::1]:11434/v1",
                true,
                "Sent to [::1]:11434 on this PC · nothing leaves the PC",
            ),
            (
                "https://192.0.2.40/v1",
                true,
                "Sent to 192.0.2.40 with your key · its charges apply",
            ),
            (
                "http://localhost:11434/v1",
                true,
                "Sent to localhost:11434 on this PC · nothing leaves the PC",
            ),
        ];
        for (address, valid, where_line) in cases {
            for model in ["", "gpt-test"] {
                let mut form = Form::default();
                form.choose(Provider::OpenAiKey);
                form.address = address.to_owned();
                form.model = model.to_owned();
                let view = View {
                    picked: Item::OpenAi,
                    address: address.to_owned(),
                    model: model.to_owned(),
                    ..View::default()
                };
                let text = what_is_sent(&view, &form);
                let full = valid && !model.is_empty();
                let expected = if full {
                    models::privacy_notice(&ModelSettings::OpenAiCompatible {
                        base_url: address.to_owned(),
                        model: model.to_owned(),
                    })
                } else {
                    where_line.to_owned()
                };
                assert_eq!(text, expected, "address {address:?}, model {model:?}");
                if !full {
                    for secret in ["localhost:1@", "remote.example", "key=abc", "bob:pa"] {
                        assert!(!text.contains(secret), "{secret:?} in {text}");
                    }
                }
            }
        }
    }

    #[test]
    fn local_model_on_explains_running_on_this_pc_not_off() {
        let view = View {
            local: LocalSettings {
                enabled: true,
                model: CATALOG[0].name.to_owned(),
            },
            on_disk: vec![
                OnDisk {
                    runtime: true,
                    model: true,
                };
                CATALOG.len()
            ],
            picked: Item::Local(CATALOG[0]),
            ..View::default()
        };
        let text = what_is_sent(&view, &Form::default());
        assert_eq!(text, "Runs on this PC · nothing leaves the PC");
        assert!(!text.contains("No model is on"), "{text}");
        assert!(!text.contains("Nothing is sent"), "{text}");
    }

    #[test]
    #[cfg(not(windows))]
    fn nothing_is_switched_on_until_the_privacy_notice_is_accepted() {
        let file = settings_file("notice");
        let credentials = CredentialStore::default();
        let mut form = key_form();
        form.key = "sk-test".into();
        let mut shown = String::new();
        let status = apply(&form, &file, &credentials, |notice| {
            shown = notice.to_owned();
            false
        });
        assert_eq!(status, Ok("Nothing was switched on.".into()));
        assert!(shown.contains("https://api.openai.com/v1"), "{shown}");
        assert_eq!(file.load(), Ok(ModelSettings::Off));
        assert!(
            !models::has_api_key(&credentials, KeyProvider::OpenAiCompatible, OPENAI_BASE_URL)
                .unwrap(),
            "a declined notice saves no key"
        );

        let status = apply(&form, &file, &credentials, |_| true).unwrap();
        assert!(status.starts_with("Switched on:"), "{status}");
        assert_eq!(file.load().unwrap(), form.settings().unwrap());
        assert_eq!(
            form.key_status(&credentials),
            "A key is saved. Leave the box empty to keep it."
        );

        let mut off = form.clone();
        off.choose(Provider::Off);
        assert_eq!(
            apply(&off, &file, &credentials, |_| panic!("no notice for off")),
            Ok("Models are off. Nothing is sent anywhere.".into())
        );
        assert_eq!(file.load(), Ok(ModelSettings::Off));
    }

    #[test]
    #[cfg(not(windows))]
    fn missing_or_wrong_entries_are_explained_in_plain_words() {
        let file = settings_file("errors");
        let credentials = CredentialStore::default();
        let never = |_: &str| panic!("no notice for an invalid form");

        let mut form = key_form();
        form.model.clear();
        assert_eq!(
            apply(&form, &file, &credentials, never),
            Err("Enter the name of the model to use.".into())
        );
        let form = key_form();
        assert_eq!(
            apply(&form, &file, &credentials, never),
            Err("Paste your API key, then press Use this model.".into())
        );
        let mut form = key_form();
        form.address = "http://example.com/v1".into();
        assert!(
            apply(&form, &file, &credentials, never)
                .unwrap_err()
                .contains("https://")
        );

        let mut form = Form::default();
        form.choose(Provider::LocalServer);
        form.model = "qwen".into();
        assert_eq!(form.address, LOCAL_SERVER);
        form.address = "https://example.com/v1".into();
        assert!(
            apply(&form, &file, &credentials, never)
                .unwrap_err()
                .contains("on this PC")
        );

        let mut form = Form::default();
        form.choose(Provider::ChatGpt);
        form.model = "gpt-test".into();
        assert_eq!(
            apply(&form, &file, &credentials, never),
            Err("Sign in with ChatGPT first.".into())
        );

        let mut form = key_form();
        form.key = "has a space".into();
        assert_eq!(
            apply(&form, &file, &credentials, |_| true),
            Err(ModelFailure::WrongKey.message().into())
        );
        assert_eq!(file.load(), Ok(ModelSettings::Off));
    }

    #[test]
    fn switching_to_local_and_back_restores_the_server_settings() {
        let mut form = Form::default();
        form.choose(Provider::LocalServer);
        form.model = "qwen3.5:4b".into();
        form.address = "http://127.0.0.1:8080/v1".into();
        let mut remembered = Remembered::default();
        // Picking a local model switches the provider off so the local model is the one in use.
        switch(&mut form, &mut remembered, Provider::Off);
        assert_eq!(form.provider, Provider::Off);
        // A provider picked later starts empty.
        switch(&mut form, &mut remembered, Provider::AnthropicKey);
        assert_eq!(form.model, "");
        form.model = "claude-custom-9".into();
        // Picking the server again brings back what it held.
        switch(&mut form, &mut remembered, Provider::LocalServer);
        assert_eq!(form.provider, Provider::LocalServer);
        assert_eq!(form.address, "http://127.0.0.1:8080/v1");
        assert_eq!(form.model, "qwen3.5:4b");
        switch(&mut form, &mut remembered, Provider::AnthropicKey);
        assert_eq!(form.model, "claude-custom-9");
        // The key box never carries a key between providers.
        form.key = "sk-secret".into();
        switch(&mut form, &mut remembered, Provider::OpenAiKey);
        assert!(form.key.is_empty());
    }

    #[test]
    fn todays_models_json_round_trips_unchanged() {
        let dir =
            std::env::temp_dir().join(format!("howlpc-models-round-trip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = SettingsFile::at(dir.join("models.json"));
        let saved = [
            ModelSettings::Off,
            ModelSettings::ChatGpt {
                account: "account".into(),
                model: "gpt-5-mini".into(),
            },
            ModelSettings::OpenAiCompatible {
                base_url: "https://api.openai.com/v1".into(),
                model: "gpt-5-mini".into(),
            },
            ModelSettings::Anthropic {
                model: "claude-haiku-4-5".into(),
            },
            ModelSettings::OpenCode {
                model: "kimi-k3".into(),
                go: true,
            },
            ModelSettings::Local {
                url: "http://127.0.0.1:11434/v1".into(),
                model: "qwen3.5:4b".into(),
            },
        ];
        for settings in saved {
            file.save(&settings).unwrap();
            let today = std::fs::read_to_string(file.path()).unwrap();
            let loaded = file.load().unwrap();
            assert_eq!(loaded, settings);
            file.save(&loaded).unwrap();
            assert_eq!(
                std::fs::read_to_string(file.path()).unwrap(),
                today,
                "{settings:?}"
            );
        }
        // The owner's file, as today's app writes it, is saved back byte for byte.
        let today = "{\n  \"provider\": \"local\",\n  \"url\": \"http://127.0.0.1:11434/v1\",\n  \"model\": \"qwen3.5:4b\"\n}";
        std::fs::write(file.path(), today).unwrap();
        file.save(&file.load().unwrap()).unwrap();
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), today);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_remembered_provider_survives_a_restart() {
        let dir =
            std::env::temp_dir().join(format!("howlpc-models-remember-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = SettingsFile::at(dir.join("models.json"));
        let server = ModelSettings::Local {
            url: "http://127.0.0.1:11434/v1".into(),
            model: "qwen3.5:4b".into(),
        };
        file.save_with_last(&ModelSettings::Off, Some(&server))
            .unwrap();
        let remembered = std::fs::read_to_string(file.path()).unwrap();

        // A new window, as after a restart, reads the same file.
        let (saved, last) = file.load_with_last().unwrap();
        assert_eq!(saved, ModelSettings::Off);
        assert_eq!(last, Some(server));
        // Reading changes nothing, and saving the same choice keeps the file.
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), remembered);
        file.save_with_last(&saved, last.as_ref()).unwrap();
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), remembered);
        // A caller that only wants the choice still gets it.
        assert_eq!(file.load().unwrap(), ModelSettings::Off);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_older_build_reads_a_remembered_file_as_off() {
        // An older Howl has today's choice format: it ignores the extra field,
        // so it starts from Off instead of failing.
        let text = "{\n  \"provider\": \"off\",\n  \"last\": {\n    \"provider\": \"local\",\n    \"url\": \"http://127.0.0.1:11434/v1\",\n    \"model\": \"qwen3.5:4b\"\n  }\n}";
        let older: Result<ModelSettings, _> = serde_json::from_str(text);
        assert_eq!(older.unwrap(), ModelSettings::Off);

        let dir = std::env::temp_dir().join(format!("howlpc-models-older-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = SettingsFile::at(dir.join("models.json"));
        std::fs::write(file.path(), text).unwrap();
        // The local model's own file, which a read of models.json must not touch.
        let local = howlpc::llm::LocalSettingsFile::at(dir.join("local-model.json"));
        local
            .save(&LocalSettings {
                enabled: true,
                model: QWEN3_5_4B.name.to_owned(),
            })
            .unwrap();
        let local_text = std::fs::read_to_string(dir.join("local-model.json")).unwrap();

        // This build reads the choice as off and never rewrites the file.
        assert_eq!(file.load().unwrap(), ModelSettings::Off);
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), text);
        assert_eq!(
            std::fs::read_to_string(dir.join("local-model.json")).unwrap(),
            local_text
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(not(windows))]
    fn turning_models_off_keeps_the_last_provider_after_a_restart() {
        let file = settings_file("turn-off");
        let server = ModelSettings::Local {
            url: "http://127.0.0.1:11434/v1".into(),
            model: "qwen3.5:4b".into(),
        };
        file.save(&server).unwrap();
        // The one write on the switch-off path.
        keep_last_and_turn_off(&file, &server).unwrap();
        let after = std::fs::read_to_string(file.path()).unwrap();
        // A new window, as after a restart, reads both back.
        let (saved, last) = file.load_with_last().unwrap();
        assert_eq!(saved, ModelSettings::Off);
        assert_eq!(last, Some(server));
        // Already off: a second turn-off leaves the remembered provider alone.
        keep_last_and_turn_off(&file, &ModelSettings::Off).unwrap();
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), after);
    }

    #[test]
    fn a_cancel_after_the_runtime_says_the_runtime_is_installed() {
        assert_eq!(
            canceled_message(false),
            "Download canceled. Nothing was kept."
        );
        assert!(canceled_message(true).contains("runtime is installed"));
        assert!(!canceled_message(true).contains("Nothing was kept"));
    }

    #[test]
    #[cfg(not(windows))]
    fn a_saved_choice_fills_the_form_and_a_key_can_be_forgotten() {
        let file = settings_file("reload");
        let credentials = CredentialStore::default();
        let mut form = Form::default();
        form.choose(Provider::AnthropicKey);
        form.model = "claude-test".into();
        form.key = "sk-ant-test".into();
        apply(&form, &file, &credentials, |_| true).unwrap();

        let reloaded = Form::from_settings(&file.load().unwrap());
        assert_eq!(reloaded.provider, Provider::AnthropicKey);
        assert_eq!(reloaded.model, "claude-test");
        assert!(reloaded.key.is_empty());
        assert_eq!(
            forget_key(&reloaded, &credentials),
            "The saved key is forgotten."
        );
        assert_eq!(
            reloaded.key_status(&credentials),
            "No key is saved for this service yet."
        );
    }

    #[test]
    #[cfg(not(windows))]
    fn forget_removes_only_the_key_saved_for_the_address_in_the_form() {
        let credentials = CredentialStore::default();
        let saved = key_form();
        models::save_api_key(
            &credentials,
            KeyProvider::OpenAiCompatible,
            &saved.base_url(),
            "sk-test",
        )
        .unwrap();
        let has_key = |form: &Form| {
            models::has_api_key(
                &credentials,
                KeyProvider::OpenAiCompatible,
                &form.base_url(),
            )
            .unwrap()
        };

        let mut other = key_form();
        other.address = "https://models.example.com/v1".into();
        assert_eq!(
            forget_key(&other, &credentials),
            "No key is saved for this service, so nothing was forgotten."
        );
        assert!(has_key(&saved), "the first service keeps its key");

        assert_eq!(
            forget_key(&saved, &credentials),
            "The saved key is forgotten."
        );
        assert!(!has_key(&saved));
    }

    #[test]
    #[cfg(not(windows))]
    fn a_key_that_cannot_be_read_is_a_storage_error_and_nothing_is_switched_on() {
        let file = settings_file("unreadable");
        let credentials = CredentialStore::unreadable();
        let storage = ModelFailure::CredentialStore.message();
        let form = key_form();
        assert_eq!(
            apply(&form, &file, &credentials, |_| panic!("no notice")),
            Err(storage.into())
        );
        assert_eq!(file.load(), Ok(ModelSettings::Off));
        assert_eq!(form.key_status(&credentials), storage);
        assert_eq!(forget_key(&form, &credentials), storage);
    }

    #[test]
    fn the_window_fits_a_1366x768_screen_at_125_percent_with_its_buttons_on_screen() {
        let at_125 = |value: i32| (value * 120 + 48) / 96;
        // A tool window's caption and fixed frame at 125% stay under 40 px.
        let (width, height) = (at_125(WIDTH) + 16, at_125(HEIGHT) + 40);
        assert!(
            height <= 708,
            "{height} px is taller than the 708 px work area"
        );
        assert!(width <= 1366);

        let work = [0, 0, 1366, 708];
        let (x, y) = place(work, width, height);
        assert!(x >= 0 && x + width <= 1366);
        assert!(y >= 0 && y + height <= 708);
        assert_eq!(place([0, 0, 1000, 800], 600, 400), (200, 200));
        assert_eq!(
            place([100, 50, 700, 450], 800, 500),
            (100, 50),
            "too big: the caption stays on screen"
        );
        assert_eq!(place([-1920, 0, 0, 1040], 800, 600), (-1360, 220));
    }

    #[test]
    fn the_window_fits_the_work_area_at_100_to_200_percent() {
        // A tool window's caption and frame at each scale, as the render test uses.
        let frame = |dpi: i32| {
            let at = |value: i32| (value * dpi + 48) / 96;
            (at(16), at(40))
        };
        let cases = [
            (96, [0, 0, 1366, 720]),
            (120, [0, 0, 1366, 708]),
            (144, [0, 0, 1366, 696]),
            (192, [0, 0, 1920, 984]),
        ];
        for (dpi, work) in cases {
            let (frame_width, frame_height) = frame(dpi);
            let desired = (
                (WIDTH * dpi + 48) / 96 + frame_width,
                (HEIGHT * dpi + 48) / 96 + frame_height,
            );
            let (width, height) = fit_size(work, desired.0, desired.1);
            assert!(
                width <= work[2] - work[0] && height <= work[3] - work[1],
                "{dpi}: {width}x{height} does not fit {work:?}"
            );
            assert!(width > 0 && height > 0, "{dpi}");
            let (x, y) = place(work, width, height);
            assert!(
                x >= work[0] && y >= work[1] && x + width <= work[2] && y + height <= work[3],
                "{dpi}: at ({x},{y}) {width}x{height} leaves {work:?}"
            );
            let (client_width, client_height) = (width - frame_width, height - frame_height);
            let bounds = picker_bounds(client_width, client_height, dpi);
            assert!(
                bounds[0] >= 0
                    && bounds[1] >= 0
                    && bounds[2] <= client_width
                    && bounds[3] <= client_height,
                "{dpi}: picker {bounds:?} leaves the {client_width}x{client_height} client"
            );
        }
        assert_eq!(picker_bounds(760, 520, 96), [24, 80, 736, 500]);
        assert_eq!(header_height(760, 96), 80);
        for dpi in [96, 120, 144] {
            assert_eq!(
                header_height((760 * dpi + 48) / 96, dpi),
                (80 * dpi + 48) / 96
            );
        }
        assert!(
            header_height(1028, 192) > (80 * 192 + 48) / 96,
            "the lead wraps at 200% on a 1024 px screen"
        );
        let wrapped = picker_bounds(1028, 749, 192);
        assert_eq!(wrapped[1], header_height(1028, 192));
        assert!(wrapped[2] <= 1028 && wrapped[3] <= 749);
    }

    #[test]
    fn the_local_model_shows_its_size_and_state_before_any_download() {
        assert_eq!(
            model_line(&QWEN3_5_4B),
            "Qwen3.5-4B · 2.1 GB download · needs 3.5 GB free"
        );
        let nothing = OnDisk {
            runtime: false,
            model: false,
        };
        let everything = OnDisk {
            runtime: true,
            model: true,
        };
        let on = LocalSettings {
            enabled: true,
            model: QWEN3_5_4B.name.into(),
        };
        assert_eq!(
            local_status(&on, nothing),
            "On, but not downloaded yet: 2.2 GB to download. Press Download."
        );
        assert_eq!(
            local_status(&on, everything),
            "On. Qwen3.5-4B is downloaded and runs only on this PC."
        );
        let off = LocalSettings {
            enabled: false,
            model: MINISTRAL_3_3B.name.into(),
        };
        assert_eq!(
            local_status(&off, nothing),
            "Off. Turning it on needs a 2.0 GB download."
        );
        let question = download_question(&QWEN3_5_4B, nothing).unwrap();
        assert!(
            question.contains("Qwen3.5-4B from Hugging Face (2.1 GB)"),
            "{question}"
        );
        assert!(
            question.contains("llama.cpp runtime from GitHub (27 MB)"),
            "{question}"
        );
        assert_eq!(download_question(&QWEN3_5_4B, everything), None);
        assert_eq!(
            local_error(&LocalModelError::NotDownloaded {
                item: "Qwen3.5-4B".into()
            }),
            "The local model is not set up: Qwen3.5-4B is not downloaded."
        );
    }

    #[test]
    fn opencode_is_offered_next_to_the_other_providers() {
        assert!(PROVIDERS.contains(&Provider::OpenCode));
        assert_eq!(Provider::OpenCode.label(), "Sign in with OpenCode");
        assert_eq!(key_label(Provider::OpenCode), "Paste your OpenCode API key");
        assert_eq!(key_label(Provider::OpenAiKey), "API &key:");
        assert_eq!(OPENCODE_KEYS_URL, "https://opencode.ai/console");
        assert_eq!(
            Form::from_settings(&ModelSettings::OpenCode {
                model: "m".into(),
                go: true
            })
            .provider,
            Provider::OpenCode
        );
    }

    #[test]
    #[cfg(not(windows))]
    fn opencode_signed_in_fills_the_model_list() {
        let mut form = Form::default();
        form.choose(Provider::OpenCode);
        form.key = "oc_sk_test".into();
        let listed = vec![
            OpenCodeModel {
                id: "kimi-k3".into(),
                go: true,
            },
            OpenCodeModel {
                id: "claude-sonnet-5-5".into(),
                go: false,
            },
        ];
        assert_eq!(
            form.opencode_signed_in(Ok(listed.clone())),
            "Signed in to OpenCode"
        );
        assert_eq!(form.opencode, listed);
        assert_eq!(form.model, "kimi-k3");
        assert!(form.key.is_empty(), "the saved key leaves the box");
        assert_eq!(
            form.settings().unwrap(),
            ModelSettings::OpenCode {
                model: "kimi-k3".into(),
                go: true
            }
        );
        form.model = "claude-sonnet-5-5".into();
        assert_eq!(
            form.settings().unwrap(),
            ModelSettings::OpenCode {
                model: "claude-sonnet-5-5".into(),
                go: false
            }
        );
    }

    #[test]
    #[cfg(not(windows))]
    fn sign_out_of_opencode_removes_the_key_and_models() {
        let credentials = CredentialStore::default();
        models::save_api_key(
            &credentials,
            KeyProvider::OpenCode,
            OPENCODE_BASE_URL,
            "oc_sk_test",
        )
        .unwrap();
        let mut form = Form::default();
        form.choose(Provider::OpenCode);
        form.opencode = vec![OpenCodeModel {
            id: "kimi-k3".into(),
            go: true,
        }];
        form.model = "kimi-k3".into();

        assert_eq!(
            form.opencode_button(&credentials, false),
            "Sign in with OpenCode",
            "signing out is the Forget button's job"
        );
        assert_eq!(
            form.sign_out_opencode(&credentials),
            "Signed out of OpenCode."
        );
        assert!(
            !models::has_api_key(&credentials, KeyProvider::OpenCode, OPENCODE_BASE_URL).unwrap()
        );
        assert!(form.opencode.is_empty());
        assert_eq!(
            form.opencode_button(&credentials, false),
            "Sign in with OpenCode"
        );
    }

    #[test]
    #[cfg(not(windows))]
    fn opencode_key_never_reaches_the_log() {
        const SECRET: &str = "SECRET-7731";
        let mut form = Form::default();
        form.choose(Provider::OpenCode);

        form.key = SECRET.into();
        let refused = form.opencode_signed_in(Err(SignInFailure::WrongKey));
        assert_eq!(
            refused,
            "That key didn't work. Check it in your OpenCode Console."
        );

        form.key = SECRET.into();
        let accepted = form.opencode_signed_in(Ok(vec![OpenCodeModel {
            id: "kimi-k3".into(),
            go: true,
        }]));
        assert_eq!(accepted, "Signed in to OpenCode");
        assert!(
            form.key.is_empty(),
            "the key leaves the box once it is saved"
        );

        // Model settings write no activity-log line; even recorded as one, the
        // text the window shows never holds the key.
        let dir = std::env::temp_dir().join(format!("howlpc-opencode-log-{}", std::process::id()));
        let path = dir.join("activity.log");
        let log = crate::activity_log::ActivityLog::new(Some(path.clone()));
        for shown in [&refused, &accepted] {
            assert!(!shown.contains(SECRET), "{shown}");
            log.record(crate::activity_log::Entry::note(shown.as_str()));
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(SECRET), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(not(windows))]
    fn other_providers_keep_a_typed_model_name() {
        let file = settings_file("typed");
        let credentials = CredentialStore::default();
        for (provider, typed, key) in [
            (Provider::OpenAiKey, "gpt-custom-7", "sk-test"),
            (Provider::AnthropicKey, "claude-custom-9", "sk-ant-test"),
            (Provider::ChatGpt, "chatgpt-custom-5", ""),
        ] {
            let mut form = Form::default();
            form.choose(provider);
            form.model = typed.into();
            form.key = key.into();
            if provider == Provider::ChatGpt {
                form.account = Some("account".into());
            }
            assert_eq!(
                Form::from_settings(&form.settings().unwrap()).model,
                typed,
                "{provider:?}"
            );
            if provider != Provider::ChatGpt {
                apply(&form, &file, &credentials, |_| true).unwrap();
                assert_eq!(
                    Form::from_settings(&file.load().unwrap()).model,
                    typed,
                    "{provider:?} saved"
                );
            }
        }
    }

    #[cfg(not(windows))]
    fn go_kimi() -> ModelSettings {
        ModelSettings::OpenCode {
            model: "kimi-k3".into(),
            go: true,
        }
    }

    #[test]
    #[cfg(not(windows))]
    fn a_saved_opencode_go_model_stays_go_when_the_window_reopens() {
        let credentials = CredentialStore::default();
        models::save_api_key(
            &credentials,
            KeyProvider::OpenCode,
            OPENCODE_BASE_URL,
            "oc_sk_test",
        )
        .unwrap();
        let file = settings_file("reopen-go");
        file.save(&go_kimi()).unwrap();

        // Ui::reload builds the form exactly like this.
        let reopened = Form::from_settings(&file.load().unwrap());
        assert_eq!(reopened.settings().unwrap(), go_kimi(), "Form round-trip");
        apply(&reopened, &file, &credentials, |_| true).unwrap();
        assert_eq!(file.load().unwrap(), go_kimi(), "after Switch on again");
    }

    #[test]
    #[cfg(not(windows))]
    fn opencode_model_survives_switching_provider_and_back() {
        let mut form = Form::default();
        form.choose(Provider::OpenCode);
        form.opencode_signed_in(Ok(vec![OpenCodeModel {
            id: "kimi-k3".into(),
            go: true,
        }]));
        assert_eq!(form.model, "kimi-k3");
        form.choose(Provider::ChatGpt);
        form.choose(Provider::OpenCode);
        assert_eq!(form.settings().unwrap(), go_kimi());
    }

    #[test]
    #[cfg(not(windows))]
    fn a_reopened_window_still_lists_the_opencode_models() {
        let reopened = Form::from_settings(&go_kimi());
        assert_eq!(
            reopened.opencode,
            vec![OpenCodeModel {
                id: "kimi-k3".into(),
                go: true,
            }]
        );
        assert_eq!(reopened.settings().unwrap(), go_kimi());
    }

    #[test]
    #[cfg(not(windows))]
    fn switch_on_works_right_after_signing_in_to_opencode() {
        let file = settings_file("after-sign-in");
        let credentials = CredentialStore::default();
        let pasted = "oc_sk_test";
        let mut form = Form::default();
        form.choose(Provider::OpenCode);
        models::save_api_key(
            &credentials,
            KeyProvider::OpenCode,
            OPENCODE_BASE_URL,
            pasted,
        )
        .unwrap();
        form.opencode_signed_in(Ok(vec![OpenCodeModel {
            id: "kimi-k3".into(),
            go: true,
        }]));
        // Even if the key box still held the pasted key, Switch on uses only the
        // checked, saved key.
        form.key = pasted.into();
        let result = apply(&form, &file, &credentials, |_| true);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(file.load().unwrap(), form.settings().unwrap());
    }

    #[test]
    #[cfg(not(windows))]
    fn a_key_typed_for_another_provider_is_never_sent_to_opencode() {
        let mut form = Form::default();
        form.choose(Provider::AnthropicKey);
        form.key = "sk-ant-secret".into();
        // Even with the Console opened earlier, another provider's key is never checked.
        assert_eq!(form.opencode_press(true), OpenCodePress::Refuse);
        assert_eq!(form.opencode_press(false), OpenCodePress::Refuse);

        form.choose(Provider::OpenCode);
        form.key = "oc_sk_test".into();
        assert_eq!(
            form.opencode_press(false),
            OpenCodePress::Open,
            "the first press only opens the Console"
        );
        assert_eq!(form.opencode_press(true), OpenCodePress::Check);
        form.key.clear();
        assert_eq!(form.opencode_press(true), OpenCodePress::Empty);
    }

    #[test]
    #[cfg(not(windows))]
    fn an_opencode_result_after_choosing_another_provider_keeps_its_model() {
        let mut form = Form::default();
        form.choose(Provider::OpenCode);
        form.choose(Provider::AnthropicKey);
        form.model = "claude-custom-9".into();
        form.opencode_signed_in(Ok(vec![OpenCodeModel {
            id: "kimi-k3".into(),
            go: true,
        }]));
        assert_eq!(form.model, "claude-custom-9");
    }

    #[test]
    fn models_window_texts_fit_their_controls() {
        // The wizard's rule (wizard.rs:1089): 15 px Segoe UI, about 7.5 px a character.
        let fits = |text: &str, width: i32| {
            text.replace('&', "").chars().count() as f32 * 7.5 <= width as f32
        };
        for (text, width) in [
            ("Sign out of OpenCode", FORGET_WIDTH),
            (key_label(Provider::OpenCode), KEY_LABEL_WIDTH),
            ("Sign in with OpenCode", 160),
            ("&Sign in with ChatGPT...", 176),
            ("S&witch on", 72),
        ] {
            assert!(fits(text, width), "{text:?} in {width} px");
        }
    }

    #[test]
    fn model_combo_scrolls_long_typed_names() {
        assert_eq!(MODEL_COMBO_STYLE & 0x0040, 0x0040, "CBS_AUTOHSCROLL");
        assert_eq!(
            MODEL_COMBO_STYLE & 0x0080,
            0,
            "0x80 is CBS_OEMCONVERT on a combo, not ES_AUTOHSCROLL"
        );
        assert_eq!(
            MODEL_COMBO_STYLE & 0x0003,
            0x0002,
            "CBS_DROPDOWN stays editable"
        );
    }
}
