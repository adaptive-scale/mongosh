//! Client-side field level encryption: the options of a connection, and the
//! `ClientEncryption` and `KeyVault` objects.

use std::cell::RefCell;

use rquickjs::{
    class::{Trace, Tracer},
    Ctx, Error, Object, Result, Value,
};

use crate::{
    classes::ShellClass,
    errors::{self, ErrorClass, ErrorCode},
    handles::{Collection, Mongo},
    js::{call, object},
    native::EncryptionOptions,
};

mod client;
mod key_vault;
mod options;
mod state_collections;

/// The manual page on client-side field level encryption.
const DOCUMENTATION: &str = "https://mongodb.com/docs/manual/core/security-client-side-encryption/";

pub(crate) use client::create_encrypted_collection;
pub(crate) use state_collections::{create_collection, drop_state_collections};

/// The cryptography for encryption is not FIPS-validated.
pub(crate) fn available() -> std::result::Result<(), &'static str> {
    if crate::tls::fips_mode() {
        return Err("Client-side field level encryption is not available in FIPS mode");
    }
    Ok(())
}

/// The encryption of one connection.
pub(crate) struct Encryption<'js> {
    pub(crate) options: EncryptionOptions,
    key_vault_client: Option<Mongo<'js>>,
    client: RefCell<Option<Object<'js>>>,
    key_vault: RefCell<Option<Object<'js>>>,
}

impl<'js> Trace<'js> for Encryption<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.key_vault_client.trace(tracer);
        self.client.borrow().trace(tracer);
        self.key_vault.borrow().trace(tracer);
    }
}

impl<'js> From<EncryptionOptions> for Encryption<'js> {
    fn from(options: EncryptionOptions) -> Self {
        Self { options, key_vault_client: None, client: RefCell::default(), key_vault: RefCell::default() }
    }
}

impl<'js> Encryption<'js> {
    /// The second argument of `Mongo()`.
    pub(crate) fn from_js(ctx: &Ctx<'js>, value: &Value<'js>) -> Result<Self> {
        let (options, key_vault_client) = options::parse(ctx, value)?;
        available().map_err(|message| rquickjs::Exception::throw_message(ctx, message))?;
        Ok(Self { key_vault_client, ..options.into() })
    }

    /// The collection that `ClientEncryption` keeps data keys in.
    fn data_keys(&self, mongo: &Mongo<'js>) -> Result<Collection<'js>> {
        let mongo = self.key_vault_client.as_ref().unwrap_or(mongo);
        let namespace = self.options.key_vault_namespace.as_deref().unwrap_or_default();
        let (db, collection) = namespace.split_once('.').unwrap_or((namespace, ""));
        mongo.database(db)?.collection(collection)
    }
}

/// The encryption of a connection that a `ClientEncryption` belongs to.
fn required<'js>(mongo: &Mongo<'js>) -> Result<std::rc::Rc<Encryption<'js>>> {
    mongo.encryption().ok_or_else(|| {
        errors::coded(
            mongo.ctx(),
            ErrorClass::MongoshInvalidInputError,
            ErrorCode::NotUsingEncryption,
            "Cannot call getClientEncryption() without field-level encryption options",
        )
    })
}

/// The object that an accessor of the connection creates on its first call.
fn cached<'js>(
    slot: &RefCell<Option<Object<'js>>>,
    create: impl FnOnce() -> Result<Object<'js>>,
) -> Result<Object<'js>> {
    if let Some(existing) = &*slot.borrow() {
        return Ok(existing.clone());
    }
    let created = create()?;
    slot.replace(Some(created.clone()));
    Ok(created)
}

pub(crate) fn client_encryption<'js>(mongo: &Mongo<'js>) -> Result<Object<'js>> {
    let encryption = required(mongo)?;
    cached(&encryption.client, || ShellClass::ClientEncryption.construct(mongo.ctx(), (mongo.clone(),)))
}

pub(crate) fn key_vault<'js>(mongo: &Mongo<'js>) -> Result<Object<'js>> {
    let encryption = required(mongo)?;
    cached(&encryption.key_vault, || {
        let client = client_encryption(mongo)?;
        let vault = ShellClass::KeyVault.construct(mongo.ctx(), (client,))?;
        key_vault::create_index(&vault)?;
        Ok(vault)
    })
}

/// The connection behind a `ClientEncryption` or `KeyVault`.
fn mongo_of<'js>(object: &Object<'js>) -> Result<Mongo<'js>> {
    object.get("_mongo")
}

fn crypt_error(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    errors::thrown(ctx, ErrorClass::MongoCryptError, message)
}

fn invalid_argument(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    errors::thrown(ctx, ErrorClass::MongoCryptInvalidArgumentError, message)
}

/// The driver writes to the key vault with this concern.
fn majority<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    Ok(object!(ctx; "writeConcern" => object!(ctx; "w" => "majority")))
}

fn update_key<'js>(vault: &Object<'js>, id: Value<'js>, update: Value<'js>) -> Result<Value<'js>> {
    let ctx = vault.ctx();
    let mongo = mongo_of(vault)?;
    let keys = required(&mongo)?.data_keys(&mongo)?;
    call(&keys, "findOneAndUpdate", (object!(ctx; "_id" => id), update, majority(ctx)?))
}

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    client::register(ctx)?;
    key_vault::register(ctx)
}
