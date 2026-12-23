//! Reading PEM files: certificates, private keys (plain or encrypted with a
//! password), CA bundles and certificate revocation lists.
//!
//! The PEM blocks are parsed here rather than with rustls' reader because
//! keys encrypted the traditional OpenSSL way carry `Proc-Type` and
//! `DEK-Info` header lines inside the block.

use std::path::Path;

use cbc::cipher::{block_padding::Pkcs7, BlockModeDecrypt, KeyIvInit};
use md5::{Digest, Md5};
use rustls::pki_types::{
    CertificateDer, CertificateRevocationListDer, PrivateKeyDer, PrivatePkcs1KeyDer, PrivatePkcs8KeyDer,
    PrivateSec1KeyDer,
};

/// Read a whole file, with the error text Node.js (and so mongosh) gives.
pub(super) fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|err| {
        let path = path.display();
        match err.kind() {
            std::io::ErrorKind::NotFound => format!("ENOENT: no such file or directory, open '{path}'"),
            std::io::ErrorKind::PermissionDenied => format!("EACCES: permission denied, open '{path}'"),
            std::io::ErrorKind::IsADirectory => format!("EISDIR: illegal operation on a directory, read '{path}'"),
            _ => format!("{err}, open '{path}'"),
        }
    })
}

#[derive(Debug)]
struct PemBlock {
    label: String,
    headers: Vec<(String, String)>,
    der: Vec<u8>,
}

impl PemBlock {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Every `-----BEGIN ...-----` block in `data`. Text outside blocks is
/// ignored, as OpenSSL does.
fn pem_blocks(data: &[u8]) -> Result<Vec<PemBlock>, String> {
    /// A block being read: its label, headers and base64 text so far.
    struct Open {
        label: String,
        headers: Vec<(String, String)>,
        body: String,
    }

    let text = String::from_utf8_lossy(data);
    let mut blocks = Vec::new();
    let mut current: Option<Open> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(open) = current.as_mut() {
            if let Some(end) = line.strip_prefix("-----END ").and_then(|l| l.strip_suffix("-----")) {
                if end != open.label {
                    return Err(format!("PEM block \"{}\" ends with \"{end}\"", open.label));
                }
                let der = base64_decode(&open.body)
                    .ok_or_else(|| format!("invalid base64 in PEM block \"{}\"", open.label))?;
                if let Some(Open { label, headers, .. }) = current.take() {
                    blocks.push(PemBlock { label, headers, der });
                }
            } else if open.body.is_empty() && line.contains(':') {
                let (key, value) = line.split_once(':').unwrap_or((line, ""));
                open.headers.push((key.trim().to_string(), value.trim().to_string()));
            } else {
                open.body.push_str(line);
            }
        } else if let Some(label) = line.strip_prefix("-----BEGIN ").and_then(|l| l.strip_suffix("-----")) {
            current = Some(Open { label: label.to_string(), headers: Vec::new(), body: String::new() });
        }
    }
    if let Some(open) = current {
        return Err(format!("PEM block \"{}\" has no END line", open.label));
    }
    Ok(blocks)
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some(u32::from(c - b'A')),
            b'a'..=b'z' => Some(u32::from(c - b'a' + 26)),
            b'0'..=b'9' => Some(u32::from(c - b'0' + 52)),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let data = bytes.strip_suffix(b"==").or_else(|| bytes.strip_suffix(b"=")).unwrap_or(&bytes);
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for &c in data {
        acc = (acc << 6) | value(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits).to_le_bytes()[0]);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The certificate chain and private key of a `--tlsCertificateKeyFile`.
pub(super) fn load_cert_key_file(
    path: &Path,
    password: Option<&[u8]>,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
    let data = read_file(path)?;
    let blocks = pem_blocks(&data).map_err(|err| format!("Unable to parse {}: {err}", path.display()))?;
    let certs: Vec<CertificateDer<'static>> =
        blocks.iter().filter(|b| b.label == "CERTIFICATE").map(|b| CertificateDer::from(b.der.clone())).collect();
    if certs.is_empty() {
        return Err(format!("No certificate found in {}", path.display()));
    }
    let key = private_key(&blocks, password).map_err(|err| {
        let path = path.display();
        match err {
            KeyError::Missing => format!("No private key found in {path}"),
            KeyError::NeedsPassword => format!(
                "The private key in {path} is encrypted: give its password with --tlsCertificateKeyFilePassword"
            ),
            KeyError::BadDecrypt => {
                format!("Unable to decrypt the private key in {path}: bad decrypt (wrong password?)")
            }
            KeyError::Invalid(message) => format!("Unable to read the private key in {path}: {message}"),
        }
    })?;
    Ok((certs, key))
}

/// Whether a PEM file holds an encrypted private key, the test mongosh uses
/// to decide to ask for the key's password.
pub(super) fn has_encrypted_key(data: &[u8]) -> bool {
    let text = String::from_utf8_lossy(data);
    text.contains("ENCRYPTED PRIVATE KEY") || text.contains("Proc-Type: 4,ENCRYPTED")
}

#[derive(Debug, PartialEq)]
enum KeyError {
    Missing,
    NeedsPassword,
    BadDecrypt,
    Invalid(String),
}

impl From<&str> for KeyError {
    fn from(message: &str) -> Self {
        KeyError::Invalid(message.to_string())
    }
}

fn private_key(blocks: &[PemBlock], password: Option<&[u8]>) -> Result<PrivateKeyDer<'static>, KeyError> {
    const KEY_LABELS: &[&str] = &["PRIVATE KEY", "ENCRYPTED PRIVATE KEY", "RSA PRIVATE KEY", "EC PRIVATE KEY"];
    let block = blocks.iter().find(|b| KEY_LABELS.contains(&b.label.as_str())).ok_or(KeyError::Missing)?;
    match block.label.as_str() {
        "PRIVATE KEY" => Ok(PrivatePkcs8KeyDer::from(block.der.clone()).into()),
        "ENCRYPTED PRIVATE KEY" => {
            let password = password.ok_or(KeyError::NeedsPassword)?;
            let info = pkcs8::EncryptedPrivateKeyInfoRef::try_from(block.der.as_slice())
                .map_err(|err| KeyError::Invalid(format!("invalid encrypted private key: {err}")))?;
            let plain = info.decrypt(password).map_err(|_| KeyError::BadDecrypt)?;
            Ok(PrivatePkcs8KeyDer::from(plain.as_bytes().to_vec()).into())
        }
        label => {
            let der = match block.header("Proc-Type") {
                Some(proc_type) if proc_type.ends_with("ENCRYPTED") => {
                    let password = password.ok_or(KeyError::NeedsPassword)?;
                    let dek_info = block.header("DEK-Info").ok_or("encrypted private key without DEK-Info")?;
                    decrypt_legacy(&block.der, dek_info, password)?
                }
                _ => block.der.clone(),
            };
            Ok(if label == "RSA PRIVATE KEY" {
                PrivatePkcs1KeyDer::from(der).into()
            } else {
                PrivateSec1KeyDer::from(der).into()
            })
        }
    }
}

/// Decrypt a key in OpenSSL's traditional format: the cipher and IV come
/// from the `DEK-Info` header and the key from EVP_BytesToKey(MD5, password,
/// first 8 bytes of the IV, 1 round).
fn decrypt_legacy(data: &[u8], dek_info: &str, password: &[u8]) -> Result<Vec<u8>, KeyError> {
    let (cipher, iv_hex) = dek_info.split_once(',').ok_or("malformed DEK-Info header")?;
    let iv = hex_decode(iv_hex.trim()).ok_or("malformed IV in DEK-Info header")?;
    let key_len = match cipher.trim().to_ascii_uppercase().as_str() {
        "AES-128-CBC" => 16,
        "AES-192-CBC" | "DES-EDE3-CBC" => 24,
        "AES-256-CBC" => 32,
        "DES-CBC" => 8,
        other => return Err(KeyError::Invalid(format!("unsupported private key encryption {other}"))),
    };
    if iv.len() < 8 {
        return Err("malformed IV in DEK-Info header".into());
    }
    let key = evp_bytes_to_key(password, &iv[..8], key_len);
    let result = match cipher.trim().to_ascii_uppercase().as_str() {
        "AES-128-CBC" => {
            cbc::Decryptor::<aes::Aes128>::new_from_slices(&key, &iv).map(|d| d.decrypt_padded_vec::<Pkcs7>(data))
        }
        "AES-192-CBC" => {
            cbc::Decryptor::<aes::Aes192>::new_from_slices(&key, &iv).map(|d| d.decrypt_padded_vec::<Pkcs7>(data))
        }
        "AES-256-CBC" => {
            cbc::Decryptor::<aes::Aes256>::new_from_slices(&key, &iv).map(|d| d.decrypt_padded_vec::<Pkcs7>(data))
        }
        "DES-EDE3-CBC" => {
            cbc::Decryptor::<des::TdesEde3>::new_from_slices(&key, &iv).map(|d| d.decrypt_padded_vec::<Pkcs7>(data))
        }
        _ => cbc::Decryptor::<des::Des>::new_from_slices(&key, &iv).map(|d| d.decrypt_padded_vec::<Pkcs7>(data)),
    };
    match result {
        // A wrong password almost always leaves bad padding; otherwise the
        // result is not the DER SEQUENCE a key starts with.
        Ok(Ok(plain)) if plain.first() == Some(&0x30) => Ok(plain),
        Ok(_) => Err(KeyError::BadDecrypt),
        Err(_) => Err("malformed IV in DEK-Info header".into()),
    }
}

fn evp_bytes_to_key(password: &[u8], salt: &[u8], len: usize) -> Vec<u8> {
    let mut key = Vec::with_capacity(len + 16);
    let mut previous: Vec<u8> = Vec::new();
    while key.len() < len {
        let mut md5 = Md5::new();
        md5.update(&previous);
        md5.update(password);
        md5.update(salt);
        previous = md5.finalize().to_vec();
        key.extend_from_slice(&previous);
    }
    key.truncate(len);
    key
}

pub(super) fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

/// The certificates of a `--tlsCAFile`.
pub(super) fn load_ca_file(path: &Path) -> Result<Vec<CertificateDer<'static>>, String> {
    let data = read_file(path)?;
    let blocks = pem_blocks(&data).map_err(|err| format!("Unable to parse {}: {err}", path.display()))?;
    let certs: Vec<CertificateDer<'static>> = blocks
        .into_iter()
        .filter(|b| b.label == "CERTIFICATE" || b.label == "TRUSTED CERTIFICATE")
        .map(|b| CertificateDer::from(b.der))
        .collect();
    if certs.is_empty() {
        return Err(format!("No certificate found in CA file {}", path.display()));
    }
    Ok(certs)
}

/// The revocation lists of a `--tlsCRLFile`: PEM (`X509 CRL` blocks), or a
/// single DER-encoded list.
pub(super) fn load_crl_file(path: &Path) -> Result<Vec<CertificateRevocationListDer<'static>>, String> {
    let data = read_file(path)?;
    if data.first() == Some(&0x30) {
        return Ok(vec![CertificateRevocationListDer::from(data)]);
    }
    let blocks = pem_blocks(&data).map_err(|err| format!("Unable to parse {}: {err}", path.display()))?;
    let crls: Vec<CertificateRevocationListDer<'static>> = blocks
        .into_iter()
        .filter(|b| b.label == "X509 CRL")
        .map(|b| CertificateRevocationListDer::from(b.der))
        .collect();
    if crls.is_empty() {
        return Err(format!("No certificate revocation list found in {}", path.display()));
    }
    Ok(crls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVsbG8h").unwrap(), b"hello!");
        assert_eq!(base64_decode("aGVs\nbG8gd29ybGQ=").unwrap(), b"hello world");
        assert!(base64_decode("a$b=").is_none());
    }

    #[test]
    fn pem_blocks_keep_headers() {
        let pem = b"junk\n-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00112233445566778899AABBCCDDEEFF\n\naGVsbG8=\n-----END RSA PRIVATE KEY-----\n";
        let blocks = pem_blocks(pem).unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].label, "RSA PRIVATE KEY");
        assert_eq!(blocks[0].header("proc-type"), Some("4,ENCRYPTED"));
        assert_eq!(blocks[0].der, b"hello");
        assert!(pem_blocks(b"-----BEGIN X-----\naGVsbG8=\n").is_err());
    }

    // Keys generated by tests/tls/gen-pki.sh (OpenSSL 3); password "secret".
    const PKCS8: &[u8] = include_bytes!("../../tests/tls/fixtures/client.key");
    const PKCS1: &[u8] = include_bytes!("../../tests/tls/fixtures/client-pkcs1.key");
    const SEC1: &[u8] = include_bytes!("../../tests/tls/fixtures/client-ec-sec1.key");

    fn key(pem: &[u8], password: Option<&[u8]>) -> Result<Vec<u8>, KeyError> {
        private_key(&pem_blocks(pem).unwrap(), password).map(|key| key.secret_der().to_vec())
    }

    #[test]
    fn plain_keys() {
        assert!(matches!(private_key(&pem_blocks(PKCS8).unwrap(), None), Ok(PrivateKeyDer::Pkcs8(_))));
        assert!(matches!(private_key(&pem_blocks(PKCS1).unwrap(), None), Ok(PrivateKeyDer::Pkcs1(_))));
        assert!(matches!(private_key(&pem_blocks(SEC1).unwrap(), None), Ok(PrivateKeyDer::Sec1(_))));
        // A password for a key that is not encrypted is ignored, as OpenSSL does.
        assert_eq!(key(PKCS8, Some(b"secret")).unwrap(), key(PKCS8, None).unwrap());
    }

    #[test]
    fn encrypted_pkcs8_key() {
        let pem = include_bytes!("../../tests/tls/fixtures/client-enc-pkcs8.key");
        assert_eq!(key(pem, Some(b"secret")).unwrap(), key(PKCS8, None).unwrap());
        assert_eq!(key(pem, Some(b"wrong")), Err(KeyError::BadDecrypt));
        assert_eq!(key(pem, None), Err(KeyError::NeedsPassword));
    }

    #[test]
    fn traditional_encrypted_keys() {
        let aes = include_bytes!("../../tests/tls/fixtures/client-enc-aes.key");
        let des3 = include_bytes!("../../tests/tls/fixtures/client-enc-des3.key");
        let ec = include_bytes!("../../tests/tls/fixtures/client-enc-ec.key");
        assert_eq!(key(aes, Some(b"secret")).unwrap(), key(PKCS1, None).unwrap());
        assert_eq!(key(des3, Some(b"secret")).unwrap(), key(PKCS1, None).unwrap());
        assert_eq!(key(ec, Some(b"secret")).unwrap(), key(SEC1, None).unwrap());
        assert_eq!(key(aes, Some(b"wrong")), Err(KeyError::BadDecrypt));
        assert_eq!(key(aes, None), Err(KeyError::NeedsPassword));
    }

    #[test]
    fn missing_files_read_like_node() {
        let err = read_file(Path::new("/nonexistent/key.pem")).unwrap_err();
        assert_eq!(err, "ENOENT: no such file or directory, open '/nonexistent/key.pem'");
    }

    #[test]
    fn encrypted_keys_are_detected() {
        assert!(has_encrypted_key(b"-----BEGIN ENCRYPTED PRIVATE KEY-----"));
        assert!(has_encrypted_key(b"Proc-Type: 4,ENCRYPTED"));
        assert!(!has_encrypted_key(b"-----BEGIN PRIVATE KEY-----"));
    }
}
