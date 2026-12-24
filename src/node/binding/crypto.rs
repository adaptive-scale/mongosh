//! `internalBinding('crypto')`: hashes, HMAC, key derivation and random bytes.
//!
//! Ciphers, signatures and asymmetric keys are not included.

use digest::{Digest, KeyInit, Mac};
use hmac::SimpleHmac;
use rquickjs::{Class, Ctx, Exception, Function, IntoJs, Object, Result, TypedArray, Value};

use super::functions;
use crate::{
    js::argument,
    js::number::{to_u32, to_u64, to_usize},
    node::{bytes, encoding::Encoding},
    scheduler::pending,
};

/// The names that `crypto.getHashes()` lists. Other spellings are accepted.
const HASHES: &[&str] = &[
    "md5",
    "ripemd160",
    "sha1",
    "sha224",
    "sha256",
    "sha3-224",
    "sha3-256",
    "sha3-384",
    "sha3-512",
    "sha384",
    "sha512",
    "sha512-224",
    "sha512-256",
];

/// A hash or HMAC that has not been finished.
trait Running {
    fn update(&mut self, data: &[u8]);
    fn finish(&self) -> Vec<u8>;
    fn copy(&self) -> Box<dyn Running>;
}

#[derive(Clone)]
struct Plain<D>(D);

impl<D: Digest + Clone + 'static> Running for Plain<D> {
    fn update(&mut self, data: &[u8]) {
        Digest::update(&mut self.0, data);
    }

    fn finish(&self) -> Vec<u8> {
        self.0.clone().finalize().to_vec()
    }

    fn copy(&self) -> Box<dyn Running> {
        Box::new(self.clone())
    }
}

#[derive(Clone)]
struct Keyed<M>(M);

impl<M: Mac + Clone + 'static> Running for Keyed<M> {
    fn update(&mut self, data: &[u8]) {
        Mac::update(&mut self.0, data);
    }

    fn finish(&self) -> Vec<u8> {
        self.0.clone().finalize().into_bytes().to_vec()
    }

    fn copy(&self) -> Box<dyn Running> {
        Box::new(self.clone())
    }
}

/// Run an expression with `$D` bound to the hash type for a name, or return
/// `None` for an unknown name. OpenSSL ignores case and knows several aliases.
macro_rules! with_hash {
    ($name:expr, $D:ident => $body:expr) => {{
        let name = $name.to_ascii_lowercase();
        let name = name.strip_prefix("rsa-").unwrap_or(&name);
        macro_rules! run {
            ($hash:ty) => {{
                type $D = $hash;
                Some($body)
            }};
        }
        match name {
            "md5" | "ssl3-md5" => run!(md5::Md5),
            "sha1" | "sha-1" | "ssl3-sha1" => run!(sha1::Sha1),
            "sha224" | "sha-224" | "sha2-224" => run!(sha2::Sha224),
            "sha256" | "sha-256" | "sha2-256" => run!(sha2::Sha256),
            "sha384" | "sha-384" | "sha2-384" => run!(sha2::Sha384),
            "sha512" | "sha-512" | "sha2-512" => run!(sha2::Sha512),
            "sha512-224" | "sha-512/224" | "sha512/224" => run!(sha2::Sha512_224),
            "sha512-256" | "sha-512/256" | "sha512/256" => run!(sha2::Sha512_256),
            "sha3-224" => run!(sha3::Sha3_224),
            "sha3-256" => run!(sha3::Sha3_256),
            "sha3-384" => run!(sha3::Sha3_384),
            "sha3-512" => run!(sha3::Sha3_512),
            "ripemd160" | "ripemd" | "rmd160" => run!(ripemd::Ripemd160),
            _ => None,
        }
    }};
}

struct Hasher(Box<dyn Running>);

crate::js::native_class!('static Hasher, Writable);

fn open_hash<'js>(ctx: Ctx<'js>, name: String) -> Result<Option<Class<'js, Hasher>>> {
    let running = with_hash!(name, D => Box::new(Plain(D::new())) as Box<dyn Running>);
    running.map(|running| Class::instance(ctx, Hasher(running))).transpose()
}

fn open_hmac<'js>(ctx: Ctx<'js>, name: String, key: Value<'js>) -> Result<Option<Class<'js, Hasher>>> {
    let running = bytes::read(&key, |key| {
        with_hash!(name, D => {
            let state = SimpleHmac::<D>::new_from_slice(key).expect("HMAC takes keys of any length");
            Box::new(Keyed(state)) as Box<dyn Running>
        })
    })?;
    running.map(|running| Class::instance(ctx, Hasher(running))).transpose()
}

fn copy_hash<'js>(ctx: Ctx<'js>, hasher: Class<'js, Hasher>) -> Result<Class<'js, Hasher>> {
    let copy = hasher.try_borrow()?.0.copy();
    Class::instance(ctx, Hasher(copy))
}

fn update_hash<'js>(hasher: Class<'js, Hasher>, data: Value<'js>, encoding: Value<'js>) -> Result<()> {
    let mut hasher = hasher.try_borrow_mut()?;
    if data.is_string() {
        hasher.0.update(&Encoding::from_name(Some(&encoding)).bytes_of(&data)?);
        return Ok(());
    }
    bytes::read(&data, |data| hasher.0.update(data))
}

fn finish_hash<'js>(ctx: Ctx<'js>, hasher: Class<'js, Hasher>) -> Result<TypedArray<'js, u8>> {
    let result = hasher.try_borrow()?.0.finish();
    bytes::array(&ctx, result)
}

/// The name and message of a failed key derivation.
type Failure = (&'static str, String);
type Derivation = Box<dyn FnOnce() -> std::result::Result<Vec<u8>, Failure> + Send>;

fn invalid_digest(name: &str) -> Failure {
    ("ERR_CRYPTO_INVALID_DIGEST", name.to_owned())
}

/// The arguments of a key derivation.
struct Arguments<'a, 'js> {
    ctx: &'a Ctx<'js>,
    values: &'a [Value<'js>],
}

impl Arguments<'_, '_> {
    fn text(&self, index: usize) -> Result<String> {
        argument(self.ctx, self.values, index).get()
    }

    fn data(&self, index: usize) -> Result<Vec<u8>> {
        bytes::to_vec(&argument(self.ctx, self.values, index))
    }

    fn number(&self, index: usize) -> Result<f64> {
        argument(self.ctx, self.values, index).get()
    }

    fn length(&self, index: usize) -> Result<usize> {
        self.number(index).map(to_usize)
    }
}

fn pbkdf2(arguments: &Arguments<'_, '_>) -> Result<Derivation> {
    let (password, salt, rounds) = (arguments.data(0)?, arguments.data(1)?, to_u32(arguments.number(2)?));
    let (length, hash) = (arguments.length(3)?, arguments.text(4)?);
    Ok(Box::new(move || {
        let mut key = vec![0; length];
        with_hash!(hash, D => {
            pbkdf2::pbkdf2::<SimpleHmac<D>>(&password, &salt, rounds, &mut key).expect("HMAC takes keys of any length");
        })
        .ok_or_else(|| invalid_digest(&hash))?;
        Ok(key)
    }))
}

fn scrypt(arguments: &Arguments<'_, '_>) -> Result<Derivation> {
    let (password, salt) = (arguments.data(0)?, arguments.data(1)?);
    let (cost, block, parallel) = (arguments.number(2)?, arguments.number(3)?, arguments.number(4)?);
    let (memory, length) = (arguments.number(5)?, arguments.length(6)?);
    Ok(Box::new(move || {
        let invalid = |details: &str| ("ERR_CRYPTO_INVALID_SCRYPT_PARAMS", details.to_owned());
        if 128.0 * cost * block > memory {
            return Err(invalid(": error:030000AC:digital envelope routines::memory limit exceeded"));
        }
        if cost < 2.0 || !to_u64(cost).is_power_of_two() {
            return Err(invalid(""));
        }
        let parameters = scrypt::Params::new(to_u64(cost).ilog2().to_le_bytes()[0], to_u32(block), to_u32(parallel))
            .map_err(|_| invalid(""))?;
        let mut key = vec![0; length];
        if length > 0 {
            scrypt::scrypt(&password, &salt, &parameters, &mut key).map_err(|_| invalid(""))?;
        }
        Ok(key)
    }))
}

fn hkdf(arguments: &Arguments<'_, '_>) -> Result<Derivation> {
    let (hash, key, salt) = (arguments.text(0)?, arguments.data(1)?, arguments.data(2)?);
    let (info, length) = (arguments.data(3)?, arguments.length(4)?);
    Ok(Box::new(move || {
        let mut output = vec![0; length];
        with_hash!(hash, D => hkdf::SimpleHkdf::<D>::new(Some(&salt), &key).expand(&info, &mut output))
            .ok_or_else(|| invalid_digest(&hash))?
            .map_err(|_| ("ERR_CRYPTO_INVALID_KEYLEN", String::new()))?;
        Ok(output)
    }))
}

fn random(arguments: &Arguments<'_, '_>) -> Result<Derivation> {
    let length = arguments.length(0)?;
    Ok(Box::new(move || {
        let mut output = vec![0; length];
        fill(&mut output).map_err(|()| ("ERR_CRYPTO_OPERATION_FAILED", String::new()))?;
        Ok(output)
    }))
}

/// Read the arguments of a key derivation. The result needs no JavaScript.
fn prepare<'js>(ctx: &Ctx<'js>, kind: &str, values: &[Value<'js>]) -> Result<Derivation> {
    let arguments = Arguments { ctx, values };
    match kind {
        "pbkdf2" => pbkdf2(&arguments),
        "scrypt" => scrypt(&arguments),
        "hkdf" => hkdf(&arguments),
        "random" => random(&arguments),
        _ => Err(Exception::throw_message(ctx, &format!("crypto operation '{kind}' is not available"))),
    }
}

/// Fill a buffer from the random generator of the system.
fn fill(output: &mut [u8]) -> std::result::Result<(), ()> {
    use ring::rand::{SecureRandom, SystemRandom};
    SystemRandom::new().fill(output).map_err(|_| ())
}

/// The derived bytes, or the parts of an error.
fn result_value<'js>(ctx: &Ctx<'js>, result: std::result::Result<Vec<u8>, Failure>) -> Result<Value<'js>> {
    match result {
        Ok(key) => bytes::array(ctx, key)?.into_js(ctx),
        Err((code, details)) => vec![code.to_owned(), details].into_js(ctx),
    }
}

fn derive<'js>(ctx: Ctx<'js>, kind: String, arguments: Vec<Value<'js>>) -> Result<Value<'js>> {
    let result = prepare(&ctx, &kind, &arguments)?();
    result_value(&ctx, result)
}

fn derive_later<'js>(ctx: Ctx<'js>, kind: String, arguments: Vec<Value<'js>>, callback: Function<'js>) -> Result<()> {
    let work = prepare(&ctx, &kind, &arguments)?;
    pending::spawn_blocking(&ctx, callback, Vec::new(), move || {
        let result = work();
        pending::finish(move |ctx, _| Ok(vec![result_value(ctx, result)?]))
    });
    Ok(())
}

fn random_fill<'js>(ctx: Ctx<'js>, buffer: Value<'js>, offset: usize, length: usize) -> Result<()> {
    bytes::write(&buffer, |target| {
        let range = bytes::range(target.len(), offset, length);
        fill(&mut target[range])
    })?
    .map_err(|()| Exception::throw_message(&ctx, "the system has no random bytes"))
}

fn equal(left: Value<'_>, right: Value<'_>) -> Result<Option<bool>> {
    bytes::read_pair(&left, &right, |left, right| {
        (left.len() == right.len()).then(|| {
            // The time must not depend on where the bytes differ.
            let difference = left.iter().zip(right).fold(0, |all, (left, right)| all | (left ^ right));
            std::hint::black_box(difference) == 0
        })
    })
}

pub(super) fn crypto<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    if crate::tls::fips_mode() {
        // These hashes are not from the validated library.
        return Err(Exception::throw_message(ctx, "The Node.js module 'crypto' is not available in FIPS mode"));
    }
    functions!(ctx, binding;
        "openHash" => open_hash;
        "openHmac" => open_hmac;
        "copyHash" => copy_hash;
        "updateHash" => update_hash;
        "finishHash" => finish_hash;
        "derive" => derive;
        "deriveLater" => derive_later;
        "randomFillSync" => random_fill;
        "equal" => equal;
        "getHashes" => || HASHES.to_vec();
    );
    Ok(())
}
