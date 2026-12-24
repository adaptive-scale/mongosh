//! The options for client-side field level encryption.

use mongodb::mongocrypt::ctx::KmsProvider;

use super::Cli;
use crate::{native::EncryptionOptions, tls};

impl Cli {
    /// The options for client-side field level encryption, if there are any.
    pub(crate) fn encryption(&self) -> Result<Option<EncryptionOptions>, String> {
        if self.aws_kms.is_empty() && self.key_vault_namespace.is_none() {
            return Ok(None);
        }
        let mut kms_providers = Vec::new();
        if !self.aws_kms.is_empty() {
            let credentials = self.aws_kms.iter().map(|(name, value)| ((*name).to_owned(), value.into())).collect();
            let tls = tls::driver_options(&tls::Settings::default());
            let tls = tls.map_err(|message| format!("Error: {message}"))?;
            kms_providers.push((KmsProvider::aws(), credentials, Some(tls)));
        }
        Ok(Some(EncryptionOptions {
            key_vault_namespace: self.key_vault_namespace.clone(),
            kms_providers,
            aws_endpoint: self.kms_url.as_deref().filter(|url| !url.is_empty()).map(endpoint),
            crypt_shared_path: self.crypt_shared_path.clone(),
            ..EncryptionOptions::default()
        }))
    }
}

/// The host and port of an address, which is what a master key names.
fn endpoint(url: &str) -> String {
    let address = url.split_once("://").map_or(url, |(_, address)| address);
    address.split('/').next().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kms_address_becomes_an_endpoint() {
        assert_eq!(endpoint("https://kms.example.com:8443/path"), "kms.example.com:8443");
        assert_eq!(endpoint("kms.example.com"), "kms.example.com");
    }
}
