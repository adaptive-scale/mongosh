//! TLS for server connections.
//!
//! The driver's own TLS setup only covers a CA file, a client certificate
//! file and turning certificate checks off. mongo-sh builds the whole rustls
//! configuration here instead, from mongosh's TLS options, and hands it to the
//! driver through `TlsOptions::rustls_client_config` (a patch carried in
//! vendor/mongodb-patches).
//!
//! Options come from two places:
//! - the connection string: tls, tlsCAFile, tlsCertificateKeyFile,
//!   tlsCertificateKeyFilePassword, tlsAllowInvalidCertificates and
//!   tlsInsecure (parsed by the driver), plus tlsAllowInvalidHostnames and
//!   tlsCRLFile (taken out by [`take_uri_options`], since the driver rejects
//!   them when built with rustls);
//! - the command line only: --tlsDisabledProtocols, --tlsCertificateSelector
//!   and --tlsFIPSMode, which apply to every TLS connection of the process
//!   ([`set_process_options`]).

use std::{path::PathBuf, sync::Arc};

use mongodb::options::{ClientOptions, RustlsClientConfig, Tls, TlsOptions};
use rustls::ClientConfig;

use crate::connection_string::{percent_decode, ConnString};

#[cfg(windows)]
mod cert_store;
mod config;
#[cfg(target_os = "macos")]
mod keychain;
mod keys;
mod process;
mod selector;
mod verifiers;

use config::client_config;
pub(crate) use config::Settings;
use process::process_options;
pub(crate) use process::{check_fips, fips_mode, set_process_options, DisabledProtocols, ProcessOptions};
pub(crate) use selector::resolve_selector;

/// Whether mongosh would ask for the TLS key password: the key in
/// tlsCertificateKeyFile is encrypted and no password was given.
pub(crate) fn key_needs_password(connection: &ConnString) -> bool {
    if connection.has("tlsCertificateKeyFilePassword") {
        return false;
    }
    let Some(path) = connection.get("tlsCertificateKeyFile") else {
        return false;
    };
    std::fs::read(percent_decode(path)).is_ok_and(|data| keys::has_encrypted_key(&data))
}

/// The TLS options of a connection string that the driver does not take.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct UriOptions {
    pub allow_invalid_hostnames: bool,
    pub crl_file: Option<PathBuf>,
}

fn uri_bool(key: &str, value: &str) -> Result<bool, String> {
    match value.to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("{key} must be true or false, got '{value}'")),
    }
}

/// Take tlsAllowInvalidHostnames and tlsCRLFile out of a connection string.
/// The driver does not support them with rustls.
pub(crate) fn take_uri_options(uri: &mut ConnString) -> Result<UriOptions, String> {
    let mut options = UriOptions::default();
    if let Some(value) = uri.get("tlsAllowInvalidHostnames") {
        options.allow_invalid_hostnames = uri_bool("tlsAllowInvalidHostnames", value)?;
        uri.remove("tlsAllowInvalidHostnames");
    }
    if let Some(path) = uri.get("tlsCRLFile") {
        options.crl_file = Some(PathBuf::from(percent_decode(path)));
        uri.remove("tlsCRLFile");
    }
    Ok(options)
}

/// Give a client its TLS configuration, when it uses TLS: the driver's TLS
/// options from the connection string, the ones `take_uri_options` removed
/// and the process-wide ones. Without TLS the TLS options do nothing, as in
/// mongosh.
pub(crate) fn apply(options: &mut ClientOptions, extra: &UriOptions) -> Result<(), String> {
    let Some(Tls::Enabled(tls)) = options.tls.as_mut() else {
        return Ok(());
    };
    let settings = Settings {
        ca_file: tls.ca_file_path.clone(),
        trust_public_authorities: false,
        cert_key_file: tls.cert_key_file_path.clone(),
        cert_key_password: tls.tls_certificate_key_file_password.clone(),
        crl_file: extra.crl_file.clone(),
        allow_invalid_certificates: tls.allow_invalid_certificates.unwrap_or(false),
        allow_invalid_hostnames: extra.allow_invalid_hostnames,
    };
    *tls = driver_options(&settings)?;
    Ok(())
}

/// The driver's TLS options for a connection.
pub(crate) fn driver_options(settings: &Settings) -> Result<TlsOptions, String> {
    let mut options = TlsOptions::default();
    let config = client_config(settings, process_options())?;
    options.rustls_client_config = Some(RustlsClientConfig(Arc::new(config)));
    Ok(options)
}

/// For requests to other servers than MongoDB's, such as an identity provider. The
/// CA file of the connection adds to the public authorities here.
pub(crate) fn web_config(settings: &Settings) -> Result<ClientConfig, String> {
    let process = process_options();
    let process =
        ProcessOptions { client_cert: None, disabled_protocols: process.disabled_protocols, fips: process.fips };
    let settings =
        Settings { ca_file: settings.ca_file.clone(), trust_public_authorities: true, ..Settings::default() };
    client_config(&settings, &process)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_options_are_taken_out() {
        let take = |uri: &str| {
            let mut uri = ConnString::parse(uri).unwrap();
            take_uri_options(&mut uri).map(|options| (uri.to_uri(), options))
        };
        let (uri, options) =
            take("mongodb://h:1/db?tls=true&tlsAllowInvalidHostnames=true&tlsCRLFile=%2Ftmp%2Fa%20b.pem&appName=x")
                .unwrap();
        assert_eq!(uri, "mongodb://h:1/db?tls=true&appName=x");
        assert!(options.allow_invalid_hostnames);
        assert_eq!(options.crl_file, Some(PathBuf::from("/tmp/a b.pem")));

        let (uri, options) = take("mongodb://h:1/?tlsAllowInvalidHostnames=false").unwrap();
        assert_eq!(uri, "mongodb://h:1/");
        assert_eq!(options, UriOptions::default());

        assert_eq!(take("mongodb://h:1/").unwrap().0, "mongodb://h:1/");
        assert!(take("mongodb://h/?tlsAllowInvalidHostnames=yes").is_err());
    }
}
