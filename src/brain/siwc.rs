mod callback;
mod identity;

use std::{
    io::{self, BufRead, BufReader},
    sync::{Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;

use super::{BrainError, CredentialStore, transport};

const ISSUER: &str = "https://auth.openai.com";
const AUTHORIZE: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const REVOKE: &str = "https://auth.openai.com/api/accounts/oauth/revoke";
const JWKS: &str = "https://auth.openai.com/.well-known/jwks.json";
const RESOURCE: &str = "https://api.openai.com/v1";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const API_SCOPE: &str = "resource.invoke";
const REGISTRATION_CLIENT: &str = "dynamic_agent_client";
const HOST_KEY: &str = "siwc/host";
const ACCOUNTS_KEY: &str = "siwc/accounts";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ChatGptAccount {
    client_id: String,
    subject: String,
    email: Option<String>,
}

impl ChatGptAccount {
    pub fn email(&self) -> Option<&str> {
        self.email.as_deref()
    }

    pub fn registration_id(&self) -> &str {
        &self.client_id
    }

    fn key(&self) -> String {
        let material = format!("{}\n{}", self.client_id, self.subject);
        let id = URL_SAFE_NO_PAD.encode(digest(&SHA256, material.as_bytes()));
        format!("siwc/account/{id}")
    }

    fn same_registration(&self, other: &Self) -> bool {
        self.client_id == other.client_id && self.subject == other.subject
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ChatGptModel {
    pub slug: String,
    pub display_name: String,
}

#[derive(Serialize, Deserialize)]
struct Session {
    id_token: String,
    access_token: String,
    refresh_token: String,
    scope: String,
    expires_at: u64,
}

#[derive(Deserialize)]
struct TokenResponse {
    id_token: Option<String>,
    access_token: String,
    refresh_token: Option<String>,
    token_type: String,
    scope: Option<String>,
    expires_in: u64,
}

impl TokenResponse {
    fn session(self, previous: Option<Session>) -> Result<Session, BrainError> {
        let (old_id, old_refresh, old_scope) = previous
            .map(|session| (session.id_token, session.refresh_token, session.scope))
            .unwrap_or_default();
        let scope = self.scope.unwrap_or(old_scope);
        if ![PLAN_SCOPE, API_SCOPE].into_iter().all(|required| {
            scope
                .split_ascii_whitespace()
                .any(|scope| scope == required)
        }) {
            return Err(BrainError::PlanPermissionRequired);
        }
        let refresh_token = self.refresh_token.unwrap_or(old_refresh);
        let expires_at = now()?
            .checked_add(self.expires_in)
            .ok_or(BrainError::InvalidResponse)?;
        if !self.token_type.eq_ignore_ascii_case("Bearer")
            || self.access_token.is_empty()
            || refresh_token.is_empty()
            || self.expires_in == 0
        {
            return Err(BrainError::InvalidResponse);
        }
        Ok(Session {
            // The retained ID token was verified during interactive sign-in.
            id_token: if old_id.is_empty() {
                self.id_token.ok_or(BrainError::SignInFailed)?
            } else {
                old_id
            },
            access_token: self.access_token,
            refresh_token,
            scope,
            expires_at,
        })
    }
}

pub struct ChatGptSignIn {
    credentials: CredentialStore,
    agent: ureq::Agent,
}

impl ChatGptSignIn {
    pub fn new(credentials: CredentialStore) -> Self {
        Self::with_agent(credentials, transport::agent())
    }

    pub(super) fn with_agent(credentials: CredentialStore, agent: ureq::Agent) -> Self {
        Self { credentials, agent }
    }

    pub fn accounts(&self) -> Result<Vec<ChatGptAccount>, BrainError> {
        Ok(self.read(ACCOUNTS_KEY)?.unwrap_or_default())
    }

    /// Call only after an explicit user request. The callback opens the supplied
    /// authorization URL in the system browser; it must not log or retain the URL.
    /// This can block for up to three minutes waiting for the loopback redirect.
    pub fn sign_in(
        &self,
        account: Option<&ChatGptAccount>,
        open_browser: impl FnOnce(&str) -> io::Result<()>,
    ) -> Result<ChatGptAccount, BrainError> {
        let _lock = lock_accounts()?;
        let mut accounts = self.accounts()?;
        if account.is_some_and(|selected| {
            !accounts
                .iter()
                .any(|saved| saved.same_registration(selected))
        }) {
            return Err(BrainError::SignInRequired);
        }
        let host: String = if let Some(host) = self.read(HOST_KEY)? {
            host
        } else {
            let host = random_id()?;
            self.write(HOST_KEY, &host)?;
            host
        };
        let prior: Option<Session> = account.map(|a| self.read(&a.key())).transpose()?.flatten();
        let state = random_secret()?;
        let verifier = random_secret()?;
        let challenge = URL_SAFE_NO_PAD.encode(digest(&SHA256, verifier.as_bytes()));
        let nonce = random_secret()?;
        let callback = callback::Listener::bind()?;
        let redirect = callback.redirect_uri()?;
        let client = account.map(|a| a.client_id.as_str());
        let mut params = vec![
            ("client_id", client.unwrap_or(REGISTRATION_CLIENT)),
            ("ext_agent_host_id", &host),
            ("response_type", "code"),
            ("redirect_uri", &redirect),
            ("scope", SCOPES),
            ("resource", RESOURCE),
            ("state", &state),
            ("nonce", &nonce),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ];
        if client.is_none() {
            params.push(("agent_name_hint", "Zipline"));
        }
        if let Some(prior) = &prior {
            params.push(("id_token_hint", &prior.id_token));
        }
        if let Some(email) = account.and_then(ChatGptAccount::email) {
            params.push(("login_hint", email));
        }
        open_browser(&format!("{AUTHORIZE}?{}", encoded(&params)))
            .map_err(|_| BrainError::SignInFailed)?;

        let (code, client_id) = callback.wait(&state, client)?;
        let result = self.token(&[
            ("grant_type", "authorization_code"),
            ("client_id", &client_id),
            ("code", &code),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
            ("resource", RESOURCE),
        ])?;
        let jwks = transport::json(transport::send(&self.agent, "GET", JWKS, &[], None)?)?;
        let session = result.session(None)?;
        let claims = identity::verify(&session.id_token, &jwks, &client_id, &nonce, now()?)?;
        let selected = ChatGptAccount {
            client_id,
            subject: claims.sub,
            email: claims.email,
        };
        if account.is_some_and(|prior| !prior.same_registration(&selected))
            || accounts.iter().any(|saved| {
                saved.client_id == selected.client_id && !saved.same_registration(&selected)
            })
        {
            return Err(BrainError::SignInFailed);
        }
        if let Some(saved) = accounts.iter_mut().find(|a| a.same_registration(&selected)) {
            *saved = selected.clone();
        } else {
            accounts.push(selected.clone());
        }
        self.write(ACCOUNTS_KEY, &accounts)?;
        self.write(&selected.key(), &session)?;
        Ok(selected)
    }

    /// Ends the local session even if OpenAI does not confirm remote revocation.
    /// Keep the registration so a later sign-in can reuse it.
    pub fn sign_out(&self, account: &ChatGptAccount) -> Result<(), BrainError> {
        let _lock = lock_accounts()?;
        let Some(session) = self.read::<Session>(&account.key())? else {
            return Ok(());
        };
        let params = [
            ("client_id", account.client_id.as_str()),
            ("token", session.refresh_token.as_str()),
            ("token_type_hint", "refresh_token"),
        ];
        let mut result = self.form(REVOKE, &params);
        for delay in [200, 400] {
            if !matches!(
                result,
                Err(BrainError::Transport | BrainError::HttpStatus(500..=599))
            ) {
                break;
            }
            std::thread::sleep(Duration::from_millis(delay));
            result = self.form(REVOKE, &params);
        }
        self.write(&account.key(), &Option::<Session>::None)?;
        result
            .map(|_| ())
            .map_err(|_| BrainError::RevocationUnconfirmed)
    }

    pub fn list_models(&self, account: &ChatGptAccount) -> Result<Vec<ChatGptModel>, BrainError> {
        let token = self.access_token(account)?;
        let body = transport::send(
            &self.agent,
            "GET",
            &format!("{RESOURCE}/models"),
            &[("authorization", &format!("Bearer {token}"))],
            None,
        )?;
        models(transport::json(body)?)
    }

    pub(super) fn access_token(&self, account: &ChatGptAccount) -> Result<String, BrainError> {
        let _lock = lock_accounts()?;
        let key = account.key();
        let session: Session = self.read(&key)?.ok_or(BrainError::SignInRequired)?;
        if now()?.saturating_add(60) < session.expires_at {
            return Ok(session.access_token);
        }
        let result = self.token(&[
            ("grant_type", "refresh_token"),
            ("client_id", &account.client_id),
            ("refresh_token", &session.refresh_token),
            ("resource", RESOURCE),
        ]);
        let result = match result {
            Err(BrainError::HttpStatus(400 | 401 | 403)) => {
                self.write(&key, &Option::<Session>::None)?;
                return Err(BrainError::SignInRequired);
            }
            result => result?,
        };
        let refreshed = match result.session(Some(session)) {
            Err(BrainError::PlanPermissionRequired) => {
                self.write(&key, &Option::<Session>::None)?;
                return Err(BrainError::PlanPermissionRequired);
            }
            result => result?,
        };
        self.write(&key, &refreshed)?;
        Ok(refreshed.access_token)
    }

    fn form(&self, url: &str, params: &[(&str, &str)]) -> Result<ureq::Body, BrainError> {
        transport::send(
            &self.agent,
            "POST",
            url,
            &[],
            Some(("application/x-www-form-urlencoded", &encoded(params))),
        )
    }

    fn token(&self, params: &[(&str, &str)]) -> Result<TokenResponse, BrainError> {
        serde_json::from_value(transport::json(self.form(TOKEN, params)?)?)
            .map_err(|_| BrainError::InvalidResponse)
    }

    fn read<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, BrainError> {
        self.credentials
            .get(key)?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| BrainError::CredentialStore))
            .transpose()
            .map(Option::flatten)
    }

    fn write<T: Serialize>(&self, key: &str, value: &T) -> Result<(), BrainError> {
        let bytes = serde_json::to_vec(value).map_err(|_| BrainError::CredentialStore)?;
        self.credentials.put(key, &bytes)
    }
}

fn encoded(params: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params)
        .finish()
}

fn models(value: serde_json::Value) -> Result<Vec<ChatGptModel>, BrainError> {
    let models = value["models"]
        .as_array()
        .ok_or(BrainError::InvalidResponse)?;
    models
        .iter()
        .filter(|model| model["visibility"] == "list")
        .map(|model| serde_json::from_value(model.clone()).map_err(|_| BrainError::InvalidResponse))
        .collect()
}

fn inference_request(model: &str, prompt: &str) -> serde_json::Value {
    json!({
        "model": model,
        "input": [{ "role": "user", "content": prompt }],
        "store": false, "stream": true,
    })
}

pub(super) fn infer(
    agent: &ureq::Agent,
    token: &str,
    model: &str,
    prompt: &str,
) -> Result<String, BrainError> {
    let request = inference_request(model, prompt);
    let mut body = transport::send(
        agent,
        "POST",
        &format!("{RESOURCE}/responses"),
        &[
            ("authorization", &format!("Bearer {token}")),
            ("accept", "text/event-stream"),
        ],
        Some(("application/json", &request.to_string())),
    )?;
    stream(BufReader::new(
        body.with_config().limit(256 * 1024).reader(),
    ))
}

fn stream(reader: impl BufRead) -> Result<String, BrainError> {
    let mut text = String::new();
    let mut event = String::new();
    for line in reader.lines() {
        let line = line.map_err(|_| BrainError::InvalidResponse)?;
        if let Some(data) = line.strip_prefix("data:") {
            event.push_str(data.strip_prefix(' ').unwrap_or(data));
            event.push('\n');
        } else if line.is_empty() && !event.is_empty() {
            let value: serde_json::Value =
                serde_json::from_str(&event).map_err(|_| BrainError::InvalidResponse)?;
            event.clear();
            match value["type"].as_str() {
                Some("response.output_text.delta") => {
                    text.push_str(value["delta"].as_str().ok_or(BrainError::InvalidResponse)?);
                    if text.len() > 8192 {
                        return Err(BrainError::InvalidResponse);
                    }
                }
                Some("response.completed") => return Ok(text),
                Some(
                    "response.failed" | "response.incomplete" | "response.refusal.delta" | "error",
                ) => return Err(BrainError::InvalidResponse),
                _ => {}
            }
        }
    }
    Err(BrainError::InvalidResponse)
}

fn now() -> Result<u64, BrainError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|t| t.as_secs())
        .map_err(|_| BrainError::InvalidConfig)
}

fn random_secret() -> Result<String, BrainError> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| BrainError::SignInFailed)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(super) fn random_id() -> Result<String, BrainError> {
    let mut bytes = [0; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| BrainError::SignInFailed)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = bytes;
    Ok(format!(
        "urn:uuid:{a:02x}{b:02x}{c:02x}{d:02x}-{e:02x}{f:02x}-{g:02x}{h:02x}-{i:02x}{j:02x}-{k:02x}{l:02x}{m:02x}{n:02x}{o:02x}{p:02x}"
    ))
}

struct AccountsLock {
    _process: MutexGuard<'static, ()>,
    #[cfg(windows)]
    _file: std::fs::File,
}

fn lock_accounts() -> Result<AccountsLock, BrainError> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _process = LOCK.try_lock().map_err(|_| BrainError::CredentialStore)?;
    #[cfg(windows)]
    {
        let dir = std::env::var_os("LOCALAPPDATA").ok_or(BrainError::CredentialStore)?;
        let dir = std::path::Path::new(&dir).join("Zipline");
        std::fs::create_dir_all(&dir).map_err(|_| BrainError::CredentialStore)?;
        let _file = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("brain-oauth.lock"))
            .map_err(|_| BrainError::CredentialStore)?;
        _file.try_lock().map_err(|_| BrainError::CredentialStore)?;
        Ok(AccountsLock { _process, _file })
    }
    #[cfg(not(windows))]
    Ok(AccountsLock { _process })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chatgpt_plan_request_only_uses_supported_fields() {
        assert_eq!(
            inference_request("test-model", "prompt"),
            json!({
                "model": "test-model",
                "input": [{ "role": "user", "content": "prompt" }],
                "store": false, "stream": true,
            })
        );
    }

    #[test]
    fn catalog_keeps_only_listed_models_in_provider_order() {
        let catalog = json!({"models":[
            {"visibility":"list","slug":"one","display_name":"One"},
            {"visibility":"hidden","slug":"hidden","display_name":"Hidden"},
            {"visibility":"list","slug":"two","display_name":"Two"}
        ]});
        let models = models(catalog).unwrap();
        assert_eq!(
            models.iter().map(|m| m.slug.as_str()).collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert_eq!(models[0].display_name, "One");
    }

    #[test]
    fn streams_require_successful_completion() {
        let delta = "event: response.output_text.delta\r\ndata: {\"type\": \"response.output_text.delta\", \"delta\": \"result\"}\r\n\r\n";
        let completed = "data: {\"type\": \"response.completed\"}\n\n";
        let failed = "data: {\"type\": \"response.failed\"}\n\n";
        assert_eq!(
            stream(format!("{delta}{completed}").as_bytes()).as_deref(),
            Ok("result")
        );
        assert_eq!(stream(delta.as_bytes()), Err(BrainError::InvalidResponse));
        assert_eq!(
            stream(format!("{delta}{failed}{completed}").as_bytes()),
            Err(BrainError::InvalidResponse)
        );
    }

    #[test]
    fn session_requires_plan_scope_and_retains_verified_identity_across_refresh() {
        let response = |scope: Option<&str>| TokenResponse {
            id_token: Some("verified-id".into()),
            access_token: "access".into(),
            refresh_token: Some("original-refresh".into()),
            token_type: "Bearer".into(),
            scope: scope.map(str::to_owned),
            expires_in: 3600,
        };
        assert!(matches!(
            response(Some("resource.invoke")).session(None),
            Err(BrainError::PlanPermissionRequired)
        ));
        let original = response(Some(SCOPES)).session(None).unwrap();
        let refreshed = TokenResponse {
            id_token: Some("unverified-id".into()),
            access_token: "new-access".into(),
            refresh_token: Some("rotated".into()),
            ..response(None)
        }
        .session(Some(original))
        .unwrap();
        assert_eq!(refreshed.id_token, "verified-id");
        assert_eq!(refreshed.refresh_token, "rotated");
        assert_eq!(refreshed.access_token, "new-access");
        assert_eq!(refreshed.scope, SCOPES);
    }
}
