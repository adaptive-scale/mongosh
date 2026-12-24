//! `--tlsCertificateSelector` on Windows: a client certificate from the
//! system certificate store. The private key stays in its key storage
//! provider (software, TPM or smart card); the TLS handshake asks CNG to sign
//! with it, so keys marked as not exportable work too.
//!
//! The search follows mongosh: the "My" store of the local machine, then of
//! the current user; `subject=` matches like CERT_FIND_SUBJECT_STR (a
//! case-insensitive substring of the subject), `thumbprint=` the SHA-1 (or
//! SHA-256) hash of the certificate, and the first match wins.

use std::sync::Arc;

use rustls::{
    pki_types::CertificateDer,
    sign::{CertifiedKey, SigningKey},
};
use rustls_cng::{
    signer::CngSigningKey,
    store::{CertStore, CertStoreType},
};

use super::selector::Selector;

pub(super) fn find(selector: &Selector) -> Result<Arc<CertifiedKey>, String> {
    // Reported when nothing usable is found: a matching certificate whose key
    // cannot be used beats "not found", which beats a store that would not open.
    let mut key_error: Option<String> = None;
    let mut store_error: Option<String> = None;
    let mut searched = false;
    for store_type in [CertStoreType::LocalMachine, CertStoreType::CurrentUser] {
        let store = match CertStore::open(store_type, "My") {
            Ok(store) => store,
            Err(err) => {
                store_error = Some(format!("Cannot open the certificate store: {err}"));
                continue;
            }
        };
        let found = match selector {
            Selector::Subject(subject) => store.find_by_subject_str(subject),
            Selector::Thumbprint(hash) if hash.len() == 32 => store.find_by_sha256(hash),
            Selector::Thumbprint(hash) => store.find_by_sha1(hash),
        };
        let certs = match found {
            Ok(certs) => certs,
            Err(err) => {
                store_error = Some(format!("Certificate search failed: {err}"));
                continue;
            }
        };
        searched = true;
        for cert in certs {
            // Not silent: the key's provider may need to ask for a PIN.
            let signing = cert.acquire_key(false).and_then(CngSigningKey::new);
            let signing: Arc<dyn SigningKey> = match signing {
                Ok(signing) => Arc::new(signing),
                Err(err) => {
                    key_error = Some(format!("Cannot use the certificate's private key: {err}"));
                    continue;
                }
            };
            let chain = cert.as_chain_der().unwrap_or_else(|_| vec![cert.as_der().to_vec()]);
            let chain = chain.into_iter().map(CertificateDer::from).collect();
            return Ok(Arc::new(CertifiedKey::new(chain, signing)));
        }
    }
    let not_found = searched.then(|| "Could not find a matching certificate".to_string());
    Err(key_error.or(not_found).or(store_error).unwrap_or_else(|| "Could not find a matching certificate".to_string()))
}
