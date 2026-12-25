use std::{
    fs, io,
    net::IpAddr,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use ureq::http::Uri;

use super::{ModelFailure, validate_model};

pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
pub const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
/// OpenCode's inference gateway. An OpenCode key is saved for this address.
pub const OPENCODE_BASE_URL: &str = "https://opencode.ai/inference";

/// The user's model choice. Holds no key or token: those live in Windows
/// Credential Manager. `Off` is the default and sends nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModelSettings {
    #[default]
    Off,
    /// Sign in with ChatGPT; `account` is `ChatGptAccount::registration_id`.
    ChatGpt { account: String, model: String },
    /// An OpenAI-compatible chat completions service with the user's key,
    /// such as [`OPENAI_BASE_URL`]. HTTPS unless the server is on this PC.
    OpenAiCompatible { base_url: String, model: String },
    /// Anthropic's Messages API with the user's key.
    Anthropic { model: String },
    /// Sign in with OpenCode: a Console API key and a model from its live list.
    /// `go` is true for a model of the OpenCode Go subscription.
    OpenCode {
        model: String,
        #[serde(default)]
        go: bool,
    },
    /// An OpenAI-compatible server on this PC, such as Ollama or LM Studio.
    Local { url: String, model: String },
}

impl ModelSettings {
    pub fn validate(&self) -> Result<(), ModelFailure> {
        let model = match self {
            Self::Off => return Ok(()),
            Self::ChatGpt { account, model } => {
                if account.is_empty() || account.chars().any(char::is_control) {
                    return Err(ModelFailure::InvalidSettings);
                }
                model
            }
            Self::OpenAiCompatible { base_url, model } => {
                normalize_base(base_url)?;
                model
            }
            Self::Anthropic { model } | Self::OpenCode { model, .. } => model,
            Self::Local { url, model } => {
                if !is_local_server_url(url) {
                    return Err(ModelFailure::InvalidSettings);
                }
                model
            }
        };
        validate_model(model).map_err(|_| ModelFailure::InvalidSettings)
    }

    /// Whether this choice sends anything off this PC.
    pub fn is_remote(&self) -> bool {
        match self {
            Self::Off | Self::Local { .. } => false,
            Self::OpenAiCompatible { base_url, .. } => !is_loopback_url(base_url),
            Self::ChatGpt { .. } | Self::Anthropic { .. } | Self::OpenCode { .. } => true,
        }
    }

    /// A short label for the settings surface, such as "Anthropic · claude-x".
    pub fn label(&self) -> String {
        match self {
            Self::Off => "Off".into(),
            Self::ChatGpt { model, .. } => format!("ChatGPT · {model}"),
            Self::OpenAiCompatible { base_url, model } => {
                let host = base_url
                    .parse::<Uri>()
                    .ok()
                    .and_then(|uri| uri.host().map(str::to_owned))
                    .unwrap_or_default();
                format!("{host} · {model}")
            }
            Self::Anthropic { model } => format!("Anthropic · {model}"),
            Self::OpenCode { model, go: false } => format!("OpenCode · {model}"),
            Self::OpenCode { model, go: true } => format!("OpenCode Go · {model}"),
            Self::Local { model, .. } => format!("This PC · {model}"),
        }
    }
}

/// Where the choice is saved: %LOCALAPPDATA%\HowlPC\models.json by default.
#[derive(Clone, Debug)]
pub struct SettingsFile {
    path: PathBuf,
}

impl SettingsFile {
    pub fn default_location() -> Option<Self> {
        let root = std::env::var_os("LOCALAPPDATA")?;
        Some(Self::at(
            Path::new(&root).join("HowlPC").join("models.json"),
        ))
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A missing file means off. A file that cannot be read or understood is
    /// an error; the caller should treat it as off and say so.
    pub fn load(&self) -> Result<ModelSettings, ModelFailure> {
        self.load_with_last().map(|(settings, _)| settings)
    }

    /// [`load`](Self::load), and the provider that was switched off last, if
    /// the file remembers one. An older Howl ignores the extra field and reads
    /// the file as off; it never crashes or touches another file.
    pub fn load_with_last(&self) -> Result<(ModelSettings, Option<ModelSettings>), ModelFailure> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok((ModelSettings::Off, None));
            }
            Err(_) => return Err(ModelFailure::InvalidSettings),
        };
        let mut file: serde_json::Value =
            serde_json::from_str(&text).map_err(|_| ModelFailure::InvalidSettings)?;
        // "last" is read here and taken out before the choice is parsed, so
        // the choice's own strict format is unchanged.
        let last = file
            .as_object_mut()
            .and_then(|fields| fields.remove("last"));
        let settings: ModelSettings =
            serde_json::from_value(file).map_err(|_| ModelFailure::InvalidSettings)?;
        settings.validate()?;
        let last = match last {
            Some(last) => {
                let last: ModelSettings =
                    serde_json::from_value(last).map_err(|_| ModelFailure::InvalidSettings)?;
                last.validate()?;
                Some(last)
            }
            None => None,
        };
        Ok((settings, last))
    }

    /// Replaces the saved choice in one rename, so a crash never leaves half a file.
    pub fn save(&self, settings: &ModelSettings) -> Result<(), ModelFailure> {
        self.save_with_last(settings, None)
    }

    /// [`save`](Self::save), and the provider switched off last, kept so its
    /// fields can come back. A file without one is written exactly as before.
    pub fn save_with_last(
        &self,
        settings: &ModelSettings,
        last: Option<&ModelSettings>,
    ) -> Result<(), ModelFailure> {
        settings.validate()?;
        if let Some(last) = last {
            last.validate()?;
        }
        let text = match last {
            // Exactly as before, so today's files round-trip byte for byte.
            None => serde_json::to_string_pretty(settings),
            Some(last) => {
                let mut file =
                    serde_json::to_value(settings).map_err(|_| ModelFailure::InvalidSettings)?;
                let last = serde_json::to_value(last).map_err(|_| ModelFailure::InvalidSettings)?;
                file.as_object_mut()
                    .ok_or(ModelFailure::InvalidSettings)?
                    .insert("last".to_owned(), last);
                serde_json::to_string_pretty(&file)
            }
        }
        .map_err(|_| ModelFailure::InvalidSettings)?;
        let write = || -> io::Result<()> {
            if let Some(parent) = self.path.parent() {
                fs::create_dir_all(parent)?;
            }
            let temp = self.path.with_extension("json.tmp");
            fs::write(&temp, text.as_bytes())?;
            fs::rename(&temp, &self.path)
        };
        write().map_err(|_| ModelFailure::InvalidSettings)
    }
}

/// Checks a server address and returns it without a trailing slash. HTTPS is
/// required unless the host is this PC; user names, passwords, queries and
/// fragments are refused so a key never rides in the address.
pub(super) fn normalize_base(url: &str) -> Result<String, ModelFailure> {
    let url = url.trim().trim_end_matches('/');
    let uri: Uri = url.parse().map_err(|_| ModelFailure::InvalidSettings)?;
    let authority = uri.authority().ok_or(ModelFailure::InvalidSettings)?;
    if authority.as_str().contains('@')
        || uri.query().is_some()
        || url.contains('#')
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
        || uri.host().is_none_or(str::is_empty)
    {
        return Err(ModelFailure::InvalidSettings);
    }
    match uri.scheme_str() {
        Some("https") => {}
        Some("http") if is_loopback_url(url) => {}
        _ => return Err(ModelFailure::InvalidSettings),
    }
    Ok(url.to_owned())
}

pub(super) fn is_loopback_url(url: &str) -> bool {
    let Ok(uri) = url.trim().parse::<Uri>() else {
        return false;
    };
    let Some(host) = uri.host() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// The server and its port, if any, from an address `normalize_base`
/// accepts, such as `127.0.0.1:11434`; `None` when Howl refuses the address.
pub fn accepted_server(url: &str) -> Option<String> {
    let base = normalize_base(url).ok()?;
    let uri: Uri = base.parse().ok()?;
    let host = uri.host()?;
    Some(match uri.port_u16() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// Whether Howl accepts `url` as a model server on this PC: the address
/// [`ModelSettings::Local`] validates and the picker may call local.
pub fn is_local_server_url(url: &str) -> bool {
    normalize_base(url).is_ok() && is_loopback_url(url)
}
