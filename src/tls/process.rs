//! Options of the command line that apply to every TLS connection.

use std::sync::{Arc, OnceLock};

use rustls::{crypto::CryptoProvider, sign::CertifiedKey, SupportedProtocolVersion};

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

    pub(super) fn versions(self) -> Vec<&'static SupportedProtocolVersion> {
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

pub(super) fn process_options() -> &'static ProcessOptions {
    PROCESS.get_or_init(ProcessOptions::default)
}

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

pub(super) fn crypto_provider(fips: bool) -> Arc<CryptoProvider> {
    #[cfg(feature = "fips")]
    if fips {
        return Arc::new(rustls::crypto::default_fips_provider());
    }
    let _ = fips;
    Arc::new(rustls::crypto::ring::default_provider())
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
}
