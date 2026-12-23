//! `ClientEncryption`: explicit encryption and decryption, and data keys.

use mongodb::{
    bson::{spec::BinarySubtype, Bson, Document},
    mongocrypt::{
        self,
        ctx::{Algorithm, CtxBuilder},
    },
};
use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Coerced, Ctx, Error, Object, Result, Value,
};

use super::{crypt_error, invalid_argument, majority, mongo_of, required};
use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    convert::{Conv, Decoding},
    errors::{self, ArgumentType as Arg, ErrorClass},
    handles::Mongo,
    js::{argument, assign, call, hidden, nullish, object, property, thrown_value, truthy, typeof_name},
    native,
};

/// The settings for one value to encrypt.
struct Settings {
    algorithm: Algorithm,
    key_id: Option<Vec<u8>>,
    key_alt_name: Option<String>,
    contention_factor: Option<i64>,
    query_type: Option<String>,
    range: Option<Document>,
    text: Option<Document>,
}

fn algorithm(ctx: &Ctx<'_>, value: Value<'_>) -> Result<Algorithm> {
    let name = value.get::<Coerced<String>>()?.0;
    Ok(match name.as_str() {
        "AEAD_AES_256_CBC_HMAC_SHA_512-Deterministic" => Algorithm::Deterministic,
        "AEAD_AES_256_CBC_HMAC_SHA_512-Random" => Algorithm::Random,
        "Indexed" => Algorithm::Indexed,
        "Unindexed" => Algorithm::Unindexed,
        "Range" => Algorithm::Range,
        "String" => Algorithm::String,
        #[expect(deprecated, reason = "mongosh still accepts the name")]
        "TextPreview" => Algorithm::TextPreview,
        _ => return Err(crypt_error(ctx, format!("unsupported algorithm string \"{name}\""))),
    })
}

/// The value as text if it is a string. The driver ignores other types here.
fn string(value: &Value<'_>) -> Result<Option<String>> {
    value.as_string().map(rquickjs::String::to_string).transpose()
}

impl Settings {
    fn from_js<'js>(conv: &Conv<'js>, options: &Object<'js>) -> Result<Self> {
        let ctx = options.ctx();
        let key_id: Value = options.get("keyId")?;
        let key_id = if truthy(&key_id)? { Some(key_id) } else { None };
        let alt_name: Value = options.get("keyAltName")?;
        let key_alt_name = string(&alt_name)?.filter(|name| !name.is_empty());
        if truthy(&alt_name)? {
            if key_id.is_some() {
                return Err(invalid_argument(ctx, "\"options\" cannot contain both \"keyId\" and \"keyAltName\""));
            }
            if key_alt_name.is_none() {
                let kind = typeof_name(&alt_name);
                let message = format!("\"options.keyAltName\" must be of type string, but was of type {kind}");
                return Err(invalid_argument(ctx, message));
            }
        }
        let document = |name: &str| {
            let value: Value = options.get(name)?;
            if nullish(&value) || !value.is_object() {
                Ok(None)
            } else {
                conv.to_document(&value).map(Some)
            }
        };
        let text = document("stringOptions")?;
        Ok(Self {
            algorithm: algorithm(ctx, options.get("algorithm")?)?,
            key_id: match key_id.map(|id| conv.to_bson_value(&id)).transpose()? {
                Some(Bson::Binary(id)) => Some(id.bytes),
                _ => None,
            },
            key_alt_name,
            contention_factor: contention_factor(&options.get("contentionFactor")?)?,
            query_type: string(&options.get("queryType")?)?,
            range: document("rangeOptions")?,
            text: if text.is_some() { text } else { document("textOptions")? },
        })
    }

    fn apply(self, mut builder: CtxBuilder) -> mongocrypt::error::Result<CtxBuilder> {
        if let Some(id) = &self.key_id {
            builder = builder.key_id(id)?;
        }
        if let Some(name) = &self.key_alt_name {
            builder = builder.key_alt_name(name)?;
        }
        builder = builder.algorithm(self.algorithm)?;
        if let Some(factor) = self.contention_factor {
            builder = builder.contention_factor(factor)?;
        }
        if let Some(kind) = &self.query_type {
            builder = builder.query_type(kind)?;
        }
        if let Some(range) = self.range {
            builder = builder.algorithm_range(range)?;
        }
        if let Some(text) = self.text {
            builder = builder.algorithm_text(text)?;
        }
        Ok(builder)
    }
}

/// The driver reads numbers and bigints, and ignores the BSON classes.
fn contention_factor(value: &Value<'_>) -> Result<Option<i64>> {
    match value.as_big_int() {
        Some(number) => number.clone().to_i64().map(Some),
        #[expect(clippy::cast_possible_truncation, reason = "the driver truncates it as well")]
        None => Ok(value.as_number().map(|number| number as i64)),
    }
}

/// Run an operation whose result has the field `v`.
fn run<'js>(
    client: &Object<'js>,
    conv: &Conv<'js>,
    build: impl FnOnce(CtxBuilder) -> mongocrypt::error::Result<mongocrypt::ctx::Ctx>,
) -> Result<Value<'js>> {
    let mongo = mongo_of(client)?;
    let result = native::encryption_run(client.ctx(), mongo.client(), &required(&mongo)?.options, build)?;
    conv.to_js(result.get("v").unwrap_or(&Bson::Null))
}

fn encrypt<'js>(This(client): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = client.ctx();
    let given = argument(ctx, &args, 2);
    let options = object!(ctx; "keyId" => argument(ctx, &args, 0));
    let options = if given.is_object() && !given.is_function() {
        assign(ctx, (options, given))?
    } else {
        options.set("algorithm", given)?;
        options
    };
    errors::require_arguments(ctx, &args, "ClientEncryption", "encrypt", 2)?;
    let conv = Conv::new(ctx)?;
    let value = conv.to_raw_value(&argument(ctx, &args, 1))?;
    let settings = Settings::from_js(&conv, &options)?;
    run(&client, &conv, |builder| settings.apply(builder)?.build_explicit_encrypt(value))
}

fn encrypt_expression<'js>(This(client): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = client.ctx();
    errors::require_arguments(ctx, &args, "ClientEncryption", "encryptExpression", 3)?;
    let conv = Conv::new(ctx)?;
    let expression = conv.to_raw_document(&argument(ctx, &args, 1))?;
    let options = assign(ctx, (object!(ctx; "keyId" => argument(ctx, &args, 0)), argument(ctx, &args, 2)))?;
    let settings = Settings::from_js(&conv, &options)?;
    run(&client, &conv, |builder| settings.apply(builder)?.build_explicit_encrypt_expression(expression))
}

fn decrypt<'js>(This(client): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = client.ctx();
    let value = errors::required_first(ctx, &args, "ClientEncryption", "decrypt")?;
    let conv = Conv::new(ctx)?;
    let Bson::Binary(encrypted) = conv.to_bson_value(&value)? else {
        return Err(crypt_error(ctx, "invalid msg, 'v' must contain a binary"));
    };
    if encrypted.subtype != BinarySubtype::Encrypted {
        let subtype = u8::from(encrypted.subtype);
        return Err(crypt_error(ctx, format!("decryption expected BSON binary subtype 6, got {subtype}")));
    }
    // Unlike query results, the driver returns 64-bit integers as numbers here.
    let conv = conv.with_decoding(Decoding::PROMOTED_LONGS);
    run(&client, &conv, |builder| builder.build_explicit_decrypt(&encrypted.bytes))
}

fn alternative_names<'js>(ctx: &Ctx<'js>, given: &Value<'js>) -> Result<Vec<String>> {
    if !truthy(given)? {
        return Ok(Vec::new());
    }
    let invalid = |found: String| {
        invalid_argument(ctx, format!("Option \"keyAltNames\" must be an array of strings, but {found}"))
    };
    let Some(list) = given.as_array() else {
        return Err(invalid(format!("was of type {}.", typeof_name(given))));
    };
    let name = |(index, name): (usize, Result<Value<'js>>)| {
        let name = name?;
        string(&name)?.ok_or_else(|| invalid(format!("item at index {index} was of type {}", typeof_name(&name))))
    };
    list.iter::<Value>().enumerate().map(name).collect()
}

fn key_material<'js>(conv: &Conv<'js>, given: &Value<'js>) -> Result<Option<Vec<u8>>> {
    if !truthy(given)? {
        return Ok(None);
    }
    match conv.to_bson_value(given)? {
        Bson::Binary(material) => Ok(Some(material.bytes)),
        _ => Err(crypt_error(given.ctx(), "keyMaterial must have field 'keyMaterial' of type binary")),
    }
}

/// Create a data key, store it in the key vault and return its ID.
pub(super) fn create_data_key<'js>(
    client: &Object<'js>,
    provider: Value<'js>,
    options: &Value<'js>,
) -> Result<Value<'js>> {
    let ctx = client.ctx();
    let conv = Conv::new(ctx)?;
    let names = alternative_names(ctx, &property(options, "keyAltNames")?)?;
    let material = key_material(&conv, &property(options, "keyMaterial")?)?;
    let master_key: Value = property(options, "masterKey")?;
    let mut master_key =
        conv.to_document(assign(ctx, (object!(ctx; "provider" => provider), master_key))?.as_value())?;

    let mongo = mongo_of(client)?;
    let encryption = required(&mongo)?;
    if let Some(endpoint) = &encryption.options.aws_endpoint {
        if master_key.get_str("provider") == Ok("aws") && !master_key.contains_key("endpoint") {
            master_key.insert("endpoint", endpoint);
        }
    }
    let key = native::encryption_run(ctx, mongo.client(), &encryption.options, |mut builder| {
        builder = builder.key_encryption_key(&master_key)?;
        for name in &names {
            builder = builder.key_alt_name(name)?;
        }
        if let Some(material) = &material {
            builder = builder.key_material(material)?;
        }
        builder.build_datakey()
    })?;
    let key: Object = conv.document_to_js(&key)?.get()?;
    let id = key.get("_id")?;
    let keys = encryption.data_keys(&mongo)?;
    call::<Value>(&keys, "insertOne", (key, majority(ctx)?))?;
    Ok(id)
}

/// Report a failure together with the fields, which can already have new keys.
fn collection_error<'js>(cause: Value<'js>, class: ErrorClass, action: &str, fields: &Object<'js>) -> Error {
    let ctx = fields.ctx();
    let build = || {
        let message = property::<Coerced<String>>(&cause, "message")?.0;
        let error = errors::construct(ctx, class, (format!("{action}: {message}"),))?;
        error.set("encryptedFields", fields.clone())?;
        error.prop("cause", Property::from(cause.clone()).writable().configurable())?;
        Ok(error)
    };
    build().map_or_else(|error| error, |error| ctx.throw(error.into_value()))
}

/// Create a data key for every field without one. Like the driver, this goes on
/// after a failure and returns the first one together with the fields.
fn add_missing_keys<'js>(
    client: &Object<'js>,
    provider: &Value<'js>,
    options: &Value<'js>,
    fields: &Array<'js>,
) -> Result<(Array<'js>, Option<Value<'js>>)> {
    let ctx = client.ctx();
    let completed = Array::new(ctx.clone())?;
    let mut failure = None;
    for (index, field) in fields.iter::<Value>().enumerate() {
        let mut field = field?;
        if field.is_object() && nullish(&property(&field, "keyId")?) {
            match create_data_key(client, provider.clone(), options) {
                Ok(id) => {
                    let key = object!(ctx; "keyId" => id);
                    field = assign(ctx, (Object::new(ctx.clone())?, field, key))?.into_value();
                }
                Err(error) => {
                    let error = thrown_value(ctx, error);
                    failure.get_or_insert(error);
                }
            }
        }
        completed.set(index, field)?;
    }
    Ok((completed, failure))
}

pub(crate) fn create_encrypted_collection<'js>(
    client: &Object<'js>,
    db: Value<'js>,
    name: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = client.ctx();
    for (value, expected) in [(&db, Arg::String), (&name, Arg::String), (&options, Arg::Object)] {
        // mongosh checks each argument on its own, so its message always names position 0.
        errors::validate_argument(value, &[expected], 0, "ClientEncryption.createEncryptedCollection")?;
    }
    for key in ["provider", "createCollectionOptions"] {
        if property::<Value>(&options, key)?.is_undefined() {
            return Err(errors::invalid(ctx, format!("Missing required property: \"{key}\"")));
        }
    }
    let collection_options: Value = property(&options, "createCollectionOptions")?;
    let fields: Value = property(&collection_options, "encryptedFields")?;
    let fields = assign(ctx, (Object::new(ctx.clone())?, fields))?;
    if let Some(list) = fields.get::<_, Value>("fields")?.as_array() {
        let key_options = object!(ctx; "masterKey" => property::<Value>(&options, "masterKey")?);
        let (completed, failure) =
            add_missing_keys(client, &property(&options, "provider")?, key_options.as_value(), list)?;
        fields.set("fields", completed)?;
        if let Some(cause) = failure {
            let action = "Unable to complete creating data keys";
            return Err(collection_error(cause, ErrorClass::MongoCryptCreateDataKeyError, action, &fields));
        }
    }
    let db = mongo_of(client)?.database(&db.get::<String>()?)?;
    let name: String = name.get()?;
    let collection_options = assign(
        ctx,
        (Object::new(ctx.clone())?, collection_options, object!(ctx; "encryptedFields" => fields.clone())),
    )?;
    call::<Value>(&db, "createCollection", (name.as_str(), collection_options)).map_err(|error| {
        let class = ErrorClass::MongoCryptCreateEncryptedCollectionError;
        collection_error(thrown_value(ctx, error), class, "Unable to create collection", &fields)
    })?;
    Ok(object!(ctx; "collection" => db.collection(&name)?, "encryptedFields" => fields))
}

pub(super) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let title = "The ClientEncryption object for the current database collection.";
    let mut class = ClassBuilder::new(ctx, ShellClass::ClientEncryption, title)?.docs(super::DOCUMENTATION);
    class.printable(|This(client): This<Object<'js>>| -> Result<String> {
        Ok(format!("ClientEncryption class for {}", mongo_of(&client)?.redacted_uri()))
    })?;
    crate::js::methods! { in class;
        "encrypt"(3) => encrypt, "Encrypts a value with the given data key and algorithm.";
        "decrypt"(1) => decrypt, "Decrypts a value that was encrypted with a key from the key vault.";
        "encryptExpression"(3) => encrypt_expression, "Encrypts a query for a range of values.";
        "createEncryptedCollection"(3) => |This(client): This<Object<'js>>, Rest(args): Rest<Value<'js>>| {
            let ctx = client.ctx();
            create_encrypted_collection(&client, argument(ctx, &args, 0), argument(ctx, &args, 1), argument(ctx, &args, 2))
        }, "Creates a collection with encrypted fields, and a data key for each field without one.";
    }
    class
        .finish(1, |ctx: Ctx<'js>, mongo: Mongo<'js>| -> Result<Object<'js>> {
            let encryption = required(&mongo)?;
            if encryption.options.key_vault_namespace.is_none() {
                return Err(invalid_argument(&ctx, "Missing required option `keyVaultNamespace`"));
            }
            native::prepare_encryption(&ctx, mongo.client(), &encryption.options)?;
            let client = Object::new(ctx)?;
            hidden(&client, "_mongo", mongo)?;
            Ok(client)
        })
        .map(drop)
}
