//! `--tlsCertificateSelector`: a client certificate from the keychain of macOS
//! or the certificate store of Windows.

use std::sync::Arc;

use rustls::sign::CertifiedKey;

use super::keys;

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
    super::keychain::find(selector)
}

#[cfg(windows)]
fn find_certificate(selector: &Selector) -> Result<Arc<CertifiedKey>, String> {
    super::cert_store::find(selector)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn find_certificate(_selector: &Selector) -> Result<Arc<CertifiedKey>, String> {
    Err("not supported on this platform".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
