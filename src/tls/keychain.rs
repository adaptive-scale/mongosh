//! `--tlsCertificateSelector` on macOS: a client certificate from the
//! keychain. The private key never leaves the keychain; the TLS handshake
//! asks the Security framework to sign with it, so keys marked as not
//! exportable (or held by a token) work too.
//!
//! Matching follows mongosh: `subject=` compares the certificate's subject
//! summary exactly, `thumbprint=` the SHA-1 or SHA-256 hash of the
//! certificate, and the first matching identity wins.

use std::sync::Arc;

use ring::digest;
use rustls::{
    pki_types::CertificateDer,
    sign::{CertifiedKey, Signer, SigningKey},
    SignatureAlgorithm, SignatureScheme,
};
use security_framework::{
    item::{ItemClass, ItemSearchOptions, Limit, Reference, SearchResult},
    key::{Algorithm, SecKey},
};

use super::selector::Selector;

pub(super) fn find(selector: &Selector) -> Result<Arc<CertifiedKey>, String> {
    let not_found = || "Could not find a matching certificate".to_string();
    // The search fails with errSecItemNotFound when there is no identity.
    let results = ItemSearchOptions::new()
        .class(ItemClass::identity())
        .load_refs(true)
        .limit(Limit::All)
        .search()
        .map_err(|_| not_found())?;
    for result in results {
        let SearchResult::Ref(Reference::Identity(identity)) = result else { continue };
        let Ok(cert) = identity.certificate() else { continue };
        let der = cert.to_der();
        let matches = match selector {
            Selector::Subject(subject) => cert.subject_summary() == *subject,
            Selector::Thumbprint(hash) => thumbprint_matches(&der, hash),
        };
        if !matches {
            continue;
        }
        let key = identity.private_key().map_err(|err| format!("Cannot use the certificate's private key: {err}"))?;
        let kind = KeyKind::from_certificate(&der).ok_or("The certificate's key type is not supported")?;
        let signing: Arc<dyn SigningKey> = Arc::new(KeychainKey { key, kind });
        return Ok(Arc::new(CertifiedKey::new(vec![CertificateDer::from(der)], signing)));
    }
    Err(not_found())
}

fn thumbprint_matches(der: &[u8], hash: &[u8]) -> bool {
    match hash.len() {
        20 => digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, der).as_ref() == hash,
        32 => digest::digest(&digest::SHA256, der).as_ref() == hash,
        _ => false,
    }
}

/// The kind of key in a certificate, read from its SubjectPublicKeyInfo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum KeyKind {
    Rsa,
    EcP256,
    EcP384,
    EcP521,
}

const OID_RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
const OID_P521: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x23];

/// One DER element: (tag, contents, rest of the input).
fn der_element(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, mut rest) = rest.split_first()?;
    let len = if first < 0x80 {
        first as usize
    } else {
        let count = (first & 0x7f) as usize;
        if count == 0 || count > 4 || rest.len() < count {
            return None;
        }
        let len = rest[..count].iter().fold(0usize, |acc, &b| (acc << 8) | b as usize);
        rest = &rest[count..];
        len
    };
    if rest.len() < len {
        return None;
    }
    Some((tag, &rest[..len], &rest[len..]))
}

impl KeyKind {
    fn from_certificate(der: &[u8]) -> Option<KeyKind> {
        const SEQUENCE: u8 = 0x30;
        let (tag, cert, _) = der_element(der)?;
        if tag != SEQUENCE {
            return None;
        }
        let (tag, mut tbs, _) = der_element(cert)?;
        if tag != SEQUENCE {
            return None;
        }
        // version [0] (optional), serialNumber, signature, issuer, validity, subject
        if tbs.first() == Some(&0xa0) {
            tbs = der_element(tbs)?.2;
        }
        for _ in 0..5 {
            tbs = der_element(tbs)?.2;
        }
        let (tag, spki, _) = der_element(tbs)?;
        if tag != SEQUENCE {
            return None;
        }
        let (_, algorithm, _) = der_element(spki)?;
        let (_, oid, params) = der_element(algorithm)?;
        if oid == OID_RSA_ENCRYPTION {
            return Some(KeyKind::Rsa);
        }
        if oid == OID_EC_PUBLIC_KEY {
            let (_, curve, _) = der_element(params)?;
            return match curve {
                c if c == OID_P256 => Some(KeyKind::EcP256),
                c if c == OID_P384 => Some(KeyKind::EcP384),
                c if c == OID_P521 => Some(KeyKind::EcP521),
                _ => None,
            };
        }
        None
    }

    /// The schemes this key can sign with, most preferred first.
    fn schemes(self) -> &'static [SignatureScheme] {
        match self {
            KeyKind::Rsa => &[
                SignatureScheme::RSA_PSS_SHA256,
                SignatureScheme::RSA_PSS_SHA384,
                SignatureScheme::RSA_PSS_SHA512,
                SignatureScheme::RSA_PKCS1_SHA256,
                SignatureScheme::RSA_PKCS1_SHA384,
                SignatureScheme::RSA_PKCS1_SHA512,
            ],
            KeyKind::EcP256 => &[SignatureScheme::ECDSA_NISTP256_SHA256],
            KeyKind::EcP384 => &[SignatureScheme::ECDSA_NISTP384_SHA384],
            KeyKind::EcP521 => &[SignatureScheme::ECDSA_NISTP521_SHA512],
        }
    }
}

fn security_algorithm(scheme: SignatureScheme) -> Option<Algorithm> {
    Some(match scheme {
        SignatureScheme::RSA_PSS_SHA256 => Algorithm::RSASignatureMessagePSSSHA256,
        SignatureScheme::RSA_PSS_SHA384 => Algorithm::RSASignatureMessagePSSSHA384,
        SignatureScheme::RSA_PSS_SHA512 => Algorithm::RSASignatureMessagePSSSHA512,
        SignatureScheme::RSA_PKCS1_SHA256 => Algorithm::RSASignatureMessagePKCS1v15SHA256,
        SignatureScheme::RSA_PKCS1_SHA384 => Algorithm::RSASignatureMessagePKCS1v15SHA384,
        SignatureScheme::RSA_PKCS1_SHA512 => Algorithm::RSASignatureMessagePKCS1v15SHA512,
        // The Security framework returns ECDSA signatures DER-encoded, as TLS wants them.
        SignatureScheme::ECDSA_NISTP256_SHA256 => Algorithm::ECDSASignatureMessageX962SHA256,
        SignatureScheme::ECDSA_NISTP384_SHA384 => Algorithm::ECDSASignatureMessageX962SHA384,
        SignatureScheme::ECDSA_NISTP521_SHA512 => Algorithm::ECDSASignatureMessageX962SHA512,
        _ => return None,
    })
}

struct KeychainKey {
    key: SecKey,
    kind: KeyKind,
}

impl std::fmt::Debug for KeychainKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "KeychainKey({:?})", self.kind)
    }
}

impl SigningKey for KeychainKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        let scheme = *self.kind.schemes().iter().find(|scheme| offered.contains(scheme))?;
        Some(Box::new(KeychainSigner { key: self.key.clone(), scheme, algorithm: security_algorithm(scheme)? }))
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        match self.kind {
            KeyKind::Rsa => SignatureAlgorithm::RSA,
            _ => SignatureAlgorithm::ECDSA,
        }
    }
}

struct KeychainSigner {
    key: SecKey,
    scheme: SignatureScheme,
    algorithm: Algorithm,
}

impl std::fmt::Debug for KeychainSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "KeychainSigner({:?})", self.scheme)
    }
}

impl Signer for KeychainSigner {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, rustls::Error> {
        self.key
            .create_signature(self.algorithm, message)
            .map_err(|err| rustls::Error::General(format!("keychain signing failed: {err}")))
    }

    fn scheme(&self) -> SignatureScheme {
        self.scheme
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn der(pem: &str) -> Vec<u8> {
        let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        let mut out = Vec::new();
        let mut acc = 0u32;
        let mut bits = 0;
        for c in body.bytes().filter(|&c| c != b'=') {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                _ => 63,
            } as u32;
            acc = (acc << 6) | v;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
                acc &= (1 << bits) - 1;
            }
        }
        out
    }

    #[test]
    fn key_kind_from_certificate() {
        let rsa = der(include_str!("../../tests/tls/fixtures/client.crt"));
        let ec = der(include_str!("../../tests/tls/fixtures/client-ec.crt"));
        assert_eq!(KeyKind::from_certificate(&rsa), Some(KeyKind::Rsa));
        assert_eq!(KeyKind::from_certificate(&ec), Some(KeyKind::EcP256));
        assert_eq!(KeyKind::from_certificate(&rsa[..40]), None);
    }

    #[test]
    fn thumbprints() {
        let cert = der(include_str!("../../tests/tls/fixtures/client.crt"));
        let sha1 = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, &cert);
        let sha256 = digest::digest(&digest::SHA256, &cert);
        assert!(thumbprint_matches(&cert, sha1.as_ref()));
        assert!(thumbprint_matches(&cert, sha256.as_ref()));
        assert!(!thumbprint_matches(&cert, &sha1.as_ref()[..19]));
    }
}
