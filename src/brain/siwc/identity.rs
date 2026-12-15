use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::Deserialize;
use serde_json::Value;

use super::{BrainError, ISSUER};

#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
pub(super) struct Claims {
    iss: String,
    aud: Audience,
    azp: Option<String>,
    exp: u64,
    nonce: String,
    pub(super) sub: String,
    pub(super) email: Option<String>,
}

impl Claims {
    fn validate(&self, client: &str, nonce: &str, now: u64) -> Result<(), BrainError> {
        let (audience_matches, multiple) = match &self.aud {
            Audience::One(aud) => (aud == client, false),
            Audience::Many(aud) => (aud.iter().any(|aud| aud == client), aud.len() > 1),
        };
        if self.iss != ISSUER
            || self.exp <= now
            || self.nonce != nonce
            || self.sub.is_empty()
            || !audience_matches
            || self.azp.as_deref().is_some_and(|azp| azp != client)
            || (multiple && self.azp.is_none())
        {
            return Err(BrainError::SignInFailed);
        }
        Ok(())
    }
}

pub(super) fn verify(
    token: &str,
    jwks: &Value,
    client: &str,
    nonce: &str,
    now: u64,
) -> Result<Claims, BrainError> {
    let invalid = BrainError::SignInFailed;
    let (signing_input, signature) = token.rsplit_once('.').ok_or(invalid)?;
    let (header, claims) = signing_input.split_once('.').ok_or(invalid)?;
    let header: Header = serde_json::from_slice(&decode(header)?).map_err(|_| invalid)?;
    if header.alg != "RS256" || header.kid.is_empty() {
        return Err(invalid);
    }
    let mut keys = jwks["keys"]
        .as_array()
        .ok_or(invalid)?
        .iter()
        .filter(|key| {
            key["kid"] == header.kid
                && key["kty"] == "RSA"
                && (key["alg"].is_null() || key["alg"] == "RS256")
                && (key["use"].is_null() || key["use"] == "sig")
        });
    let key = keys.next().ok_or(invalid)?;
    if keys.next().is_some() {
        return Err(invalid);
    }
    let public_key = RsaPublicKeyComponents {
        n: decode(key["n"].as_str().ok_or(invalid)?)?,
        e: decode(key["e"].as_str().ok_or(invalid)?)?,
    };
    public_key
        .verify(
            &RSA_PKCS1_2048_8192_SHA256,
            signing_input.as_bytes(),
            &decode(signature)?,
        )
        .map_err(|_| invalid)?;
    let claims: Claims = serde_json::from_slice(&decode(claims)?).map_err(|_| invalid)?;
    claims.validate(client, nonce, now)?;
    Ok(claims)
}

fn decode(value: &str) -> Result<Vec<u8>, BrainError> {
    URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| BrainError::SignInFailed)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn claims_must_bind_the_issuer_registration_nonce_and_expiry() {
        let mut claims: Claims = serde_json::from_value(json!({
            "iss": ISSUER, "aud": "issued-client", "exp": 100, "nonce": "fresh", "sub": "account",
        }))
        .unwrap();
        assert_eq!(claims.validate("issued-client", "fresh", 99), Ok(()));
        assert_eq!(
            claims.validate("another-client", "fresh", 99),
            Err(BrainError::SignInFailed)
        );
        assert_eq!(
            claims.validate("issued-client", "other", 99),
            Err(BrainError::SignInFailed)
        );
        assert_eq!(
            claims.validate("issued-client", "fresh", 100),
            Err(BrainError::SignInFailed)
        );
        claims.iss = "https://example.com".into();
        assert_eq!(
            claims.validate("issued-client", "fresh", 99),
            Err(BrainError::SignInFailed)
        );
    }

    #[test]
    fn unsigned_or_forged_identity_is_not_accepted() {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","kid":"k"}"#);
        let claims = URL_SAFE_NO_PAD.encode(
            r#"{"iss":"https://auth.openai.com","aud":"client","exp":200,"nonce":"n","sub":"s"}"#,
        );
        assert!(
            verify(
                &format!("{header}.{claims}."),
                &json!({"keys":[]}),
                "client",
                "n",
                100
            )
            .is_err()
        );
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","kid":"k"}"#);
        let jwks = json!({ "keys": [{ "kid": "k", "kty": "RSA", "n": URL_SAFE_NO_PAD.encode([0xff; 256]), "e": "AQAB" }] });
        assert!(verify(&format!("{header}.{claims}.AA"), &jwks, "client", "n", 100).is_err());
    }
}
