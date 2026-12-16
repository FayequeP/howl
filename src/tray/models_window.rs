//! The Models window: switch a planner model on or off, and turn the local model on
//! with a model choice and its download. Nothing is switched on before the user has
//! seen what leaves the PC, and every failure is shown in plain words.

use howlpc::{
    brain::{
        CredentialStore,
        models::{self, KeyProvider, ModelFailure, ModelSettings, OPENAI_BASE_URL, SettingsFile},
    },
    llm::{
        LocalModelError, LocalSettings, ModelSpec,
        catalog::{GIB, MIB, RUNTIME_BYTES},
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
}

pub const PROVIDERS: [Provider; 5] = [
    Provider::Off,
    Provider::ChatGpt,
    Provider::OpenAiKey,
    Provider::AnthropicKey,
    Provider::LocalServer,
];

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Provider::Off => "Off (nothing is sent anywhere)",
            Provider::ChatGpt => "Sign in with ChatGPT",
            Provider::OpenAiKey => "My key for an OpenAI-compatible service",
            Provider::AnthropicKey => "My Anthropic key",
            Provider::LocalServer => "A model server on this PC",
        }
    }

    pub fn of(settings: &ModelSettings) -> Self {
        match settings {
            ModelSettings::Off => Provider::Off,
            ModelSettings::ChatGpt { .. } => Provider::ChatGpt,
            ModelSettings::OpenAiCompatible { .. } => Provider::OpenAiKey,
            ModelSettings::Anthropic { .. } => Provider::AnthropicKey,
            ModelSettings::Local { .. } => Provider::LocalServer,
        }
    }

    pub fn uses_model(self) -> bool {
        self != Provider::Off
    }

    pub fn uses_address(self) -> bool {
        matches!(self, Provider::OpenAiKey | Provider::LocalServer)
    }

    pub fn uses_key(self) -> bool {
        matches!(self, Provider::OpenAiKey | Provider::AnthropicKey)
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
            _ => None,
        }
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
}

impl Form {
    pub fn from_settings(settings: &ModelSettings) -> Self {
        let provider = Provider::of(settings);
        let (model, address, account) = match settings {
            ModelSettings::Off => (String::new(), String::new(), None),
            ModelSettings::ChatGpt { account, model } => {
                (model.clone(), String::new(), Some(account.clone()))
            }
            ModelSettings::OpenAiCompatible { base_url, model } => {
                (model.clone(), base_url.clone(), None)
            }
            ModelSettings::Anthropic { model } => (model.clone(), String::new(), None),
            ModelSettings::Local { url, model } => (model.clone(), url.clone(), None),
        };
        Self {
            provider,
            model,
            address,
            key: String::new(),
            account,
        }
    }

    /// Switch to another provider, keeping what still applies.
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
    if let Some(provider) = form.provider.key_provider()
        && form.key.trim().is_empty()
    {
        match models::has_api_key(credentials, provider, &form.base_url()) {
            Ok(true) => {}
            Ok(false) => return Err("Paste your API key, then press Switch on.".into()),
            Err(failure) => return Err(failure.message().into()),
        }
    }
    Ok(Next::Notice(models::privacy_notice(&settings)))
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
            let key = (!key.is_empty()).then_some(key);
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

/// The window's client size in 96-dpi units. It fits a 1366x768 screen at 125%, whose
/// work area is 708 px tall.
pub const WIDTH: i32 = 620;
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

/// One local model as the list shows it.
pub fn model_line(spec: &ModelSpec) -> String {
    format!(
        "{} · {} download · needs {} free",
        spec.name,
        gigabytes(spec.bytes),
        gigabytes(spec.min_available)
    )
}

/// What is on disk for the local model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnDisk {
    pub runtime: bool,
    pub model: bool,
}

/// Bytes still to download for `spec`.
pub fn download_bytes(spec: &ModelSpec, on_disk: OnDisk) -> u64 {
    (if on_disk.runtime { 0 } else { RUNTIME_BYTES }) + if on_disk.model { 0 } else { spec.bytes }
}

/// The local model's state in plain words.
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

#[cfg(test)]
mod tests {
    use super::*;
    use howlpc::llm::catalog::{MINISTRAL_3_3B, QWEN3_5_4B};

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
            Err("Paste your API key, then press Switch on.".into())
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
}

#[cfg(windows)]
pub(super) use ui::{dialog_message, open};

/// The window itself. It runs on the tray's UI thread; sign-in and downloads run on
/// their own threads and report back through `EVENTS`.
#[cfg(windows)]
#[allow(unsafe_code)]
mod ui {
    use super::*;
    use howlpc::{
        brain::ChatGptSignIn,
        llm::{
            LocalInstall, LocalSettingsFile,
            catalog::{CATALOG, RUNTIME_FILES},
            memory::system_memory,
        },
    };
    use std::{
        cell::RefCell,
        sync::{
            Mutex, PoisonError,
            atomic::{AtomicIsize, Ordering},
        },
        thread,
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
                Input::KeyboardAndMouse::{EnableWindow, SetFocus, VK_ESCAPE},
                Shell::ShellExecuteW,
                WindowsAndMessaging::*,
            },
        },
        core::{PCWSTR, w},
    };

    const CLASS: PCWSTR = w!("HowlPCModelsWindow");
    const EVENT: u32 = WM_APP + 41;
    const COMMAND: u32 = WM_APP + 42;
    const PROVIDER: usize = 1001;
    const MODEL: usize = 1002;
    const ADDRESS: usize = 1003;
    const KEY: usize = 1004;
    const SIGN_IN: usize = 1005;
    const FORGET: usize = 1006;
    const APPLY: usize = 1007;
    const LOCAL_ON: usize = 1008;
    const LOCAL_MODEL: usize = 1009;
    const DOWNLOAD: usize = 1010;
    const CLOSE: usize = 1011;
    /// One line of body text (15 px Segoe UI) in 96-dpi units; scaled with the rest.
    const LINE: i32 = 21;

    /// Results from the sign-in and download threads.
    enum Event {
        SignedIn(Result<(String, String, Option<String>), String>),
        Progress(String),
        Downloaded(Result<(), String>),
    }

    /// A question box to show once the window's state is released.
    enum Modal {
        Notice(Next),
        Download(String, &'static ModelSpec),
    }

    impl Modal {
        fn ask(&self, window: HWND) -> bool {
            let (text, title) = match self {
                Modal::Notice(Next::Notice(notice)) => (
                    format!("{notice}\r\n\r\nSwitch this model on?"),
                    w!("Howl · What is sent"),
                ),
                Modal::Notice(Next::SwitchOff) => return true,
                Modal::Download(question, _) => {
                    (question.clone(), w!("Howl · Download the local model"))
                }
            };
            let text = wide(&text);
            unsafe {
                MessageBoxW(
                    Some(window),
                    PCWSTR(text.as_ptr()),
                    title,
                    MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONINFORMATION,
                ) == IDOK
            }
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

    struct Ui {
        window: HWND,
        provider: HWND,
        model: HWND,
        address: HWND,
        key: HWND,
        sign_in: HWND,
        forget: HWND,
        account: HWND,
        apply: HWND,
        status: HWND,
        local_on: HWND,
        local_model: HWND,
        local_status: HWND,
        download: HWND,
        form: Form,
        local: LocalSettings,
        busy: bool,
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
            Some(install) => OnDisk {
                runtime: RUNTIME_FILES
                    .iter()
                    .all(|name| install.runtime_dir().join(name).is_file()),
                model: std::fs::metadata(install.model_path(spec))
                    .is_ok_and(|meta| meta.is_file() && meta.len() == spec.bytes),
            },
            None => OnDisk {
                runtime: false,
                model: false,
            },
        }
    }

    /// Show the window, reading the saved choices again.
    pub fn open() {
        let created = UI.with(|cell| {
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
                ui.reload();
                unsafe {
                    let _ = ShowWindow(ui.window, SW_SHOW);
                    let _ = SetForegroundWindow(ui.window);
                    let _ = SetFocus(Some(ui.provider));
                }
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
                let combo_open = [PROVIDER, LOCAL_MODEL].into_iter().any(|id| {
                    GetDlgItem(Some(window), id as i32).is_ok_and(|combo| {
                        SendMessageW(combo, CB_GETDROPPEDSTATE, None, None).0 != 0
                    })
                });
                if !combo_open {
                    let _ = ShowWindow(window, SW_HIDE);
                    return true;
                }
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
            let edit = tab | WS_BORDER.0 | ES_AUTOHSCROLL as u32;
            let combo = tab | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32;
            let push = tab | BS_PUSHBUTTON as u32;

            label("Model for multi-step tasks", [24, 16, 572, 22], heading)?;
            label(
                "Single commands always use Howl's own rules. A model plans tasks with several steps.",
                [24, 40, 572, 2 * LINE],
                body,
            )?;
            label("&Use:", [24, 92, 120, 20], body)?;
            let provider = control(
                w!("COMBOBOX"),
                "",
                combo,
                [150, 88, 446, 200],
                PROVIDER,
                body,
            )?;
            label("Model &name:", [24, 122, 120, 20], body)?;
            let model = control(w!("EDIT"), "", edit, [150, 118, 446, 26], MODEL, body)?;
            label("Server &address:", [24, 152, 120, 20], body)?;
            let address = control(w!("EDIT"), "", edit, [150, 148, 446, 26], ADDRESS, body)?;
            label("API &key:", [24, 182, 120, 20], body)?;
            let key = control(
                w!("EDIT"),
                "",
                edit | ES_PASSWORD as u32,
                [150, 178, 446, 26],
                KEY,
                body,
            )?;
            let account = label("", [150, 208, 446, 2 * LINE], body)?;
            let sign_in = control(
                w!("BUTTON"),
                "&Sign in with ChatGPT...",
                push,
                [24, 256, 200, BUTTON_HEIGHT],
                SIGN_IN,
                body,
            )?;
            let forget = control(
                w!("BUTTON"),
                "&Forget saved key",
                push,
                [232, 256, 180, BUTTON_HEIGHT],
                FORGET,
                body,
            )?;
            let apply = control(
                w!("BUTTON"),
                "S&witch on",
                tab | BS_DEFPUSHBUTTON as u32,
                [446, 256, 150, BUTTON_HEIGHT],
                APPLY,
                body,
            )?;
            let status = label("", [24, 292, 572, 3 * LINE], body)?;

            let local_on = control(
                w!("BUTTON"),
                "Use the &local model (it runs on this PC; nothing leaves the PC)",
                tab | BS_AUTOCHECKBOX as u32,
                [24, 364, 572, 24],
                LOCAL_ON,
                heading,
            )?;
            label("&Model:", [24, 398, 56, 20], body)?;
            let local_model = control(
                w!("COMBOBOX"),
                "",
                combo,
                [84, 394, 512, 200],
                LOCAL_MODEL,
                body,
            )?;
            let local_status = label("", [24, 426, 572, 2 * LINE], body)?;
            let download = control(
                w!("BUTTON"),
                "&Download...",
                push,
                [24, BOTTOM_ROW, 150, BUTTON_HEIGHT],
                DOWNLOAD,
                body,
            )?;
            control(
                w!("BUTTON"),
                "Close",
                push,
                [446, BOTTOM_ROW, 150, BUTTON_HEIGHT],
                CLOSE,
                body,
            )?;

            for choice in PROVIDERS {
                let text = wide(choice.label());
                SendMessageW(
                    provider,
                    CB_ADDSTRING,
                    None,
                    Some(LPARAM(text.as_ptr() as isize)),
                );
            }
            for spec in CATALOG {
                let text = wide(&model_line(spec));
                SendMessageW(
                    local_model,
                    CB_ADDSTRING,
                    None,
                    Some(LPARAM(text.as_ptr() as isize)),
                );
            }
            SendMessageW(key, EM_LIMITTEXT, Some(WPARAM(2048)), None);

            Ok(Ui {
                window,
                provider,
                model,
                address,
                key,
                sign_in,
                forget,
                account,
                apply,
                status,
                local_on,
                local_model,
                local_status,
                download,
                form: Form::default(),
                local: LocalSettings::default_for(None),
                busy: false,
                _fonts: [body, heading],
            })
        }
    }

    impl Ui {
        fn reload(&mut self) {
            let (form, status) = match settings_file().map(|file| file.load()) {
                Some(Ok(settings)) => (Form::from_settings(&settings), String::new()),
                Some(Err(failure)) => (Form::default(), failure.message().to_owned()),
                None => (
                    Form::default(),
                    "The settings folder is not available, so nothing can be saved.".to_owned(),
                ),
            };
            self.form = form;
            let total = system_memory().map(|memory| memory.total);
            self.local = match local_file() {
                Some(file) => file.load_or_default(total),
                None => LocalSettings::default_for(total),
            };
            self.show_form();
            self.set(self.status, &status);
            self.show_local();
        }

        fn set(&self, window: HWND, text: &str) {
            let text = wide(text);
            unsafe {
                let _ = SetWindowTextW(window, PCWSTR(text.as_ptr()));
            }
        }

        fn text(&self, window: HWND) -> String {
            unsafe {
                let mut buffer = vec![0u16; GetWindowTextLengthW(window).max(0) as usize + 1];
                let len = GetWindowTextW(window, &mut buffer).max(0) as usize;
                String::from_utf16_lossy(&buffer[..len])
            }
        }

        fn show_form(&self) {
            let provider = self.form.provider;
            let index = PROVIDERS.iter().position(|p| *p == provider).unwrap_or(0);
            unsafe {
                SendMessageW(self.provider, CB_SETCURSEL, Some(WPARAM(index)), None);
            }
            self.set(self.model, &self.form.model);
            self.set(self.address, &self.form.address);
            self.set(self.key, "");
            self.enable();
        }

        fn enable(&self) {
            let provider = self.form.provider;
            unsafe {
                let _ = EnableWindow(self.model, provider.uses_model() && !self.busy);
                let _ = EnableWindow(self.address, provider.uses_address() && !self.busy);
                let _ = EnableWindow(self.key, provider.uses_key() && !self.busy);
                let _ = EnableWindow(self.forget, provider.uses_key() && !self.busy);
                let _ = EnableWindow(self.sign_in, provider == Provider::ChatGpt && !self.busy);
                let _ = EnableWindow(self.apply, !self.busy);
                let _ = EnableWindow(self.download, !self.busy);
            }
            let account = match provider {
                Provider::ChatGpt => match &self.form.account {
                    Some(_) => "Signed in with ChatGPT.".to_owned(),
                    None => "Not signed in yet.".to_owned(),
                },
                _ => self.form.key_status(&CredentialStore::default()),
            };
            self.set(self.account, &account);
            self.set(
                self.apply,
                if provider == Provider::Off {
                    "&Save"
                } else {
                    "S&witch on"
                },
            );
        }

        fn show_local(&self) {
            let index = self
                .local
                .spec()
                .and_then(|spec| CATALOG.iter().position(|item| *item == spec))
                .unwrap_or(0);
            unsafe {
                SendMessageW(self.local_model, CB_SETCURSEL, Some(WPARAM(index)), None);
                SendMessageW(
                    self.local_on,
                    BM_SETCHECK,
                    Some(WPARAM(if self.local.enabled { 1 } else { 0 })),
                    None,
                );
            }
            let status = match self.local.spec() {
                Some(spec) => local_status(&self.local, on_disk(spec)),
                None => "Choose a local model.".into(),
            };
            self.set(self.local_status, &status);
        }

        /// Read the fields the user may have edited.
        fn read_form(&mut self) {
            self.form.model = self.text(self.model);
            if self.form.provider.uses_address() {
                self.form.address = self.text(self.address);
            }
            self.form.key = self.text(self.key);
        }

        /// Handle a control. A question box is returned rather than shown, so it is
        /// shown after the window's state is released.
        fn command(&mut self, id: usize) -> Option<Modal> {
            match id {
                PROVIDER => {
                    self.read_form();
                    let index = unsafe { SendMessageW(self.provider, CB_GETCURSEL, None, None) }.0;
                    if let Some(provider) = PROVIDERS.get(index as usize) {
                        self.form.choose(*provider);
                        self.set(self.address, &self.form.address);
                        self.set(self.key, "");
                        self.set(self.status, "");
                        self.enable();
                    }
                }
                ADDRESS => {
                    self.form.address = self.text(self.address);
                    self.enable();
                }
                APPLY => return self.apply(),
                FORGET => {
                    self.read_form();
                    let status = forget_key(&self.form, &CredentialStore::default());
                    self.set(self.status, &status);
                    self.enable();
                }
                SIGN_IN => self.sign_in(),
                LOCAL_ON | LOCAL_MODEL => self.save_local(),
                DOWNLOAD => return self.download(),
                CLOSE => unsafe {
                    let _ = ShowWindow(self.window, SW_HIDE);
                },
                _ => {}
            }
            None
        }

        fn apply(&mut self) -> Option<Modal> {
            self.read_form();
            if settings_file().is_none() {
                self.set(
                    self.status,
                    "The settings folder is not available, so nothing was saved.",
                );
                return None;
            }
            match check(&self.form, &CredentialStore::default()) {
                Ok(Next::SwitchOff) => {
                    self.finish_apply(&Next::SwitchOff, true);
                    None
                }
                Ok(next @ Next::Notice(_)) => Some(Modal::Notice(next)),
                Err(problem) => {
                    self.set(self.status, &problem);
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
            self.set(self.key, "");
            let status = result.unwrap_or_else(|problem| problem);
            self.set(self.status, &status);
            self.enable();
        }

        fn sign_in(&mut self) {
            self.read_form();
            self.busy = true;
            self.enable();
            self.set(
                self.status,
                "Finish signing in in your browser. Howl waits up to three minutes.",
            );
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

        fn save_local(&mut self) {
            let enabled = unsafe { SendMessageW(self.local_on, BM_GETCHECK, None, None) }.0 == 1;
            let index = unsafe { SendMessageW(self.local_model, CB_GETCURSEL, None, None) }.0;
            let Some(spec) = CATALOG.get(index as usize) else {
                return;
            };
            let chosen = LocalSettings {
                enabled,
                model: spec.name.to_owned(),
            };
            let saved = match local_file() {
                Some(file) => file.save(&chosen).map_err(|error| local_error(&error)),
                None => Err("The settings folder is not available, so nothing was saved.".into()),
            };
            match saved {
                Ok(()) => self.local = chosen,
                Err(problem) => self.set(self.status, &problem),
            }
            self.show_local();
        }

        fn download(&mut self) -> Option<Modal> {
            let spec = self.local.spec()?;
            if install().is_none() {
                self.set(
                    self.local_status,
                    "The settings folder is not available, so nothing can be downloaded.",
                );
                return None;
            }
            match download_question(spec, on_disk(spec)) {
                Some(question) => Some(Modal::Download(question, spec)),
                None => {
                    self.show_local();
                    None
                }
            }
        }

        fn start_download(&mut self, spec: &'static ModelSpec) {
            let Some(install) = install() else {
                return;
            };
            self.busy = true;
            self.enable();
            self.set(self.local_status, "Starting the download...");
            thread::spawn(move || {
                let result = install
                    .download(spec, |progress| {
                        post(Event::Progress(format!(
                            "{}% · {}",
                            progress.percent, progress.detail
                        )))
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
                Modal::Download(_, spec) if yes => self.start_download(spec),
                Modal::Download(..) => {}
            }
        }

        fn event(&mut self, event: Event) {
            match event {
                Event::SignedIn(result) => {
                    self.busy = false;
                    match result {
                        Ok((account, email, model)) => {
                            self.form.account = Some(account);
                            if self.text(self.model).trim().is_empty()
                                && let Some(model) = model
                            {
                                self.form.model = model;
                                self.set(self.model, &self.form.model);
                            }
                            self.set(
                                self.status,
                                &format!("Signed in as {email}. Press Switch on to use it."),
                            );
                        }
                        Err(problem) => self.set(self.status, &problem),
                    }
                    self.enable();
                }
                Event::Progress(text) => self.set(self.local_status, &text),
                Event::Downloaded(result) => {
                    self.busy = false;
                    self.enable();
                    match result {
                        Ok(()) => self.show_local(),
                        Err(problem) => self.set(self.local_status, &problem),
                    }
                }
            }
        }
    }

    fn with_ui(action: impl FnOnce(&mut Ui)) -> bool {
        UI.with(|cell| match cell.try_borrow_mut() {
            Ok(mut slot) => {
                if let Some(ui) = slot.as_mut() {
                    action(ui);
                }
                true
            }
            Err(_) => false,
        })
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
            if !with_ui(|ui| {
                if let Some(event) = event.take() {
                    ui.event(event);
                }
            }) {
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
                WM_CTLCOLORSTATIC => {
                    let dc = HDC(wparam.0 as *mut _);
                    SetTextColor(dc, COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
                    SetBkColor(dc, COLORREF(GetSysColor(COLOR_WINDOW)));
                    return LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize);
                }
                DM_GETDEFID => return LRESULT(((DC_HASDEFID as isize) << 16) | APPLY as isize),
                WM_COMMAND => {
                    let id = wparam.0 & 0xffff;
                    let code = (wparam.0 >> 16) as u32;
                    let wanted = match id {
                        PROVIDER | LOCAL_MODEL => code == CBN_SELCHANGE,
                        ADDRESS => code == EN_KILLFOCUS,
                        MODEL | KEY => false,
                        _ => code == BN_CLICKED,
                    };
                    if wanted {
                        let _ = PostMessageW(Some(hwnd), COMMAND, WPARAM(id), LPARAM(0));
                    }
                }
                COMMAND => {
                    // A command that arrives while a question box is open finds the
                    // state in use and is dropped: the box is modal, and the fields
                    // are read again when the user acts.
                    let mut modal = None;
                    with_ui(|ui| modal = ui.command(wparam.0));
                    if let Some(modal) = modal {
                        let yes = modal.ask(hwnd);
                        with_ui(|ui| ui.answered(modal, yes));
                    }
                    drain();
                }
                EVENT => drain(),
                _ => return DefWindowProcW(hwnd, message, wparam, lparam),
            }
            LRESULT(0)
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }
}
