//! Sign in with OpenCode. OpenCode documents no sign-in flow that another app may
//! use, so signing in means pasting an API key made in the OpenCode Console. Howl
//! checks the key with one call to the Console's model list and saves it only when
//! OpenCode accepts it. The list it returns is the choice of models.

use std::time::Duration;

use serde_json::Value;
use ureq::Agent;

use super::{
    CredentialStore, KeyProvider, ModelFailure, OPENCODE_BASE_URL, USER_AGENT, agent_with_timeout,
    checked_key, connection_failure, save_api_key, validate_model,
};

/// Where the user makes a key: the Console, then API keys in the account menu.
pub const OPENCODE_KEYS_URL: &str = "https://opencode.ai/console";
const MODELS_URL: &str = "https://opencode.ai/console/api/v1/models";
const MAX_LIST_BYTES: u64 = 4 * 1024 * 1024;
/// Long enough for a slow connection, short enough that the box never looks hung.
pub(super) const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// One model the signed-in workspace can use from another app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenCodeModel {
    /// The id sent as the request's model, and what the model list shows.
    pub id: String,
    /// A model of the OpenCode Go subscription rather than pay-as-you-go credit.
    pub go: bool,
}

/// Why signing in to OpenCode failed, with the words the Models window shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInFailure {
    /// The key is malformed, or OpenCode refused it (401 or 403).
    WrongKey,
    /// OpenCode could not be reached, or did not answer within ten seconds.
    Unreachable,
    /// OpenCode answered with a problem of its own, such as a used-up quota.
    Service,
    /// OpenCode's answer could not be read.
    BadReply,
    /// The key could not be saved in Windows Credential Manager.
    Storage,
}

impl SignInFailure {
    pub fn message(self) -> &'static str {
        match self {
            Self::WrongKey => "That key didn't work. Check it in your OpenCode Console.",
            Self::Unreachable => "Couldn't reach OpenCode. Check your connection.",
            Self::Service => "OpenCode had a problem. Try again later.",
            Self::BadReply => "OpenCode sent an answer Howl could not read. Try again.",
            Self::Storage => ModelFailure::CredentialStore.message(),
        }
    }
}

/// Call only after the user pressed Sign in with OpenCode. Sends the key, and
/// nothing else, to OpenCode's model list, with ten seconds to answer. On success
/// the key is saved in Windows Credential Manager and the workspace's chat models
/// are returned, Go models first; on failure nothing is saved.
pub fn sign_in_opencode(
    credentials: &CredentialStore,
    key: &str,
) -> Result<Vec<OpenCodeModel>, SignInFailure> {
    sign_in_at(
        &agent_with_timeout(CHECK_TIMEOUT),
        MODELS_URL,
        credentials,
        key,
    )
}

pub(super) fn sign_in_at(
    agent: &Agent,
    url: &str,
    credentials: &CredentialStore,
    key: &str,
) -> Result<Vec<OpenCodeModel>, SignInFailure> {
    let key = checked_key(key).map_err(|_| SignInFailure::WrongKey)?;
    let models = list(agent, url, key)?;
    save_api_key(credentials, KeyProvider::OpenCode, OPENCODE_BASE_URL, key)
        .map_err(|_| SignInFailure::Storage)?;
    Ok(models)
}

/// The chat completions base for a model of Go or of pay-as-you-go credit.
pub(super) fn chat_base(go: bool) -> String {
    let plan = if go { "/go" } else { "" };
    format!("{OPENCODE_BASE_URL}{plan}/openai/v1")
}

fn list(agent: &Agent, url: &str, key: &str) -> Result<Vec<OpenCodeModel>, SignInFailure> {
    let request = ureq::http::Request::get(url)
        .header("accept", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .header("user-agent", USER_AGENT)
        .body("")
        .map_err(|_| SignInFailure::Service)?;
    let response = agent
        .run(request)
        .map_err(|error| match connection_failure(&error, false) {
            ModelFailure::BadReply => SignInFailure::BadReply,
            ModelFailure::InvalidSettings => SignInFailure::Service,
            _ => SignInFailure::Unreachable,
        })?;
    match response.status().as_u16() {
        200..=299 => {}
        401 | 403 => return Err(SignInFailure::WrongKey),
        _ => return Err(SignInFailure::Service),
    }
    let bytes = response
        .into_body()
        .into_with_config()
        .limit(MAX_LIST_BYTES)
        .read_to_vec()
        .map_err(|error| match error {
            // A timeout or a reset after the headers is still not an answer.
            ureq::Error::Timeout(_) | ureq::Error::Io(_) => SignInFailure::Unreachable,
            _ => SignInFailure::BadReply,
        })?;
    let list: Value = serde_json::from_slice(&bytes).map_err(|_| SignInFailure::BadReply)?;
    Ok(chat_models(&list))
}

/// Every usable chat model of the Go and pay-as-you-go providers, Go first.
/// Connected providers (`console-*`) are left out: each has its own base URL and
/// key, so it cannot be used through the OpenCode inference address. Free-tier
/// models are left out of the pay-as-you-go provider because OpenCode serves them
/// only to its own app and refuses other clients (its docs, research.md). Entries
/// OpenCode marks as something other than chat, and ids that cannot be a model
/// name, are left out too.
fn chat_models(list: &Value) -> Vec<OpenCodeModel> {
    [("opencode-go", true), ("opencode", false)]
        .into_iter()
        .flat_map(|(provider, go)| {
            list[provider]["models"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(move |(id, model)| {
                    let price = |side: &str| model["cost"]["text"][side]["price"].as_f64();
                    let free = !go && price("input") == Some(0.0) && price("output") == Some(0.0);
                    (model["type"] == "chat" && !free && validate_model(id).is_ok())
                        .then_some(OpenCodeModel { id: id.clone(), go })
                })
        })
        .collect()
}
