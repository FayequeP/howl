//! Opt-in models for the task planner: ChatGPT sign-in, your own API key for
//! an OpenAI-compatible service or Anthropic, or a local OpenAI-compatible
//! server. Each implements [`planner::Model`](crate::planner::Model).
//!
//! The default is [`ModelSettings::Off`]: nothing is constructed and nothing
//! is sent until the user switches a provider on. Every failure becomes a
//! typed [`ModelFailure`] with plain-words text and ends the reply as a
//! [`ModelError`]; a failure is never turned into reply text, so it can never
//! become a planned action.

mod settings;
mod sse;
// The tests use the in-memory credential store; on Windows it is the real one.
#[cfg(all(test, not(windows)))]
mod tests;

use std::{fmt, io::BufReader, sync::Arc, time::Duration};

use base64::{Engine, prelude::BASE64_STANDARD};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ureq::{Agent, http::Uri};

use super::{BrainError, ChatGptSignIn, CredentialStore, providers::validate_model};
use crate::planner::{Model, ModelError, Prompt};
pub use settings::{ANTHROPIC_BASE_URL, ModelSettings, OPENAI_BASE_URL, SettingsFile};

const MAX_REPLY_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: u64 = 1024 * 1024;
const MAX_ERROR_BYTES: u64 = 16 * 1024;
const ANTHROPIC_MAX_TOKENS: u32 = 4096;

/// Why a model could not reply. [`ModelFailure::message`] is the text to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelFailure {
    /// No ChatGPT sign-in is saved for the chosen account.
    NotSignedIn,
    /// The ChatGPT sign-in was rejected or could not be renewed.
    SignInExpired,
    /// Signed in, but the user has not allowed plan usage.
    NoPlanPermission,
    MissingKey,
    WrongKey,
    /// Quota, billing or rate limit.
    Quota,
    /// A cloud service could not be reached.
    Network,
    /// A server on this PC is not answering.
    Unreachable,
    /// The provider or the model declined the request.
    Refused,
    ModelNotFound,
    ServiceError,
    BadReply,
    CutOff,
    InvalidSettings,
    CredentialStore,
}

impl ModelFailure {
    pub fn message(self) -> &'static str {
        match self {
            Self::NotSignedIn => "You are not signed in with ChatGPT. Sign in from model settings.",
            Self::SignInExpired => {
                "Your ChatGPT sign-in has expired. Sign in again from model settings."
            }
            Self::NoPlanPermission => {
                "Your ChatGPT sign-in does not allow Howl to use your plan. Sign in again and allow plan usage."
            }
            Self::MissingKey => "No API key is saved for this model. Add one in model settings.",
            Self::WrongKey => "The API key was not accepted. Check it in model settings.",
            Self::Quota => {
                "The provider says your quota or rate limit is used up. Try again later, or check your plan and billing."
            }
            Self::Network => {
                "Could not reach the model service. Check your internet connection and try again."
            }
            Self::Unreachable => {
                "The model server on this PC is not answering. Check that it is running at the address in model settings."
            }
            Self::Refused => "The model service refused this request.",
            Self::ModelNotFound => {
                "The model name in model settings was not found. Check the name and your access to it."
            }
            Self::ServiceError => "The model service had a problem. Try again later.",
            Self::BadReply => "The model sent a reply Howl could not read.",
            Self::CutOff => "The model's reply was cut off before it finished.",
            Self::InvalidSettings => {
                "The model settings are not valid. Choose the model again in model settings."
            }
            Self::CredentialStore => {
                "Could not read or save the key or sign-in in Windows Credential Manager."
            }
        }
    }
}

impl fmt::Display for ModelFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ModelFailure {}

impl From<ModelFailure> for ModelError {
    /// The planner adds its own full stop.
    fn from(failure: ModelFailure) -> Self {
        ModelError(failure.message().trim_end_matches('.').to_owned())
    }
}

fn sign_in_failure(error: BrainError) -> ModelFailure {
    match error {
        BrainError::SignInRequired | BrainError::MissingCredential => ModelFailure::NotSignedIn,
        BrainError::SignInExpired | BrainError::HttpStatus(400 | 401 | 403) => {
            ModelFailure::SignInExpired
        }
        BrainError::PlanPermissionRequired => ModelFailure::NoPlanPermission,
        BrainError::CredentialStore => ModelFailure::CredentialStore,
        BrainError::Transport => ModelFailure::Network,
        BrainError::HttpStatus(402 | 429) => ModelFailure::Quota,
        BrainError::HttpStatus(_) => ModelFailure::ServiceError,
        BrainError::InvalidConfig | BrainError::InvalidInput => ModelFailure::InvalidSettings,
        BrainError::InvalidResponse
        | BrainError::SignInFailed
        | BrainError::SignInCancelled
        | BrainError::RevocationUnconfirmed => ModelFailure::BadReply,
    }
}

/// The two providers that use a key of the user's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyProvider {
    OpenAiCompatible,
    Anthropic,
}

impl KeyProvider {
    fn credential_name(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "models/openai-compatible",
            Self::Anthropic => "models/anthropic",
        }
    }
}

/// A saved key remembers the server it was saved for, so changing the
/// address never sends the key to a different server.
#[derive(Serialize, Deserialize)]
struct SavedKey {
    base_url: String,
    key: String,
}

/// Saves a key for `base_url` in Windows Credential Manager (memory only on
/// other systems). It is never written to a file or a log.
pub fn save_api_key(
    credentials: &CredentialStore,
    provider: KeyProvider,
    base_url: &str,
    key: &str,
) -> Result<(), ModelFailure> {
    let key = key.trim();
    if key.is_empty() || key.len() > 2048 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(ModelFailure::WrongKey);
    }
    let saved = SavedKey {
        base_url: settings::normalize_base(base_url)?,
        key: key.to_owned(),
    };
    let bytes = serde_json::to_vec(&saved).map_err(|_| ModelFailure::CredentialStore)?;
    credentials
        .put(provider.credential_name(), &bytes)
        .map_err(|_| ModelFailure::CredentialStore)
}

/// Forgets the key saved for this provider and this exact server. Returns
/// false, and forgets nothing, when no key is saved for that server.
pub fn forget_api_key(
    credentials: &CredentialStore,
    provider: KeyProvider,
    base_url: &str,
) -> Result<bool, ModelFailure> {
    if !has_api_key(credentials, provider, base_url)? {
        return Ok(false);
    }
    credentials
        .remove(provider.credential_name())
        .map(|()| true)
        .map_err(|_| ModelFailure::CredentialStore)
}

/// Whether a key is saved for this provider and this exact server.
pub fn has_api_key(
    credentials: &CredentialStore,
    provider: KeyProvider,
    base_url: &str,
) -> Result<bool, ModelFailure> {
    match load_key(credentials, provider, base_url) {
        Ok(_) => Ok(true),
        Err(ModelFailure::MissingKey) => Ok(false),
        Err(failure) => Err(failure),
    }
}

fn load_key(
    credentials: &CredentialStore,
    provider: KeyProvider,
    base_url: &str,
) -> Result<String, ModelFailure> {
    let bytes = credentials
        .get(provider.credential_name())
        .map_err(|_| ModelFailure::CredentialStore)?
        .ok_or(ModelFailure::MissingKey)?;
    let saved: SavedKey =
        serde_json::from_slice(&bytes).map_err(|_| ModelFailure::CredentialStore)?;
    if saved.base_url != settings::normalize_base(base_url)? {
        return Err(ModelFailure::MissingKey);
    }
    Ok(saved.key)
}

/// Switches a provider on and saves the choice. Pass `api_key` to save a new
/// key for a key provider; without it a key must already be saved for the
/// same server. A ChatGPT account must already be signed in with plan usage.
/// Choosing [`ModelSettings::Off`] is the same as [`switch_off`].
/// Makes no network request.
pub fn switch_on(
    file: &SettingsFile,
    credentials: &CredentialStore,
    settings: &ModelSettings,
    api_key: Option<&str>,
) -> Result<(), ModelFailure> {
    settings.validate()?;
    match settings {
        ModelSettings::Off => return switch_off(file),
        ModelSettings::OpenAiCompatible { base_url, .. } => ensure_key(
            credentials,
            KeyProvider::OpenAiCompatible,
            base_url,
            api_key,
        )?,
        ModelSettings::Anthropic { .. } => ensure_key(
            credentials,
            KeyProvider::Anthropic,
            ANTHROPIC_BASE_URL,
            api_key,
        )?,
        ModelSettings::ChatGpt { account, .. } => {
            let sign_in = ChatGptSignIn::new(credentials.clone());
            let accounts = sign_in.accounts().map_err(sign_in_failure)?;
            let account = accounts
                .iter()
                .find(|saved| saved.registration_id() == account)
                .ok_or(ModelFailure::NotSignedIn)?;
            if !sign_in
                .plan_usage_enabled(account)
                .map_err(sign_in_failure)?
            {
                return Err(ModelFailure::NoPlanPermission);
            }
        }
        ModelSettings::Local { .. } => {}
    }
    file.save(settings)
}

fn ensure_key(
    credentials: &CredentialStore,
    provider: KeyProvider,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<(), ModelFailure> {
    match api_key {
        Some(key) => save_api_key(credentials, provider, base_url, key),
        None => load_key(credentials, provider, base_url).map(drop),
    }
}

/// Switches every model off. Saved keys and sign-ins stay until forgotten.
pub fn switch_off(file: &SettingsFile) -> Result<(), ModelFailure> {
    file.save(&ModelSettings::Off)
}

/// Builds the planner model for the saved choice, or `None` when off.
/// Reads no credentials and makes no request until the planner asks for a reply.
pub fn open(
    settings: &ModelSettings,
    credentials: CredentialStore,
) -> Result<Option<PlannerModel>, ModelFailure> {
    settings.validate()?;
    let backend = match settings {
        ModelSettings::Off => return Ok(None),
        ModelSettings::OpenAiCompatible { base_url, model } => Backend::OpenAiCompatible {
            base_url: settings::normalize_base(base_url)?,
            model: model.clone(),
            key: true,
        },
        ModelSettings::Local { url, model } => Backend::OpenAiCompatible {
            base_url: settings::normalize_base(url)?,
            model: model.clone(),
            key: false,
        },
        ModelSettings::Anthropic { model } => Backend::Anthropic {
            base_url: ANTHROPIC_BASE_URL.into(),
            model: model.clone(),
        },
        ModelSettings::ChatGpt { account, model } => Backend::ChatGpt {
            sign_in: ChatGptSignIn::new(credentials.clone()),
            account: account.clone(),
            model: model.clone(),
        },
    };
    Ok(Some(PlannerModel::new(backend, credentials)))
}

/// What leaves the PC with this choice, in plain words, for the settings
/// surface to show before the user switches a provider on.
pub fn privacy_notice(settings: &ModelSettings) -> String {
    const TABLE: &str = "Each time the planner needs a reply (once per instruction and again after steps while a task runs) Howl sends your instruction, the controls table of the window you are working in (its title and each control's role, name, value and whether it is enabled), your open app windows' titles, the plan so far, your notes and your recent tasks.";
    let pictures = if sees_images(settings) {
        "For a window it cannot read well, it also sends a screenshot of that window alone, listed in the activity log."
    } else {
        "It does not send screenshots, files or what other windows hold."
    };
    let sent = format!("{TABLE} {pictures}");
    match settings {
        ModelSettings::Off => "No model is on. Nothing is sent anywhere.".into(),
        ModelSettings::Local { url, .. } => format!(
            "{sent} It goes only to the server at {url} on this PC; nothing leaves this PC."
        ),
        ModelSettings::OpenAiCompatible { base_url, .. } => format!(
            "{sent} It goes to {base_url} with your API key. That service's terms and charges apply."
        ),
        ModelSettings::Anthropic { .. } => format!(
            "{sent} It goes to Anthropic ({ANTHROPIC_BASE_URL}) with your API key. Anthropic's terms and charges apply."
        ),
        ModelSettings::ChatGpt { .. } => format!(
            "{sent} It goes to OpenAI using your ChatGPT sign-in and counts toward your ChatGPT plan's usage."
        ),
    }
}

/// Whether a model chosen with `settings` is sent screenshots: only a cloud model of a
/// kind known to read images. A server on this PC, or another service's model whose
/// image support Howl cannot know, gets text only.
fn sees_images(settings: &ModelSettings) -> bool {
    match settings {
        ModelSettings::Anthropic { model } => claude_sees(model),
        ModelSettings::ChatGpt { model, .. } => openai_sees(model),
        ModelSettings::OpenAiCompatible { base_url, model } => {
            settings::normalize_base(base_url).is_ok_and(|base| base == OPENAI_BASE_URL)
                && openai_sees(model)
        }
        ModelSettings::Off | ModelSettings::Local { .. } => false,
    }
}

/// A Claude model of a family known to read images: Claude 3 Opus, Sonnet and Haiku,
/// 3.5 and 3.7 Sonnet, and Opus, Sonnet, Haiku or Fable 4 and later. Any other name is
/// text only.
fn claude_sees(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    let Some(name) = model.strip_prefix("claude-") else {
        return false;
    };
    const CLAUDE_3: &[&str] = &["3-opus", "3-sonnet", "3-haiku", "3-5-sonnet", "3-7-sonnet"];
    if CLAUDE_3
        .iter()
        .any(|family| name == *family || name.starts_with(&format!("{family}-")))
    {
        return true;
    }
    ["opus-", "sonnet-", "haiku-", "fable-"].iter().any(|tier| {
        name.strip_prefix(tier)
            .and_then(|rest| rest.split(['-', '.']).next())
            .and_then(|major| major.parse::<u32>().ok())
            .is_some_and(|major| major >= 4)
    })
}

/// An OpenAI model of a family known to read images: GPT-4o, GPT-4.1, GPT-4.5,
/// GPT-4 Turbo, GPT-5 and later, o1, o3 and o4-mini. Audio, realtime, speech,
/// transcription, search and image-making models are text only here, as is any
/// other name.
fn openai_sees(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    const NOT_CHAT_IMAGES: &[&str] = &[
        "audio",
        "realtime",
        "transcribe",
        "tts",
        "search",
        "image",
        "embedding",
        "instruct",
    ];
    if NOT_CHAT_IMAGES.iter().any(|kind| model.contains(kind)) {
        return false;
    }
    let family = |family: &str| model == family || model.starts_with(&format!("{family}-"));
    const FAMILIES: &[&str] = &[
        "gpt-4o",
        "chatgpt-4o",
        "gpt-4.1",
        "gpt-4.5",
        "gpt-4-turbo",
        "o1",
        "o3",
        "o4-mini",
    ];
    if model.starts_with("o1-mini")
        || model.starts_with("o1-preview")
        || model.starts_with("o3-mini")
    {
        return false;
    }
    if FAMILIES.iter().any(|name| family(name)) {
        return true;
    }
    model
        .strip_prefix("gpt-")
        .and_then(|rest| rest.split(['-', '.']).next())
        .and_then(|major| major.parse::<u32>().ok())
        .is_some_and(|major| major >= 5)
}

enum Backend {
    OpenAiCompatible {
        base_url: String,
        model: String,
        key: bool,
    },
    Anthropic {
        base_url: String,
        model: String,
    },
    ChatGpt {
        sign_in: ChatGptSignIn,
        account: String,
        model: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Protocol {
    ChatCompletions,
    Anthropic,
    Responses,
}

/// One switched-on provider, used by the planner through [`Model`].
pub struct PlannerModel {
    backend: Backend,
    credentials: CredentialStore,
    agent: Agent,
    last_failure: Option<ModelFailure>,
}

impl PlannerModel {
    fn new(backend: Backend, credentials: CredentialStore) -> Self {
        let local = matches!(&backend, Backend::OpenAiCompatible { key: false, .. });
        Self {
            backend,
            credentials,
            agent: agent(local),
            last_failure: None,
        }
    }

    /// The typed reason the last reply failed, for the host to show or act on.
    pub fn last_failure(&self) -> Option<ModelFailure> {
        self.last_failure
    }

    /// See [`sees_images`].
    fn sees(&self) -> bool {
        match &self.backend {
            Backend::Anthropic { model, .. } => claude_sees(model),
            Backend::ChatGpt { model, .. } => openai_sees(model),
            Backend::OpenAiCompatible {
                base_url,
                key,
                model,
            } => *key && base_url == OPENAI_BASE_URL && openai_sees(model),
        }
    }

    /// Whether this provider sends data off this PC.
    pub fn is_remote(&self) -> bool {
        match &self.backend {
            Backend::OpenAiCompatible { base_url, .. } => !settings::is_loopback_url(base_url),
            Backend::Anthropic { .. } | Backend::ChatGpt { .. } => true,
        }
    }

    /// Sends `prompt` once `may_send` allows it. Keys and sign-ins, including a
    /// sign-in renewal over the network, are prepared first, so the answer covers
    /// the whole wait. `Ok(None)` means nothing was sent.
    fn start(
        &self,
        prompt: &Prompt,
        may_send: &mut dyn FnMut() -> bool,
    ) -> Result<Option<(ureq::Body, Protocol, bool)>, ModelFailure> {
        let loopback = !self.is_remote();
        let picture = prompt
            .image
            .as_ref()
            .filter(|_| self.sees())
            .map(|image| BASE64_STANDARD.encode(&image.png));
        let data_url = |data: &str| format!("data:image/png;base64,{data}");
        let (url, headers, body, protocol) = match &self.backend {
            Backend::OpenAiCompatible {
                base_url,
                model,
                key,
            } => {
                let mut headers = vec![("accept", "text/event-stream".to_owned())];
                if *key {
                    let key = load_key(&self.credentials, KeyProvider::OpenAiCompatible, base_url)?;
                    headers.push(("authorization", format!("Bearer {key}")));
                }
                let user = match &picture {
                    Some(data) => json!([
                        { "type": "text", "text": prompt.user },
                        { "type": "image_url", "image_url": { "url": data_url(data) } },
                    ]),
                    None => json!(prompt.user),
                };
                let body = json!({
                    "model": model,
                    "messages": [
                        { "role": "system", "content": prompt.system },
                        { "role": "user", "content": user },
                    ],
                    "stream": true,
                });
                (chat_url(base_url), headers, body, Protocol::ChatCompletions)
            }
            Backend::Anthropic { base_url, model } => {
                let key = load_key(
                    &self.credentials,
                    KeyProvider::Anthropic,
                    ANTHROPIC_BASE_URL,
                )?;
                let headers = vec![
                    ("accept", "text/event-stream".to_owned()),
                    ("x-api-key", key),
                    ("anthropic-version", "2023-06-01".to_owned()),
                ];
                let user = match &picture {
                    Some(data) => json!([
                        {
                            "type": "image",
                            "source": { "type": "base64", "media_type": "image/png", "data": data },
                        },
                        { "type": "text", "text": prompt.user },
                    ]),
                    None => json!(prompt.user),
                };
                let body = json!({
                    "model": model,
                    "system": prompt.system,
                    "messages": [{ "role": "user", "content": user }],
                    "max_tokens": ANTHROPIC_MAX_TOKENS,
                    "stream": true,
                });
                (
                    format!("{base_url}/v1/messages"),
                    headers,
                    body,
                    Protocol::Anthropic,
                )
            }
            Backend::ChatGpt {
                sign_in,
                account,
                model,
            } => {
                let accounts = sign_in.accounts().map_err(sign_in_failure)?;
                let account = accounts
                    .iter()
                    .find(|saved| saved.registration_id() == account)
                    .ok_or(ModelFailure::NotSignedIn)?;
                let token = sign_in.access_token(account).map_err(sign_in_failure)?;
                let headers = vec![
                    ("accept", "text/event-stream".to_owned()),
                    ("authorization", format!("Bearer {token}")),
                ];
                let user = match &picture {
                    Some(data) => json!([
                        { "type": "input_text", "text": prompt.user },
                        { "type": "input_image", "image_url": data_url(data) },
                    ]),
                    None => json!(prompt.user),
                };
                let body = json!({
                    "model": model,
                    "input": [
                        { "role": "developer", "content": prompt.system },
                        { "role": "user", "content": user },
                    ],
                    "store": false,
                    "stream": true,
                });
                (
                    format!("{}/responses", sign_in.resource()),
                    headers,
                    body,
                    Protocol::Responses,
                )
            }
        };
        let mut builder = ureq::http::Request::builder()
            .method("POST")
            .uri(&url)
            .header("content-type", "application/json");
        for (name, value) in &headers {
            builder = builder.header(*name, value);
        }
        let request = builder
            .body(body.to_string())
            .map_err(|_| ModelFailure::InvalidSettings)?;
        if !may_send() {
            return Ok(None);
        }
        let response = self
            .agent
            .run(request)
            .map_err(|error| connection_failure(&error, loopback))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let detail = response
                .into_body()
                .into_with_config()
                .limit(MAX_ERROR_BYTES)
                .read_to_vec()
                .unwrap_or_default();
            return Err(status_failure(status, &detail, protocol));
        }
        Ok(Some((response.into_body(), protocol, loopback)))
    }
}

impl Model for PlannerModel {
    fn sees_images(&self) -> bool {
        self.sees()
    }

    fn reply<'a>(
        &'a mut self,
        prompt: &Prompt,
    ) -> Box<dyn Iterator<Item = Result<String, ModelError>> + 'a> {
        self.reply_if(prompt, &mut || true)
    }

    fn reply_if<'a>(
        &'a mut self,
        prompt: &Prompt,
        may_send: &mut dyn FnMut() -> bool,
    ) -> Box<dyn Iterator<Item = Result<String, ModelError>> + 'a> {
        self.last_failure = None;
        match self.start(prompt, may_send) {
            Ok(None) => Box::new(std::iter::once(Err(ModelError::not_sent()))),
            Ok(Some((body, protocol, loopback))) => {
                let reader = body.into_with_config().limit(MAX_BODY_BYTES).reader();
                Box::new(Reply {
                    events: sse::Events::new(BufReader::new(reader)),
                    parser: sse::Parser::new(protocol),
                    failure: &mut self.last_failure,
                    server: server_on_this_pc(&self.backend),
                    loopback,
                    pending: None,
                    finished: false,
                    bytes: 0,
                })
            }
            Err(failure) => {
                self.last_failure = Some(failure);
                Box::new(std::iter::once(Err(model_error(
                    failure,
                    server_on_this_pc(&self.backend),
                ))))
            }
        }
    }
}

struct Reply<'a> {
    events: sse::Events<BufReader<ureq::BodyReader<'static>>>,
    parser: sse::Parser,
    failure: &'a mut Option<ModelFailure>,
    /// See [`server_on_this_pc`].
    server: Option<&'a str>,
    loopback: bool,
    pending: Option<sse::End>,
    finished: bool,
    bytes: usize,
}

impl Reply<'_> {
    fn end(&mut self, end: sse::End) -> Option<Result<String, ModelError>> {
        self.finished = true;
        match end {
            sse::End::Done => None,
            sse::End::Failed(failure) => {
                *self.failure = Some(failure);
                Some(Err(model_error(failure, self.server)))
            }
        }
    }
}

impl Iterator for Reply<'_> {
    type Item = Result<String, ModelError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        if let Some(end) = self.pending.take() {
            return self.end(end);
        }
        loop {
            let data = match self.events.next_data() {
                Ok(Some(data)) => data,
                Ok(None) => {
                    let end = self.parser.finish();
                    return self.end(end);
                }
                Err(_) => {
                    let failure = if self.loopback {
                        ModelFailure::Unreachable
                    } else {
                        ModelFailure::Network
                    };
                    return self.end(sse::End::Failed(failure));
                }
            };
            let (text, end) = self.parser.event(&data);
            self.pending = end;
            if let Some(text) = text.filter(|text| !text.is_empty()) {
                self.bytes += text.len();
                if self.bytes > MAX_REPLY_BYTES {
                    self.pending = None;
                    return self.end(sse::End::Failed(ModelFailure::BadReply));
                }
                return Some(Ok(text));
            }
            if let Some(end) = self.pending.take() {
                return self.end(end);
            }
        }
    }
}

fn agent(local: bool) -> Agent {
    // Same TLS setup as the other Brain requests; see transport::agent.
    #[allow(deprecated)]
    let crypto = rustls::crypto::ring::default_provider();
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(crypto))
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(if local { 3 } else { 15 })))
        .timeout_global(Some(Duration::from_secs(180)))
        .build()
        .into()
}

/// The address of the model server on this PC that the user switched on, which needs no
/// key, as opposed to a cloud model or any other server with a key.
fn server_on_this_pc(backend: &Backend) -> Option<&str> {
    match backend {
        Backend::OpenAiCompatible {
            base_url,
            key: false,
            ..
        } => Some(base_url),
        _ => None,
    }
}

/// How the planner's error for a model server on this PC that does not answer begins,
/// before its address.
pub const SERVER_UNREACHABLE: &str = "Howl can't reach the model server at";

/// What the planner is told when a reply fails. A model server on this PC that does not
/// answer is named by its address, with the way back to the built-in model: that switch
/// outranks the built-in model, and Howl never falls back to another model on its own.
fn model_error(failure: ModelFailure, server: Option<&str>) -> ModelError {
    match (failure, server) {
        (ModelFailure::Unreachable, Some(address)) => ModelError(format!(
            "{SERVER_UNREACHABLE} {address}. Start it, or turn off \"A model server on this PC\" in Models to use the built-in model"
        )),
        _ => failure.into(),
    }
}

fn chat_url(base_url: &str) -> String {
    let bare = base_url
        .parse::<Uri>()
        .is_ok_and(|uri| matches!(uri.path(), "" | "/"));
    if bare {
        format!("{base_url}/v1/chat/completions")
    } else {
        format!("{base_url}/chat/completions")
    }
}

fn connection_failure(error: &ureq::Error, loopback: bool) -> ModelFailure {
    match error {
        ureq::Error::Http(_) | ureq::Error::BadUri(_) => ModelFailure::InvalidSettings,
        ureq::Error::BodyExceedsLimit(_) => ModelFailure::BadReply,
        _ if loopback => ModelFailure::Unreachable,
        _ => ModelFailure::Network,
    }
}

/// The provider's own error code, from an error body or a streamed error event.
fn error_code(value: &Value) -> Option<ModelFailure> {
    let error = value
        .get("error")
        .filter(|e| e.is_object())
        .unwrap_or(value);
    ["code", "type"]
        .into_iter()
        .filter_map(|field| error[field].as_str())
        .find_map(code_failure)
}

fn code_failure(code: &str) -> Option<ModelFailure> {
    Some(match code {
        "insufficient_quota"
        | "rate_limit_exceeded"
        | "rate_limit_error"
        | "billing_error"
        | "usage_limit_reached" => ModelFailure::Quota,
        "invalid_api_key" | "authentication_error" | "invalid_authentication" => {
            ModelFailure::WrongKey
        }
        "model_not_found" | "not_found_error" => ModelFailure::ModelNotFound,
        "permission_error" | "content_filter" | "content_policy_violation" => ModelFailure::Refused,
        "overloaded_error" | "api_error" | "server_error" => ModelFailure::ServiceError,
        _ => return None,
    })
}

/// Anthropic answers an empty credit balance or a reached spend limit with a
/// 400 `invalid_request_error`; only its message tells it apart.
fn anthropic_out_of_credit(value: &Value) -> bool {
    let error = &value["error"];
    let message = error["message"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    error["type"] == "invalid_request_error"
        && ["credit balance", "spend limit", "usage limit"]
            .iter()
            .any(|phrase| message.contains(phrase))
}

fn status_failure(status: u16, detail: &[u8], protocol: Protocol) -> ModelFailure {
    let value = serde_json::from_slice::<Value>(detail).ok();
    if protocol == Protocol::Anthropic
        && status == 400
        && value.as_ref().is_some_and(anthropic_out_of_credit)
    {
        return ModelFailure::Quota;
    }
    let coded = value.as_ref().and_then(error_code);
    let failure = coded.unwrap_or(match status {
        401 => ModelFailure::WrongKey,
        402 | 429 => ModelFailure::Quota,
        404 => ModelFailure::ModelNotFound,
        400 | 403 | 422 => ModelFailure::Refused,
        _ => ModelFailure::ServiceError,
    });
    if protocol == Protocol::Responses && failure == ModelFailure::WrongKey {
        ModelFailure::SignInExpired
    } else {
        failure
    }
}
