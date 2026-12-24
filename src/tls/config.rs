//! The configuration of rustls for a connection.

use std::{
    path::PathBuf,
    sync::{Arc, LazyLock},
};

use rustls::{
    client::{danger::ServerCertVerifier, WebPkiServerVerifier},
    crypto::CryptoProvider,
    pki_types::CertificateDer,
    sign::SingleCertAndKey,
    ClientConfig, RootCertStore,
};

use super::{
    keys,
    process::{crypto_provider, ProcessOptions},
    verifiers::{AnyHostname, NoCertificateCheck},
};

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

/// The authorities that can vouch for a server.
fn trusted_roots(settings: &Settings) -> Result<RootCertStore, String> {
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
    Ok(roots)
}

fn invalid(error: impl std::fmt::Display) -> String {
    format!("Invalid TLS configuration: {error}")
}

fn verifier(settings: &Settings, provider: Arc<CryptoProvider>) -> Result<Arc<dyn ServerCertVerifier>, String> {
    if settings.allow_invalid_certificates {
        return Ok(Arc::new(NoCertificateCheck(provider)));
    }
    let roots = trusted_roots(settings)?;
    let mut builder = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider);
    if let Some(path) = &settings.crl_file {
        // Like OpenSSL with a CRL loaded (what Node.js does): every
        // certificate in the chain needs a current CRL from its issuer.
        builder = builder.with_crls(keys::load_crl_file(path)?).enforce_revocation_expiration();
    }
    let webpki = builder.build().map_err(invalid)?;
    Ok(if settings.allow_invalid_hostnames { Arc::new(AnyHostname(webpki)) } else { webpki })
}

pub(super) fn client_config(settings: &Settings, process: &ProcessOptions) -> Result<ClientConfig, String> {
    let provider = crypto_provider(process.fips);
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&process.disabled_protocols.versions())
        .map_err(invalid)?
        .dangerous()
        .with_custom_certificate_verifier(verifier(settings, provider)?);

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
