//! The encryption options that a script passes to `Mongo()`.

use mongodb::{bson::Bson, mongocrypt::ctx::KmsProvider, options::TlsOptions};
use rquickjs::{Coerced, Ctx, Exception, Object, Result, Value};

use crate::{
    convert::Conv,
    errors::{self, ErrorClass},
    handles::Mongo,
    js::{nullish, property, truthy},
    native::EncryptionOptions,
    tls,
};

const NAMES: &[&str] = &[
    "keyVaultClient",
    "keyVaultNamespace",
    "kmsProviders",
    "schemaMap",
    "bypassAutoEncryption",
    "tlsOptions",
    "bypassQueryAnalysis",
    "encryptedFieldsMap",
];

pub(super) fn parse<'js>(ctx: &Ctx<'js>, input: &Value<'js>) -> Result<(EncryptionOptions, Option<Mongo<'js>>)> {
    let get = |name: &str| property::<Value>(input, name);
    let explicit_only = get("explicitEncryptionOnly")?;
    if !explicit_only.is_undefined() && !get("schemaMap")?.is_undefined() {
        return Err(errors::invalid(ctx, "explicitEncryptionOnly and schemaMap are mutually exclusive"));
    }
    for name in ["keyVaultNamespace", "kmsProviders"] {
        if get(name)?.is_undefined() {
            return Err(errors::invalid(ctx, format!("Missing required property: \"{name}\"")));
        }
    }
    for name in input.as_object().into_iter().flat_map(Object::keys::<String>) {
        let name = name?;
        let known = NAMES.contains(&name.as_str()) || name == "explicitEncryptionOnly" && !explicit_only.is_undefined();
        if !known {
            let message = format!("Unrecognized FLE Client Option {name}");
            return Err(errors::thrown(ctx, ErrorClass::MongoshInvalidInputError, message));
        }
    }

    let conv = Conv::new(ctx)?;
    let document = |name: &str| {
        let value = get(name)?;
        if truthy(&value)? {
            conv.to_document(&value).map(Some)
        } else {
            Ok(None)
        }
    };
    let key_vault_client = Mongo::find(get("keyVaultClient")?);
    let options = EncryptionOptions {
        key_vault_namespace: Some(get("keyVaultNamespace")?.get::<Coerced<String>>()?.0),
        key_vault_client: key_vault_client.as_ref().map(Mongo::client),
        kms_providers: kms_providers(ctx, &conv, &get("kmsProviders")?, &get("tlsOptions")?)?,
        schema_map: document("schemaMap")?,
        encrypted_fields_map: document("encryptedFieldsMap")?,
        bypass_auto_encryption: truthy(&get("bypassAutoEncryption")?)?,
        bypass_query_analysis: truthy(&get("bypassQueryAnalysis")?)?,
        explicit_only: truthy(&explicit_only)?,
        aws_endpoint: None,
        crypt_shared_path: crate::settings::startup(ctx).crypt_shared_path.clone(),
    };
    Ok((options, key_vault_client))
}

fn kms_providers<'js>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    providers: &Value<'js>,
    tls_options: &Value<'js>,
) -> Result<Vec<(KmsProvider, mongodb::bson::Document, Option<TlsOptions>)>> {
    let mut list = Vec::new();
    for (name, credentials) in conv.to_document(providers)? {
        let tls = tls_settings(ctx, &name, &property(tls_options, &name)?)?;
        let Bson::Document(credentials) = credentials else {
            return Err(Exception::throw_type(ctx, &format!("Expected a document for the KMS provider `{name}`")));
        };
        list.push((KmsProvider::from_string(&name), credentials, Some(tls)));
    }
    Ok(list)
}

/// The TLS options of the connections to one KMS provider.
fn tls_settings<'js>(ctx: &Ctx<'js>, provider: &str, options: &Value<'js>) -> Result<TlsOptions> {
    for name in ["tlsInsecure", "tlsAllowInvalidCertificates", "tlsAllowInvalidHostnames"] {
        if !property::<Value>(options, name)?.is_undefined() {
            return Err(super::crypt_error(ctx, format!("Insecure TLS options prohibited for {provider}: {name}")));
        }
    }
    let text = |name: &str| -> Result<Option<String>> {
        let value: Value = property(options, name)?;
        if nullish(&value) {
            return Ok(None);
        }
        Ok(Some(value.get::<Coerced<String>>()?.0))
    };
    let settings = tls::Settings {
        ca_file: text("tlsCAFile")?.map(Into::into),
        cert_key_file: text("tlsCertificateKeyFile")?.map(Into::into),
        cert_key_password: text("tlsCertificateKeyFilePassword")?.map(String::into_bytes),
        ..tls::Settings::default()
    };
    tls::driver_options(&settings).map_err(|message| crate::native::tls_setup_error(ctx, &message))
}
