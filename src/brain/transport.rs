use std::{sync::Arc, time::Duration};

use serde_json::Value;
use ureq::Agent;

use super::BrainError;

pub(super) fn agent() -> Agent {
    // Reuse the ring backend used for ID-token verification; it does not offer PQ key exchange.
    #[allow(deprecated)]
    let crypto = rustls::crypto::ring::default_provider();
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(crypto))
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .into()
}

pub(super) fn send(
    agent: &Agent,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    content: Option<(&str, &str)>,
) -> Result<ureq::Body, BrainError> {
    let mut builder = ureq::http::Request::builder().method(method).uri(url);
    for &(name, value) in headers {
        builder = builder.header(name, value);
    }
    let body = if let Some((content_type, body)) = content {
        builder = builder.header("content-type", content_type);
        body
    } else {
        ""
    };
    let request = builder.body(body).map_err(|_| BrainError::InvalidConfig)?;
    let response = agent.run(request).map_err(|err| match err {
        ureq::Error::StatusCode(status) => BrainError::HttpStatus(status),
        _ => BrainError::Transport,
    })?;
    if !response.status().is_success() {
        return Err(BrainError::HttpStatus(response.status().as_u16()));
    }
    Ok(response.into_body())
}

pub(super) fn json(mut body: ureq::Body) -> Result<Value, BrainError> {
    let bytes = body
        .with_config()
        .limit(256 * 1024)
        .read_to_vec()
        .map_err(|_| BrainError::InvalidResponse)?;
    serde_json::from_slice(&bytes).map_err(|_| BrainError::InvalidResponse)
}
