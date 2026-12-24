//! The two ways to sign in: in the browser of this machine, or on another device.

use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use sha2::{Digest, Sha256};
use tokio::time::sleep;
use url::Url;

use super::{
    browser,
    provider::{check_url, TokenFailure},
    redirect::RedirectServer,
    secret,
    tokens::Tokens,
    Identity, OidcError, Result, SignIn,
};
use crate::session_log::OidcEvent;

pub(super) const AUTH_CODE: &str = "auth-code";
pub(super) const DEVICE_AUTH: &str = "device-auth";

/// Registered with the identity providers of MongoDB Atlas customers, as mongosh's.
const DEFAULT_REDIRECT_URI: &str = "http://localhost:27097/redirect";
const OPEN_BROWSER_TIMEOUT: Duration = Duration::from_secs(60);

impl SignIn {
    /// RFC 6749 section 4.1 with PKCE, for a native application as in RFC 8252.
    pub(super) async fn authorization_code_flow(&self, identity: &mut Identity) -> Result<Tokens> {
        let (state, verifier) = (secret(), secret());
        let nonce = (!self.options.skip_nonce).then(secret);
        let redirect_uri = self.options.redirect_uri.as_deref().unwrap_or(DEFAULT_REDIRECT_URI);
        let mut server =
            RedirectServer::listen(redirect_uri, state.clone()).await.map_err(OidcError::allowing_fallback)?;
        let redirect_uri = server.redirect_uri().to_string();

        let provider = self.provider(identity).await?;
        let endpoint =
            provider.endpoint(provider.metadata.authorization_endpoint.as_ref(), "authorization_endpoint")?;
        let mut url = Url::parse(endpoint).map_err(|error| OidcError::new(error.to_string()))?;
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("client_id", &provider.client_id)
                .append_pair("response_type", "code")
                .append_pair("scope", &provider.scope(&identity.key.scopes))
                .append_pair("code_challenge", &URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier)))
                .append_pair("code_challenge_method", "S256")
                .append_pair("state", &state)
                .append_pair("redirect_uri", &redirect_uri);
            if let Some(nonce) = &nonce {
                query.append_pair("nonce", nonce);
            }
        }

        // The browser gets a local URL, which cannot have characters with a
        // meaning to a command line, and which shows that the browser opened.
        let local = server.redirect_to(url.into());
        OidcEvent::OpenBrowser.log(None);
        tokio::select! {
            () = server.visited() => {}
            error = browser::open(self.options.browser.as_ref(), &local) => return Err(error.allowing_fallback()),
            () = sleep(OPEN_BROWSER_TIMEOUT) => {
                return Err(OidcError::new("Opening browser timed out").allowing_fallback());
            }
        }
        let code = server.authorization_code(&provider.metadata.issuer).await?;
        drop(server);
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("code_verifier", verifier.as_str()),
        ];
        Ok(provider.tokens(&self.http, &form, Some(nonce.as_deref())).await?)
    }

    /// RFC 8628.
    pub(super) async fn device_flow(&self, identity: &mut Identity) -> Result<Tokens> {
        let provider = self.provider(identity).await?;
        let device = provider.authorize_device(&self.http, &identity.key.scopes).await?;
        check_url(&device.verification_uri, "verificationUrl")?;
        OidcEvent::NotifyDeviceFlow.log(None);
        let printable = |text: &str| text.replace(char::is_control, "");
        let message = format!(
            "\nVisit the following URL to complete authentication: {}\nEnter the following code on that page: {}\nWaiting...\n",
            printable(&device.verification_uri),
            printable(&device.user_code),
        );
        crate::process::write_text(&message, false);

        let form = [
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("device_code", device.device_code.as_str()),
        ];
        let mut interval = Duration::from_secs(device.interval.unwrap_or(5));
        loop {
            sleep(interval).await;
            match provider.tokens(&self.http, &form, None).await {
                Err(TokenFailure { code: Some(code), .. }) if code == "authorization_pending" => {}
                Err(TokenFailure { code: Some(code), .. }) if code == "slow_down" => interval += Duration::from_secs(5),
                outcome => return Ok(outcome?),
            }
        }
    }
}
