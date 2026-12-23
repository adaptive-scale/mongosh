//! The tokens of an identity, and the checks on them.

use std::{
    sync::LazyLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use mongodb::bson::{Bson, DateTime, Document};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{OidcError, Result};

/// How far the clock of the provider can be behind.
const CLOCK_TOLERANCE: f64 = 30.0;

#[derive(Deserialize)]
pub(super) struct TokenReply {
    access_token: String,
    token_type: String,
    expires_in: Option<Bson>,
    refresh_token: Option<String>,
    id_token: Option<String>,
}

pub(super) struct Tokens {
    pub access_token: String,
    pub id_token: Option<String>,
    pub refresh_token: Option<String>,
    pub token_type: String,
    /// In seconds since 1970, as are the claims about time.
    expires_at: Option<f64>,
    id_token_expires_at: Option<f64>,
    pub subject: Option<Subject>,
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn number(value: Option<&Bson>) -> Option<f64> {
    match value? {
        Bson::Int32(number) => Some(f64::from(*number)),
        #[expect(clippy::cast_precision_loss, reason = "times are far below the limit of exact integers")]
        Bson::Int64(number) => Some(*number as f64),
        Bson::Double(number) => Some(*number),
        // Some providers send `expires_in` as text.
        Bson::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn hex_digest(parts: &[&[u8]]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update(part.len().to_le_bytes());
        digest.update(part);
    }
    hex::encode(digest.finalize())
}

/// The parts of a JSON Web Token: header, claims and signature.
pub(super) fn decode_jwt(token: &str) -> Option<(Document, Document, &str)> {
    let parts: Vec<&str> = token.split('.').collect();
    let [header, claims, signature] = parts[..] else { return None };
    let json = |part: &str| serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).ok()?).ok();
    URL_SAFE_NO_PAD.decode(signature).ok()?;
    Some((json(header)?, json(claims)?, signature))
}

/// Who an ID token belongs to. Empty if the provider sent none.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Subject {
    audiences: Vec<String>,
    name: Option<String>,
}

impl Subject {
    fn from_claims(claims: &Document) -> Self {
        let mut audiences: Vec<String> = match claims.get("aud") {
            Some(Bson::String(audience)) => vec![audience.clone()],
            Some(Bson::Array(list)) => list.iter().filter_map(Bson::as_str).map(str::to_owned).collect(),
            _ => Vec::new(),
        };
        audiences.sort();
        Self { audiences, name: claims.get_str("sub").ok().map(str::to_owned) }
    }

    /// A session continues with the user and application that it started with.
    pub(super) fn check(&self, other: Option<&Self>) -> Result<()> {
        let text = |value: Bson| value.into_relaxed_extjson().to_string();
        match (self.name.is_some(), other) {
            (true, None) => Err(OidcError::new("ID token expected, but not found.")),
            (false, Some(_)) => Err(OidcError::new("Unexpected ID token received.")),
            (_, Some(other)) => {
                for (claim, known, new) in [
                    ("aud", text(self.audiences.clone().into()), text(other.audiences.clone().into())),
                    ("sub", text(self.name.clone().into()), text(other.name.clone().into())),
                ] {
                    if known != new {
                        let message = format!("Unexpected '{claim}' field in id token: Expected {known}, saw {new}");
                        return Err(OidcError::new(message));
                    }
                }
                Ok(())
            }
            (false, None) => Ok(()),
        }
    }
}

/// The checks of OpenID Connect Core, section 3.1.3.7. The token came straight
/// from the provider over TLS, so its signature needs no check.
fn check_claims(claims: &Document, issuer: &str, client_id: &str, nonce: Option<Option<&str>>) -> Result<()> {
    let invalid = |claim: &str| Err(OidcError::new(format!("unexpected ID Token \"{claim}\" claim value")));
    if claims.get_str("iss").ok() != Some(issuer) {
        return invalid("iss");
    }
    let subject = Subject::from_claims(claims);
    if !subject.audiences.iter().any(|audience| audience == client_id) {
        return invalid("aud");
    }
    if subject.audiences.len() > 1 && claims.get_str("azp").ok() != Some(client_id) {
        return invalid("azp");
    }
    if subject.name.is_none() {
        return invalid("sub");
    }
    if number(claims.get("exp")).is_none_or(|expiry| expiry <= now() - CLOCK_TOLERANCE) {
        return invalid("exp");
    }
    if nonce.is_some_and(|expected| claims.get_str("nonce").ok() != expected) {
        return invalid("nonce");
    }
    Ok(())
}

impl Tokens {
    pub(super) fn new(reply: TokenReply, issuer: &str, client_id: &str, nonce: Option<Option<&str>>) -> Result<Self> {
        let (mut subject, mut id_token_expires_at) = (None, None);
        if let Some(token) = &reply.id_token {
            let (_, claims, _) = decode_jwt(token).ok_or_else(|| OidcError::new("Invalid ID token"))?;
            check_claims(&claims, issuer, client_id, nonce)?;
            subject = Some(Subject::from_claims(&claims));
            id_token_expires_at = number(claims.get("exp"));
        }
        Ok(Self {
            expires_at: number(reply.expires_in.as_ref()).map(|seconds| now() + seconds),
            access_token: reply.access_token,
            id_token: reply.id_token,
            refresh_token: reply.refresh_token,
            token_type: reply.token_type.to_lowercase(),
            id_token_expires_at,
            subject,
        })
    }

    /// How long the token that the server gets is still valid, or zero if that is unknown.
    pub(super) fn validity(&self, id_token: bool) -> Duration {
        let expiry = if id_token { self.id_token_expires_at.or(self.expires_at) } else { self.expires_at };
        expiry.and_then(|expiry| Duration::try_from_secs_f64(expiry - now()).ok()).unwrap_or_default()
    }

    /// Identifies the tokens without revealing them.
    pub(super) fn id(&self) -> String {
        let bytes = |token: &Option<String>| token.as_deref().unwrap_or_default().to_owned();
        let (id_token, refresh_token) = (bytes(&self.id_token), bytes(&self.refresh_token));
        hex_digest(&[self.access_token.as_bytes(), id_token.as_bytes(), refresh_token.as_bytes()])
    }

    /// Tells refresh tokens apart in the log, only within this session.
    pub(super) fn refresh_token_label(&self) -> Option<String> {
        static SALT: LazyLock<String> = LazyLock::new(super::secret);
        let token = self.refresh_token.as_ref()?;
        Some(format!("debugid:{}", hex_digest(&[SALT.as_bytes(), token.as_bytes()])))
    }

    pub(super) fn expires_at_text(&self) -> Option<String> {
        #[expect(clippy::cast_possible_truncation, reason = "the time in milliseconds fits")]
        self.expires_at.map(|expiry| crate::session_log::timestamp(DateTime::from_millis(expiry as i64 * 1000)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::doc;

    #[expect(clippy::cast_possible_truncation, reason = "the time fits")]
    fn claims() -> Document {
        doc! { "iss": "https://idp", "aud": "shell", "sub": "me", "exp": now() as i64 + 60, "nonce": "n" }
    }

    fn check(claims: &Document, nonce: Option<Option<&str>>) -> std::result::Result<(), String> {
        check_claims(claims, "https://idp", "shell", nonce).map_err(|error| error.message)
    }

    #[test]
    fn accepts_only_its_own_id_tokens() {
        assert_eq!(check(&claims(), Some(Some("n"))), Ok(()));
        // A nonce belongs to the flow with the browser only.
        assert_eq!(check(&claims(), None), Ok(()));
        for (claim, value) in [
            ("iss", Bson::from("https://other")),
            ("aud", "other".into()),
            ("exp", 1.into()),
            ("sub", Bson::Null),
            ("nonce", "other".into()),
        ] {
            let mut changed = claims();
            changed.insert(claim, value);
            let message = format!("unexpected ID Token \"{claim}\" claim value");
            assert_eq!(check(&changed, Some(Some("n"))), Err(message));
        }
        assert!(check(&claims(), Some(None)).is_err(), "a nonce that was not sent");
        let mut shared = claims();
        shared.insert("aud", vec!["shell", "other"]);
        assert!(check(&shared, None).is_err(), "issued to another application");
        shared.insert("azp", "shell");
        assert_eq!(check(&shared, None), Ok(()));
    }

    #[test]
    fn a_session_keeps_its_user() {
        let me = Subject::from_claims(&claims());
        let mut other = claims();
        other.insert("sub", "you");
        assert!(me.check(Some(&me)).is_ok());
        assert_eq!(
            me.check(Some(&Subject::from_claims(&other))).unwrap_err().message,
            "Unexpected 'sub' field in id token: Expected \"me\", saw \"you\""
        );
        assert!(me.check(None).is_err());
        assert!(Subject::default().check(None).is_ok());
        assert!(Subject::default().check(Some(&me)).is_err());
    }
}
