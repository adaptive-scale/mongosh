//! Client-side field level encryption in the driver.

use std::rc::Rc;

use mongodb::{
    bson::{doc, Document},
    client_encryption::ClientEncryption,
    error::{Error as MongoError, ErrorKind},
    mongocrypt::{
        self,
        ctx::{Ctx as CryptContext, CtxBuilder, KmsProvider},
    },
    options::{ClientOptions, TlsOptions},
    Client, Namespace,
};
use rquickjs::{Constructor, Ctx, Exception, Object, Result as JsResult};

use super::{client_for, drive, throw_driver_error, ClientId, STATE};
use crate::{
    convert::Conv,
    errors::{self, ErrorClass},
    js::Builtin,
};

const DEFAULT_KEY_VAULT: &str = "admin.datakeys";
const MISSING_ANALYZER: &str = "Automatic encryption needs the crypt_shared library or `mongocryptd` from MongoDB. Name the library with --cryptSharedLibPath, or make sure that `mongocryptd` is in your PATH";

/// How a connection encrypts and decrypts fields.
#[derive(Clone, Default)]
pub(crate) struct EncryptionOptions {
    pub key_vault_namespace: Option<String>,
    /// The connection with the key vault, unless it is the encrypted connection itself.
    pub key_vault_client: Option<ClientId>,
    pub kms_providers: Vec<(KmsProvider, Document, Option<TlsOptions>)>,
    pub schema_map: Option<Document>,
    pub encrypted_fields_map: Option<Document>,
    pub bypass_auto_encryption: bool,
    pub bypass_query_analysis: bool,
    /// Encrypt and decrypt only when a script asks for it.
    pub explicit_only: bool,
    /// Where the key management service of AWS is, for data keys that do not say so.
    pub aws_endpoint: Option<String>,
    pub crypt_shared_path: Option<String>,
}

impl EncryptionOptions {
    fn namespace(&self) -> Namespace {
        let name = self.key_vault_namespace.as_deref().unwrap_or(DEFAULT_KEY_VAULT);
        let (db, collection) = name.split_once('.').unwrap_or((name, ""));
        Namespace::new(db, collection)
    }

    /// Whether the client reads the queries of the script to find what to encrypt.
    fn analyzes_queries(&self) -> bool {
        !self.bypass_auto_encryption && !self.bypass_query_analysis
    }
}

/// The documents of a map from namespaces to schemas or encrypted fields.
fn by_namespace(map: &Option<Document>) -> Vec<(String, Document)> {
    let entries = map.iter().flatten();
    entries.filter_map(|(name, value)| Some((name.clone(), value.as_document()?.clone()))).collect()
}

pub(super) enum ConnectError {
    Driver(MongoError),
    /// The server is neither Enterprise nor Atlas.
    Unavailable,
    /// The program that analyzes queries is not installed.
    MissingAnalyzer,
    NoKmsProvider,
}

impl From<MongoError> for ConnectError {
    fn from(error: MongoError) -> Self {
        Self::Driver(error)
    }
}

impl ConnectError {
    pub(super) fn throw<'js>(self, ctx: &Ctx<'js>, conv: &Conv<'js>) -> rquickjs::Error {
        match self {
            Self::Driver(error) => setup_error(ctx, conv, error),
            Self::NoKmsProvider => Exception::throw_type(ctx, "no kms provider set"),
            Self::MissingAnalyzer => errors::thrown(ctx, ErrorClass::MongoRuntimeError, MISSING_ANALYZER),
            Self::Unavailable => {
                let message = "Automatic encryption is only available with Atlas and MongoDB Enterprise";
                let error = Builtin::Error
                    .get::<Constructor>(ctx)
                    .and_then(|constructor| constructor.construct::<_, Object>((message,)));
                error.map_or_else(|error| error, |error| ctx.throw(error.into_value()))
            }
        }
    }
}

/// Invalid options are a TypeError in the Node.js binding of libmongocrypt.
fn setup_error<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, error: MongoError) -> rquickjs::Error {
    match error.kind.as_ref() {
        ErrorKind::Encryption(error) => Exception::throw_type(ctx, error.message.as_deref().unwrap_or_default()),
        _ => throw_driver_error(ctx, conv, error),
    }
}

/// Create a client that encrypts and decrypts on its own.
pub(super) async fn encrypted_client(
    options: ClientOptions,
    encryption: &EncryptionOptions,
    key_vault: Option<Client>,
) -> Result<Client, ConnectError> {
    if encryption.kms_providers.is_empty() {
        return Err(ConnectError::NoKmsProvider);
    }
    if encryption.analyzes_queries() {
        let mut probe = options.clone();
        probe.server_api = None;
        probe.sdam_event_handler = None;
        let probe = Client::with_options(probe)?;
        let info = probe.database("admin").run_command(doc! { "buildInfo": 1 }).await;
        probe.shutdown().await;
        let info = info?;
        let enterprise = info.get_array("modules").is_ok_and(|modules| modules.contains(&"enterprise".into()))
            || info.get_str("gitVersion").is_ok_and(|version| version.contains("enterprise"));
        if !enterprise {
            return Err(ConnectError::Unavailable);
        }
    }
    let library = encryption.crypt_shared_path.as_ref().map(|path| doc! { "cryptSharedLibPath": path });
    let client = Client::encrypted_builder(options, encryption.namespace(), encryption.kms_providers.clone())?
        .key_vault_client(key_vault)
        .schema_map(by_namespace(&encryption.schema_map))
        .encrypted_fields_map(by_namespace(&encryption.encrypted_fields_map))
        .bypass_auto_encryption(encryption.bypass_auto_encryption)
        .bypass_query_analysis(encryption.bypass_query_analysis)
        .extra_options(library)
        .build()
        .await;
    client.map_err(|error| match error.kind.as_ref() {
        // The driver starts `mongocryptd` when it finds no library.
        ErrorKind::Io(error) if error.kind() == std::io::ErrorKind::NotFound => ConnectError::MissingAnalyzer,
        _ => ConnectError::Driver(error),
    })
}

fn client_encryption(ctx: &Ctx<'_>, id: ClientId, options: &EncryptionOptions) -> JsResult<Rc<ClientEncryption>> {
    let existing = STATE.with(|state| state.borrow().clients.get(&id)?.encryption.clone());
    if let Some(encryption) = existing {
        return Ok(encryption);
    }
    let key_vault = client_for(ctx, options.key_vault_client.unwrap_or(id))?;
    let encryption = if options.kms_providers.is_empty() {
        Err(ConnectError::NoKmsProvider)
    } else {
        let _runtime = crate::runtime::shared().enter();
        ClientEncryption::new(key_vault, options.namespace(), options.kms_providers.clone()).map_err(Into::into)
    };
    let conv = Conv::new(ctx)?;
    let encryption = Rc::new(encryption.map_err(|error| error.throw(ctx, &conv))?);
    STATE.with(|state| {
        if let Some(entry) = state.borrow_mut().clients.get_mut(&id) {
            entry.encryption = Some(encryption.clone());
        }
    });
    Ok(encryption)
}

/// Check the options for explicit encryption.
pub(crate) fn prepare_encryption(ctx: &Ctx<'_>, id: ClientId, options: &EncryptionOptions) -> JsResult<()> {
    client_encryption(ctx, id, options).map(drop)
}

/// Run an operation of libmongocrypt.
pub(crate) fn encryption_run(
    ctx: &Ctx<'_>,
    id: ClientId,
    options: &EncryptionOptions,
    build: impl FnOnce(CtxBuilder) -> mongocrypt::error::Result<CryptContext>,
) -> JsResult<Document> {
    let encryption = client_encryption(ctx, id, options)?;
    let conv = Conv::new(ctx)?;
    let result = drive(ctx, &conv, encryption.run(build))?;
    result.to_document().map_err(|error| Exception::throw_message(ctx, &error.to_string()))
}
