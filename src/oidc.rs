//! Authentication with OpenID Connect, by a sign-in in the browser.
//!
//! The driver calls back for a token when a server asks for one. The tokens stay
//! in memory for the other connections of the session, and are refreshed when the
//! provider allows it.

use std::{sync::Arc, time::Duration};

use futures_util::FutureExt;
use mongodb::{
    bson::{doc, Document},
    error::Error as MongoError,
    options::{
        oidc::{Callback, CallbackContext, IdpServerInfo, IdpServerResponse},
        AuthMechanism, Credential,
    },
};
use tokio::{sync::Mutex, time::Instant};

use crate::session_log::OidcEvent;

mod browser;
mod dump;
mod flows;
mod provider;
mod redirect;
mod tokens;

pub(crate) use browser::Browser;
pub(crate) use dump::Dump;
use provider::Provider;
use tokens::{Subject, Tokens};

/// Get other tokens than those with less time left.
const COMFORTABLE_VALIDITY: Duration = Duration::from_secs(5 * 60);
/// Tokens with less time left are only used when they cannot be refreshed.
const MINIMUM_VALIDITY: Duration = Duration::from_secs(10);

/// The options and settings for signing in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {
    /// The flows that this can use. The default is only the one with the browser.
    pub flows: Option<Vec<String>>,
    pub redirect_uri: Option<String>,
    pub browser: Option<Browser>,
    /// Trust the servers of the connection string with a token.
    pub trust_endpoint: bool,
    /// The servers that are trusted with a token, instead of the driver's list.
    pub trusted_endpoints: Option<Vec<String>>,
    pub id_token_as_access_token: bool,
    pub skip_nonce: bool,
    pub dump: Option<Dump>,
}

impl Options {
    fn allows(&self, flow: &str) -> bool {
        self.flows.as_ref().map_or(flow == flows::AUTH_CODE, |flows| flows.iter().any(|allowed| allowed == flow))
    }

    pub(crate) fn allows_device_flow(&self) -> bool {
        self.allows(flows::DEVICE_AUTH)
    }
}

/// Why signing in failed.
#[derive(Clone, Debug)]
pub(crate) struct OidcError {
    pub message: String,
    /// The browser never took over, so the flow without one can still work.
    allows_fallback: bool,
}

type Result<T> = std::result::Result<T, OidcError>;

impl OidcError {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), allows_fallback: false }
    }

    fn allowing_fallback(self) -> Self {
        Self { allows_fallback: true, ..self }
    }
}

impl std::fmt::Display for OidcError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for OidcError {}

/// Everything that a request for a token needs from its connection.
struct SignIn {
    options: Options,
    http: provider::Http,
    username: Option<String>,
}

/// What the tokens of an identity depend on.
#[derive(Clone, Debug, PartialEq)]
struct IdentityKey {
    issuer: String,
    client_id: String,
    scopes: Vec<String>,
    username: Option<String>,
}

struct Identity {
    key: IdentityKey,
    provider: Option<Arc<Provider>>,
    tokens: Option<Tokens>,
    /// Who signed in first. The session does not continue as somebody else.
    subject: Option<Subject>,
}

/// The identities of this session. The lock is held while the user signs in, so
/// that several connections do not each open the browser.
static IDENTITIES: Mutex<Vec<Identity>> = Mutex::const_new(Vec::new());

/// Have the driver ask the user to sign in, if the connection uses that.
pub(crate) fn prepare(
    credential: &mut Credential,
    options: Options,
    tls: &crate::tls::Settings,
) -> std::result::Result<(), String> {
    let is_workload = |properties: &Document| properties.contains_key("ENVIRONMENT");
    // The driver gets the tokens of a workload itself.
    if credential.mechanism != Some(AuthMechanism::MongoDbOidc)
        || credential.mechanism_properties.as_ref().is_some_and(is_workload)
    {
        return Ok(());
    }
    if let Some(hosts) = &options.trusted_endpoints {
        credential.mechanism_properties.get_or_insert_default().insert("ALLOWED_HOSTS", hosts.clone());
    }
    let http = provider::Http::new(tls)?;
    let sign_in = Arc::new(SignIn { options, http, username: credential.username.clone() });
    credential.oidc_callback = Callback::human(move |context| {
        let sign_in = sign_in.clone();
        async move {
            let token = tokio::select! {
                token = sign_in.token(context) => token,
                () = crate::runtime::interrupted() => Err(OidcError::new("The operation was aborted")),
            };
            token.map_err(MongoError::custom)
        }
        .boxed()
    });
    Ok(())
}

impl SignIn {
    async fn token(&self, context: CallbackContext) -> Result<IdpServerResponse> {
        let server = context.idp_info.ok_or_else(|| OidcError::new("No IdP information provided"))?;
        let deadline = context.timeout.map_or_else(|| Instant::now() + Duration::from_secs(300), Instant::from_std);
        let mut identities = IDENTITIES.lock().await;
        let identity = self.identity(&mut identities, &server)?;
        // The driver names the tokens that a server no longer accepts.
        let rejected =
            context.refresh_token.is_some() && context.refresh_token == identity.tokens.as_ref().map(Tokens::id);
        let attempt = tokio::time::timeout_at(deadline, self.renew(identity, rejected));
        let outcome = attempt.await.unwrap_or_else(|_| Err(OidcError::new("Timed out while waiting for the sign-in")));
        if let Err(error) = &outcome {
            OidcEvent::Failed.log(Some(doc! { "error": &error.message }));
        }
        outcome?;

        let tokens = identity.tokens.as_ref().ok_or_else(|| OidcError::new("Could not retrieve valid access token"))?;
        let token = if self.options.id_token_as_access_token {
            tokens.id_token.as_ref().ok_or_else(|| OidcError::new("Could not retrieve valid ID token"))?
        } else {
            &tokens.access_token
        };
        OidcEvent::Succeeded.log(Some(doc! {
            "tokenType": &tokens.token_type,
            "refreshToken": tokens.refresh_token_label(),
            "expiresAt": tokens.expires_at_text(),
            "passIdTokenAsAccessToken": self.options.id_token_as_access_token,
        }));
        if let Some(dump) = self.options.dump {
            dump.print(&server, tokens, self.options.id_token_as_access_token);
        }
        Ok(IdpServerResponse::builder().access_token(token.clone()).refresh_token(tokens.id()).build())
    }

    fn identity<'a>(&self, identities: &'a mut Vec<Identity>, server: &IdpServerInfo) -> Result<&'a mut Identity> {
        if server.issuer.is_empty() {
            return Err(OidcError::new("'issuer' is missing"));
        }
        provider::check_url(&server.issuer, "issuer")?;
        let client_id = server.client_id.clone().filter(|id| !id.is_empty());
        let key = IdentityKey {
            issuer: server.issuer.clone(),
            client_id: client_id.ok_or_else(|| OidcError::new("No clientId passed in server OIDC metadata object"))?,
            scopes: server.request_scopes.clone().unwrap_or_default(),
            username: self.username.clone(),
        };
        let index = identities.iter().position(|identity| identity.key == key).unwrap_or_else(|| {
            identities.push(Identity { key, provider: None, tokens: None, subject: None });
            identities.len() - 1
        });
        Ok(&mut identities[index])
    }

    /// Make sure that the identity has tokens that a server can accept.
    async fn renew(&self, identity: &mut Identity, rejected: bool) -> Result<()> {
        let validity = identity
            .tokens
            .as_ref()
            .map_or(Duration::ZERO, |tokens| tokens.validity(self.options.id_token_as_access_token));
        if !rejected && validity > COMFORTABLE_VALIDITY {
            return Ok(());
        }
        if self.refresh(identity).await {
            return Ok(());
        }
        if !rejected && validity > MINIMUM_VALIDITY {
            return Ok(());
        }
        identity.tokens = None;
        let tokens = self.sign_in(identity).await?;
        if let Some(known) = &identity.subject {
            known.check(tokens.subject.as_ref())?;
        }
        identity.subject.get_or_insert_with(|| tokens.subject.clone().unwrap_or_default());
        identity.tokens = Some(tokens);
        Ok(())
    }

    async fn refresh(&self, identity: &mut Identity) -> bool {
        let (Some(tokens), Some(provider)) = (&identity.tokens, &identity.provider) else { return false };
        let Some(refresh_token) = &tokens.refresh_token else { return false };
        let outcome = async {
            let form = [("grant_type", "refresh_token"), ("refresh_token", refresh_token)];
            let mut refreshed = provider.tokens(&self.http, &form, None).await?;
            if let (Some(known), Some(_)) = (&identity.subject, &refreshed.subject) {
                known.check(refreshed.subject.as_ref())?;
            }
            // A provider can leave out what did not change.
            refreshed.refresh_token = refreshed.refresh_token.or_else(|| Some(refresh_token.clone()));
            if self.options.id_token_as_access_token && refreshed.id_token.is_none() {
                return Err(OidcError::new("The provider returned no new ID token"));
            }
            Ok(refreshed)
        };
        match outcome.await {
            Ok(refreshed) => {
                OidcEvent::Refreshed.log(None);
                identity.tokens = Some(refreshed);
                true
            }
            Err(error) => {
                OidcEvent::RefreshFailed.log(Some(doc! { "error": error.message }));
                false
            }
        }
    }

    async fn provider(&self, identity: &mut Identity) -> Result<Arc<Provider>> {
        if let Some(provider) = &identity.provider {
            return Ok(provider.clone());
        }
        let provider = Arc::new(Provider::discover(&self.http, &identity.key.issuer, &identity.key.client_id).await?);
        identity.provider = Some(provider.clone());
        Ok(provider)
    }

    /// Ask the user to sign in.
    async fn sign_in(&self, identity: &mut Identity) -> Result<Tokens> {
        let mut failure = None;
        if self.options.allows(flows::AUTH_CODE) && self.options.browser != Some(Browser::Disabled) {
            OidcEvent::AttemptStarted.log(Some(doc! { "flow": flows::AUTH_CODE }));
            match self.authorization_code_flow(identity).await {
                Err(error) => {
                    OidcEvent::AttemptFailed.log(Some(doc! { "error": &error.message }));
                    if !error.allows_fallback {
                        return Err(error);
                    }
                    failure = Some(error);
                }
                tokens => return tokens,
            }
        }
        if self.options.allows_device_flow() {
            OidcEvent::AttemptStarted.log(Some(doc! { "flow": flows::DEVICE_AUTH }));
            return self.device_flow(identity).await;
        }
        Err(failure.unwrap_or_else(|| OidcError::new("Could not retrieve valid access token")))
    }
}

/// A random value that is hard to guess, for a URL.
fn secret() -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    use ring::rand::{SecureRandom, SystemRandom};

    let mut bytes = [0; 32];
    SystemRandom::new().fill(&mut bytes).expect("the operating system provides random bytes");
    URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared(mechanism: AuthMechanism, properties: Option<Document>) -> Credential {
        let mut credential = Credential::builder().mechanism(mechanism).mechanism_properties(properties).build();
        let options = Options { trusted_endpoints: Some(vec!["a.example.com".to_owned()]), ..Options::default() };
        prepare(&mut credential, options, &crate::tls::Settings::default()).unwrap();
        credential
    }

    #[test]
    fn leaves_other_logins_alone() {
        let password = AuthMechanism::ScramSha256;
        assert_eq!(prepared(password.clone(), None), Credential::builder().mechanism(password).build());
        let workload = doc! { "ENVIRONMENT": "k8s" };
        assert_eq!(prepared(AuthMechanism::MongoDbOidc, Some(workload.clone())).mechanism_properties, Some(workload));
    }

    #[test]
    fn trusts_only_the_given_servers() {
        let properties = prepared(AuthMechanism::MongoDbOidc, None).mechanism_properties;
        assert_eq!(properties, Some(doc! { "ALLOWED_HOSTS": ["a.example.com"] }));
    }
}
