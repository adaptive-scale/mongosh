//! `--oidcDumpTokens`: print the tokens to find problems with a provider.

use mongodb::{
    bson::{doc, Bson},
    options::oidc::IdpServerInfo,
};

use super::tokens::{decode_jwt, Tokens};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dump {
    Redacted,
    IncludeSecrets,
}

impl Dump {
    /// A token that this shows without its signature is of no use to others.
    fn token(self, token: &str) -> Bson {
        match (self, decode_jwt(token)) {
            (Self::IncludeSecrets, Some((header, payload, signature))) => {
                doc! { "header": header, "payload": payload, "signature": signature }.into()
            }
            (Self::IncludeSecrets, None) => token.into(),
            (Self::Redacted, Some((header, payload, _))) => doc! { "header": header, "payload": payload }.into(),
            (Self::Redacted, None) => "<non-JWT token>".into(),
        }
    }

    pub(super) fn print(self, server: &IdpServerInfo, tokens: &Tokens, id_token_as_access_token: bool) {
        let mut info = doc! { "issuer": &server.issuer, "clientId": server.client_id.as_deref() };
        if let Some(scopes) = &server.request_scopes {
            info.insert("requestScopes", scopes.clone());
        }
        let optional = |token: &Option<String>| token.as_deref().map(|token| self.token(token));
        let mut shown = doc! { "accessToken": self.token(&tokens.access_token) };
        if self == Self::IncludeSecrets {
            shown.extend(optional(&tokens.refresh_token).map(|token| ("refreshToken".to_owned(), token)));
        }
        shown.extend(optional(&tokens.id_token).map(|token| ("idToken".to_owned(), token)));
        let dump = doc! {
            "lastServerIdPInfo": info,
            "tokenType": &tokens.token_type,
            "refreshToken": tokens.refresh_token_label(),
            "expiresAt": tokens.expires_at_text(),
            "passIdTokenAsAccessToken": id_token_as_access_token,
            "tokens": shown,
        };
        let text = format!("{:#}", Bson::from(dump).into_relaxed_extjson());
        let text = format!("\n----- BEGIN OIDC TOKEN DUMP -----\n{text}\n----- END OIDC TOKEN DUMP -----\n");
        crate::process::write_text(&text, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacted_tokens_have_no_signature() {
        // {"alg":"none"}, {"sub":"me"}
        let token = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJtZSJ9.c2VjcmV0";
        let shown = doc! { "header": { "alg": "none" }, "payload": { "sub": "me" } };
        assert_eq!(Dump::Redacted.token(token), shown.into());
        assert_eq!(Dump::Redacted.token("opaque"), "<non-JWT token>".into());
        assert_eq!(Dump::IncludeSecrets.token("opaque"), "opaque".into());
        assert_eq!(Dump::IncludeSecrets.token(token).as_document().unwrap().get_str("signature"), Ok("c2VjcmV0"));
    }
}
