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

mod keys;

#[cfg(windows)]
mod cert_store;
#[cfg(target_os = "macos")]
mod keychain;

use std::{
    path::PathBuf,
    sync::{Arc, LazyLock, OnceLock},
};

use mongodb::options::{ClientOptions, RustlsClientConfig, Tls, TlsOptions};
use rustls::{
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        WebPkiServerVerifier,
    },
    crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider},
    pki_types::{CertificateDer, ServerName, UnixTime},
    sign::{CertifiedKey, SingleCertAndKey},
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme, SupportedProtocolVersion,
};

use crate::connection_string::{percent_decode, ConnString};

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

// --------------------------------------------------------------------
// Process-wide options (command line only)
// --------------------------------------------------------------------

/// TLS versions turned off with --tlsDisabledProtocols. rustls only speaks
/// TLS 1.2 and 1.3, so TLS1_0 and TLS1_1 are always off.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct DisabledProtocols {
    pub tls1_2: bool,
    pub tls1_3: bool,
}

impl DisabledProtocols {
    /// Parse a comma-separated list such as `TLS1_0,TLS1_1`.
    pub(crate) fn parse(list: &str) -> Result<DisabledProtocols, String> {
        let mut disabled = DisabledProtocols::default();
        for item in list.split(',').map(str::trim).filter(|item| !item.is_empty()) {
            match item.to_ascii_uppercase().as_str() {
                "TLS1_0" | "TLS1_1" | "NONE" => {}
                "TLS1_2" => disabled.tls1_2 = true,
                "TLS1_3" => disabled.tls1_3 = true,
                _ => {
                    return Err(format!(
                        "--tlsDisabledProtocols: unknown protocol '{item}'. Expected a comma-separated list of TLS1_0, TLS1_1, TLS1_2 and TLS1_3"
                    ))
                }
            }
        }
        if disabled.tls1_2 && disabled.tls1_3 {
            return Err("--tlsDisabledProtocols turns off TLS1_2 and TLS1_3, the only TLS versions mongo-sh supports"
                .to_string());
        }
        Ok(disabled)
    }

    fn versions(self) -> Vec<&'static SupportedProtocolVersion> {
        let mut versions = Vec::new();
        if !self.tls1_3 {
            versions.push(&rustls::version::TLS13);
        }
        if !self.tls1_2 {
            versions.push(&rustls::version::TLS12);
        }
        versions
    }
}

/// The command line's TLS options that apply to every TLS connection.
#[derive(Debug, Default)]
pub(crate) struct ProcessOptions {
    pub disabled_protocols: DisabledProtocols,
    /// The certificate found with --tlsCertificateSelector.
    pub client_cert: Option<Arc<CertifiedKey>>,
    pub fips: bool,
}

static PROCESS: OnceLock<ProcessOptions> = OnceLock::new();

/// Record the command line's options; called once, before connecting.
pub(crate) fn set_process_options(options: ProcessOptions) {
    let _ = PROCESS.set(options);
}

fn process_options() -> &'static ProcessOptions {
    PROCESS.get_or_init(ProcessOptions::default)
}

// --------------------------------------------------------------------
// FIPS
// --------------------------------------------------------------------

/// Whether --tlsFIPSMode is on.
pub(crate) fn fips_mode() -> bool {
    process_options().fips
}

/// Check that --tlsFIPSMode can be honored. mongosh does this at startup and
/// exits when it cannot.
pub(crate) fn check_fips() -> Result<(), String> {
    #[cfg(feature = "fips")]
    {
        if rustls::crypto::default_fips_provider().fips() {
            Ok(())
        } else {
            Err("FIPS mode not enabled despite requested".to_string())
        }
    }
    #[cfg(not(feature = "fips"))]
    {
        Err("this build of mongo-sh was compiled without the \"fips\" feature".to_string())
    }
}

fn crypto_provider(fips: bool) -> Arc<CryptoProvider> {
    #[cfg(feature = "fips")]
    if fips {
        return Arc::new(rustls::crypto::default_fips_provider());
    }
    let _ = fips;
    Arc::new(rustls::crypto::ring::default_provider())
}

// --------------------------------------------------------------------
// --tlsCertificateSelector
// --------------------------------------------------------------------

/// What --tlsCertificateSelector looks for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Selector {
    Subject(String),
    Thumbprint(Vec<u8>),
}

/// An error at startup, printed as `<name>: <message>`.
#[derive(Debug, PartialEq)]
pub(crate) struct StartupError {
    pub name: &'static str,
    pub message: String,
}

impl std::fmt::Display for StartupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.message)
    }
}

/// Parse `subject=<name>` or `thumbprint=<hex>`, as mongosh does
/// (`/^(?<key>\w+)=(?<value>.+)/`, then the key must be one of the two).
fn parse_selector(spec: &str) -> Result<Selector, StartupError> {
    let invalid = || StartupError {
        name: "MongoshInvalidInputError",
        message: "--tlsCertificateSelector needs to include subject or thumbprint".to_string(),
    };
    let (key, value) = spec.split_once('=').ok_or_else(invalid)?;
    if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || value.is_empty() {
        return Err(invalid());
    }
    match key {
        "subject" => Ok(Selector::Subject(value.to_string())),
        "thumbprint" => {
            // Certificate tools print thumbprints with spaces or colons.
            let hex: String = value.chars().filter(|c| !matches!(c, ' ' | ':')).collect();
            keys::hex_decode(&hex).map(Selector::Thumbprint).ok_or_else(|| StartupError {
                name: "MongoshInvalidInputError",
                message: format!("--tlsCertificateSelector thumbprint must be hexadecimal, got '{value}'"),
            })
        }
        _ => Err(invalid()),
    }
}

/// Find the certificate --tlsCertificateSelector names, in the macOS
/// keychain or the Windows certificate store.
pub(crate) fn resolve_selector(spec: &str) -> Result<Arc<CertifiedKey>, StartupError> {
    if !cfg!(any(target_os = "macos", windows)) {
        return Err(StartupError {
            name: "MongoshUnimplementedError",
            message: "--tlsCertificateSelector is not supported on this platform".to_string(),
        });
    }
    let selector = parse_selector(spec)?;
    find_certificate(&selector).map_err(|err| StartupError {
        name: "Error",
        message: format!("Could not resolve certificate specification '{spec}': {err}"),
    })
}

#[cfg(target_os = "macos")]
fn find_certificate(selector: &Selector) -> Result<Arc<CertifiedKey>, String> {
    keychain::find(selector)
}

#[cfg(windows)]
fn find_certificate(selector: &Selector) -> Result<Arc<CertifiedKey>, String> {
    cert_store::find(selector)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn find_certificate(_selector: &Selector) -> Result<Arc<CertifiedKey>, String> {
    Err("not supported on this platform".to_string())
}

// --------------------------------------------------------------------
// Connection strings
// --------------------------------------------------------------------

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

// --------------------------------------------------------------------
// rustls configuration
// --------------------------------------------------------------------

/// The per-connection TLS options.
#[derive(Debug, Default, Clone)]
pub(crate) struct Settings {
    pub ca_file: Option<PathBuf>,
    /// Trust the public authorities as well, which a CA file replaces otherwise.
    pub trust_public_authorities: bool,
    pub cert_key_file: Option<PathBuf>,
    pub cert_key_password: Option<Vec<u8>>,
    pub crl_file: Option<PathBuf>,
    pub allow_invalid_certificates: bool,
    pub allow_invalid_hostnames: bool,
}

/// Reading the store of macOS takes noticeable time, so this happens once.
fn system_certificates() -> Vec<CertificateDer<'static>> {
    static CERTIFICATES: LazyLock<Vec<CertificateDer<'static>>> =
        LazyLock::new(|| rustls_native_certs::load_native_certs().certs);
    CERTIFICATES.clone()
}

fn client_config(settings: &Settings, process: &ProcessOptions) -> Result<ClientConfig, String> {
    let provider = crypto_provider(process.fips);
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&process.disabled_protocols.versions())
        .map_err(|err| format!("Invalid TLS configuration: {err}"))?;

    let verifier: Arc<dyn ServerCertVerifier> = if settings.allow_invalid_certificates {
        Arc::new(NoCertificateCheck(provider))
    } else {
        let mut roots = RootCertStore::empty();
        if let Some(path) = &settings.ca_file {
            let (added, _ignored) = roots.add_parsable_certificates(keys::load_ca_file(path)?);
            if added == 0 {
                return Err(format!("No usable certificate in CA file {}", path.display()));
            }
        }
        if settings.ca_file.is_none() || settings.trust_public_authorities {
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            // SSL_CERT_FILE and SSL_CERT_DIR replace the operating system's. What
            // cannot be read is left out, because the list above often suffices.
            roots.add_parsable_certificates(system_certificates());
        }
        let mut builder = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider);
        if let Some(path) = &settings.crl_file {
            // Like OpenSSL with a CRL loaded (what Node.js does): every
            // certificate in the chain needs a current CRL from its issuer.
            builder = builder.with_crls(keys::load_crl_file(path)?).enforce_revocation_expiration();
        }
        let webpki = builder.build().map_err(|err| format!("Invalid TLS configuration: {err}"))?;
        if settings.allow_invalid_hostnames {
            Arc::new(AnyHostname(webpki))
        } else {
            webpki
        }
    };
    let builder = builder.dangerous().with_custom_certificate_verifier(verifier);

    let config = match (&settings.cert_key_file, &process.client_cert) {
        (Some(_), Some(_)) => {
            return Err("--tlsCertificateSelector cannot be used together with tlsCertificateKeyFile".to_string())
        }
        (Some(path), None) => {
            let (certs, key) = keys::load_cert_key_file(path, settings.cert_key_password.as_deref())?;
            builder
                .with_client_auth_cert(certs, key)
                .map_err(|err| format!("Unable to use the certificate and key in {}: {err}", path.display()))?
        }
        (None, Some(cert)) => builder.with_client_cert_resolver(Arc::new(SingleCertAndKey::from(cert.clone()))),
        (None, None) => builder.with_no_client_auth(),
    };
    if process.fips && !config.fips() {
        return Err("FIPS mode not enabled despite requested".to_string());
    }
    Ok(config)
}

/// tlsAllowInvalidHostnames: the full certificate check, except that a
/// certificate issued for another host name is accepted. rustls checks the
/// name last, after the chain, validity and revocation all passed.
#[derive(Debug)]
struct AnyHostname(Arc<WebPkiServerVerifier>);

impl ServerCertVerifier for AnyHostname {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match self.0.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now) {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            )) => Ok(ServerCertVerified::assertion()),
            other => other,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

/// tlsAllowInvalidCertificates: any server certificate is accepted. The
/// handshake signatures are still checked, so the connection is encrypted
/// with the key of the certificate the server sent.
#[derive(Debug)]
struct NoCertificateCheck(Arc<CryptoProvider>);

impl ServerCertVerifier for NoCertificateCheck {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_protocols() {
        assert_eq!(DisabledProtocols::parse("TLS1_0,TLS1_1").unwrap(), DisabledProtocols::default());
        assert_eq!(DisabledProtocols::parse(" tls1_2 ").unwrap(), DisabledProtocols { tls1_2: true, tls1_3: false });
        assert_eq!(DisabledProtocols::parse("TLS1_3").unwrap().versions(), vec![&rustls::version::TLS12]);
        assert_eq!(DisabledProtocols::parse("none").unwrap(), DisabledProtocols::default());
        assert!(DisabledProtocols::parse("TLS1_2,TLS1_3").is_err());
        assert!(DisabledProtocols::parse("SSL3").unwrap_err().contains("unknown protocol 'SSL3'"));
    }

    #[test]
    fn selectors() {
        assert_eq!(parse_selector("subject=Jane Doe").unwrap(), Selector::Subject("Jane Doe".into()));
        assert_eq!(parse_selector("thumbprint=0a:FF 10").unwrap(), Selector::Thumbprint(vec![0x0a, 0xff, 0x10]));
        let invalid = "--tlsCertificateSelector needs to include subject or thumbprint";
        assert_eq!(parse_selector("foo").unwrap_err().message, invalid);
        assert_eq!(parse_selector("issuer=x").unwrap_err().message, invalid);
        assert_eq!(parse_selector("subject=").unwrap_err().message, invalid);
        assert!(parse_selector("thumbprint=xyz").unwrap_err().message.contains("hexadecimal"));
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn selector_is_unsupported_elsewhere() {
        let err = resolve_selector("subject=x").unwrap_err();
        assert_eq!(
            err.to_string(),
            "MongoshUnimplementedError: --tlsCertificateSelector is not supported on this platform"
        );
    }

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
