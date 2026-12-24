//! Requests to web servers, which follow the TLS and proxy settings of the user.

use std::time::Duration;

use reqwest::{redirect::Policy, Client};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn client(tls: &crate::tls::Settings, redirects: Policy) -> Result<Client, String> {
    let client = Client::builder()
        .use_preconfigured_tls(crate::tls::web_config(tls)?)
        .redirect(redirects)
        .timeout(REQUEST_TIMEOUT)
        .user_agent(concat!("mongo-sh/", env!("CARGO_PKG_VERSION")))
        .build();
    client.map_err(|error| describe(&error))
}

/// An error with everything that caused it.
pub(crate) fn describe(error: &dyn std::error::Error) -> String {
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
