//! The requests to an identity provider.

use std::time::Duration;

use reqwest::{redirect::Policy, Client, Response};
use serde::{de::DeserializeOwned, Deserialize};
use url::Url;

use super::{
    tokens::{TokenReply, Tokens},
    OidcError, Result,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Tokens only travel over HTTPS, except to a provider on this machine.
pub(super) fn check_url(url: &str, name: &str) -> Result<()> {
    let invalid = |reason: String| OidcError::new(format!("{reason} (validating: {name})"));
    let parsed = Url::parse(url).map_err(|_| invalid("Invalid URL".to_owned()))?;
    let local = match parsed.host() {
        Some(url::Host::Domain(name)) => name == "localhost",
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    };
    match parsed.scheme() {
        "https" => Ok(()),
        "http" if local => Ok(()),
        "http" => Err(invalid(format!("Need to specify https: when accessing non-local URL '{url}'"))),
        scheme => Err(invalid(format!("Unknown protocol '{scheme}:' '{url}'"))),
    }
}

/// An error with everything that caused it.
fn describe(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text = format!("{text}: {cause_text}");
        }
        source = cause.source();
    }
    text
}

pub(super) struct Http(Client);

impl Http {
    pub(super) fn new(tls: &crate::tls::Settings) -> std::result::Result<Self, String> {
        let client = Client::builder()
            .use_preconfigured_tls(crate::tls::web_config(tls)?)
            .redirect(Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .user_agent(concat!("mongo-sh/", env!("CARGO_PKG_VERSION")))
            .build();
        client.map(Self).map_err(|error| describe(&error))
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct Metadata {
    pub issuer: String,
    pub authorization_endpoint: Option<String>,
    pub token_endpoint: Option<String>,
    pub device_authorization_endpoint: Option<String>,
    pub scopes_supported: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub(super) struct DeviceAuthorization {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval: Option<u64>,
}

/// The reply to a request that a provider refuses.
#[derive(Debug, Default, Deserialize)]
struct Refusal {
    error: Option<String>,
    error_description: Option<String>,
}

/// Why a provider gave no tokens.
pub(super) struct TokenFailure {
    /// The OAuth error code.
    pub code: Option<String>,
    message: String,
}

impl From<OidcError> for TokenFailure {
    fn from(error: OidcError) -> Self {
        Self { code: None, message: error.message }
    }
}

impl From<TokenFailure> for OidcError {
    fn from(failure: TokenFailure) -> Self {
        Self::new(failure.message)
    }
}

async fn read<T: DeserializeOwned>(response: Response) -> std::result::Result<T, TokenFailure> {
    let status = response.status();
    if status.is_success() {
        let reply = response.json().await;
        return reply.map_err(|error| OidcError::new(format!("Invalid response: {}", describe(&error))).into());
    }
    let refusal: Refusal = response.json().await.unwrap_or_default();
    let details: Vec<_> = [&refusal.error, &refusal.error_description].into_iter().flatten().cloned().collect();
    let message = format!(
        "caused by HTTP response {} ({}): {}",
        status.as_u16(),
        status.canonical_reason().unwrap_or_default(),
        details.join(", "),
    );
    Err(TokenFailure { code: refusal.error, message })
}

/// An identity provider, as its own metadata describes it.
pub(super) struct Provider {
    pub client_id: String,
    pub metadata: Metadata,
}

impl Provider {
    pub(super) async fn discover(http: &Http, issuer: &str, client_id: &str) -> Result<Self> {
        let failed = |reason: String| {
            let issuer = mongodb::bson::Bson::from(issuer).into_relaxed_extjson();
            OidcError::new(format!("Unable to fetch issuer metadata for {issuer}: {reason}"))
        };
        let url = format!("{}/.well-known/openid-configuration", issuer.trim_end_matches('/'));
        let response = http.0.get(url).send().await.map_err(|error| failed(describe(&error)))?;
        let metadata: Metadata = read(response).await.map_err(|failure| failed(failure.message))?;
        if metadata.issuer.trim_end_matches('/') != issuer.trim_end_matches('/') {
            return Err(failed(format!("the metadata belongs to another issuer, '{}'", metadata.issuer)));
        }
        for (url, name) in [
            (&metadata.authorization_endpoint, "authorization_endpoint"),
            (&metadata.device_authorization_endpoint, "device_authorization_endpoint"),
            (&metadata.token_endpoint, "token_endpoint"),
        ] {
            if let Some(url) = url {
                check_url(url, name)?;
            }
        }
        Ok(Self { client_id: client_id.to_owned(), metadata })
    }

    pub(super) fn endpoint<'a>(&self, url: Option<&'a String>, name: &str) -> Result<&'a str> {
        let missing = || OidcError::new(format!("The metadata of '{}' has no {name}", self.metadata.issuer));
        url.map(String::as_str).ok_or_else(missing)
    }

    /// The scopes to ask for: what the shell can use, and what the server wants.
    pub(super) fn scope(&self, requested: &[String]) -> String {
        let supported = |scope: &&str| {
            self.metadata.scopes_supported.as_ref().is_none_or(|list| list.iter().any(|name| name == scope))
        };
        let mut scopes: Vec<&str> = ["openid", "offline_access"].into_iter().filter(supported).collect();
        for scope in requested {
            if !scopes.contains(&scope.as_str()) {
                scopes.push(scope);
            }
        }
        scopes.join(" ")
    }

    async fn post<T: DeserializeOwned>(
        &self,
        http: &Http,
        url: &str,
        form: &[(&str, &str)],
    ) -> std::result::Result<T, TokenFailure> {
        let form: Vec<_> = form.iter().copied().chain([("client_id", self.client_id.as_str())]).collect();
        let response = http.0.post(url).form(&form).send().await;
        read(response.map_err(|error| OidcError::new(describe(&error)))?).await
    }

    pub(super) async fn authorize_device(&self, http: &Http, scopes: &[String]) -> Result<DeviceAuthorization> {
        let endpoint = self.metadata.device_authorization_endpoint.as_ref();
        let endpoint = self.endpoint(endpoint, "device_authorization_endpoint")?;
        Ok(self.post(http, endpoint, &[("scope", &self.scope(scopes))]).await?)
    }

    /// Exchange a grant for tokens. `nonce` is what the ID token must have, if the
    /// grant is one that a nonce belongs to.
    pub(super) async fn tokens(
        &self,
        http: &Http,
        grant: &[(&str, &str)],
        nonce: Option<Option<&str>>,
    ) -> std::result::Result<Tokens, TokenFailure> {
        let endpoint = self.endpoint(self.metadata.token_endpoint.as_ref(), "token_endpoint")?;
        let reply: TokenReply = self.post(http, endpoint, grant).await?;
        Ok(Tokens::new(reply, &self.metadata.issuer, &self.client_id, nonce)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_providers_can_use_http() {
        for url in ["https://example.com/", "http://localhost:1/x", "http://127.0.0.2/", "http://[::1]:3/"] {
            assert!(check_url(url, "issuer").is_ok(), "{url}");
        }
        for (url, message) in [
            (
                "http://example.com/",
                "Need to specify https: when accessing non-local URL 'http://example.com/' (validating: issuer)",
            ),
            ("ftp://localhost/", "Unknown protocol 'ftp:' 'ftp://localhost/' (validating: issuer)"),
            ("nothing", "Invalid URL (validating: issuer)"),
        ] {
            assert_eq!(check_url(url, "issuer").unwrap_err().message, message);
        }
    }

    #[test]
    fn asks_for_the_scopes_that_the_provider_knows() {
        let provider = |scopes: Option<&[&str]>| Provider {
            client_id: String::new(),
            metadata: Metadata {
                issuer: String::new(),
                authorization_endpoint: None,
                token_endpoint: None,
                device_authorization_endpoint: None,
                scopes_supported: scopes.map(|scopes| scopes.iter().map(|&scope| scope.to_owned()).collect()),
            },
        };
        let requested = ["openid".to_owned(), "groups".to_owned()];
        assert_eq!(provider(None).scope(&requested), "openid offline_access groups");
        assert_eq!(provider(Some(&["openid"])).scope(&[]), "openid");
        assert_eq!(provider(Some(&[])).scope(&requested), "openid groups");
    }
}
