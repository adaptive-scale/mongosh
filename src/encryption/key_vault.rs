//! `KeyVault`: the data keys of an encrypted connection.

use mongodb::bson::Bson;
use rquickjs::{
    function::{Opt, Rest, This},
    Array, Ctx, Object, Result, Value,
};

use super::{majority, mongo_of, required, update_key};
use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    convert::Conv,
    errors::{self, ArgumentType as Arg, ErrorClass, ErrorCode},
    handles::Collection,
    js::{argument, assign, call, object, property, thrown_value, truthy},
    native,
};

/// The key vault collection on the encrypted connection itself.
fn key_collection<'js>(vault: &Object<'js>) -> Result<Collection<'js>> {
    vault.get("_keyColl")
}

/// The collection that data keys are written to.
fn data_keys<'js>(vault: &Object<'js>) -> Result<Collection<'js>> {
    let mongo = mongo_of(vault)?;
    required(&mongo)?.data_keys(&mongo)
}

fn has_name_index(keys: &Collection<'_>) -> Result<bool> {
    for key in call::<Array>(keys, "getIndexKeys", ())?.iter::<Object>() {
        if truthy(&key?.get("keyAltNames")?)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Make the alternative names of the keys unique.
pub(super) fn create_index(vault: &Object<'_>) -> Result<()> {
    let ctx = vault.ctx();
    let keys = key_collection(vault)?;
    match has_name_index(&keys) {
        Ok(true) => return Ok(()),
        Ok(false) => {}
        // The collection may not exist yet.
        Err(error) => drop(thrown_value(ctx, error)),
    }
    let create = || -> Result<()> {
        // Older shells left empty lists of names behind, which the index would reject.
        let empty = object!(ctx; "keyAltNames" => object!(ctx; "$size" => 0));
        let update = object!(ctx; "$unset" => object!(ctx; "keyAltNames" => ""),
            "$currentDate" => object!(ctx; "updateDate" => true));
        call::<Value>(&keys, "updateMany", (empty, update))?;
        let filter = object!(ctx; "keyAltNames" => object!(ctx; "$exists" => true));
        let options = object!(ctx; "unique" => true, "partialFilterExpression" => filter);
        call::<Value>(&keys, "createIndex", (object!(ctx; "keyAltNames" => 1), options)).map(drop)
    };
    if let Err(error) = create() {
        let error = thrown_value(ctx, error);
        let message: String = property(&error, "message")?;
        let text = format!("Warning: Creating 'keyAltNames' index on '{}' failed: {message}", keys.full_name());
        crate::warnings::once(ctx, text);
    }
    Ok(())
}

fn is_plain_object(value: &Value<'_>) -> bool {
    value.is_object() && !value.is_array() && !value.is_function()
}

fn create_key<'js>(This(vault): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = vault.ctx();
    let provider = errors::required_first(ctx, &args, "KeyVault", "createKey")?;
    let second = argument(ctx, &args, 1);
    let names = argument(ctx, &args, 2);
    let is_local = provider.as_string().is_some_and(|name| name.to_string().is_ok_and(|name| name == "local"));
    let options = Object::new(ctx.clone())?;
    if is_plain_object(&second) {
        let object = second.as_object().expect("checked above");
        let mut is_options = false;
        for name in ["masterKey", "keyAltNames", "keyMaterial"] {
            is_options |= object.contains_key(name)?;
        }
        if is_options {
            for name in ["masterKey", "keyAltNames", "keyMaterial"] {
                options.set(name, object.get::<_, Value>(name)?)?;
            }
        } else {
            options.set("masterKey", second.clone())?;
        }
    } else if let Some(text) = second.as_string() {
        // The legacy shell required an empty master key here.
        if !is_local || !text.to_string()?.is_empty() {
            return Err(errors::coded(
                ctx,
                ErrorClass::MongoshInvalidInputError,
                ErrorCode::Deprecated,
                "KeyVault.createKey does not support providing masterKey as string anymore. For AWS please use createKey(\"aws\", { region: ..., key: ... })",
            ));
        }
    } else if second.is_array() {
        if !is_local {
            return Err(errors::invalid(
                ctx,
                "KeyVault.createKey requires masterKey to be given as second argument if KMS is not local",
            ));
        }
        if truthy(&names)? {
            return Err(errors::invalid(ctx, "KeyVault.createKey was supplied with an array for the masterKey and keyAltNames - either specify keyAltNames as second argument or set undefined for masterKey"));
        }
        options.set("keyAltNames", second)?;
    }
    if truthy(&names)? {
        options.set("keyAltNames", names)?;
    }
    super::client::create_data_key(&vault.get("_clientEncryption")?, provider, options.as_value())
}

fn find_key<'js>(vault: &Object<'js>, filter: Object<'js>) -> Result<Value<'js>> {
    let keys = key_collection(vault)?;
    let cursor: Object = call(&keys, "find", (filter,))?;
    call(&call::<Object>(&cursor, "limit", (1,))?, "next", ())
}

fn get_key<'js>(This(vault): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = vault.ctx();
    let id = errors::required_first(ctx, &args, "KeyVault", "getKey")?;
    find_key(&vault, object!(ctx; "_id" => id))
}

fn get_key_by_name<'js>(This(vault): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = vault.ctx();
    errors::validate_arguments(ctx, &args, &[&[Arg::String]], "KeyVault.getKeyByAltName")?;
    find_key(&vault, object!(ctx; "keyAltNames" => argument(ctx, &args, 0)))
}

fn get_keys<'js>(This(vault): This<Object<'js>>) -> Result<Object<'js>> {
    let ctx = vault.ctx();
    let options = object!(ctx; "readConcern" => object!(ctx; "level" => "majority"));
    let keys = data_keys(&vault)?;
    call(&keys, "find", (Object::new(ctx.clone())?, Value::new_undefined(ctx.clone()), options))
}

fn delete_key<'js>(This(vault): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = vault.ctx();
    let id = errors::required_first(ctx, &args, "KeyVault", "deleteKey")?;
    let keys = data_keys(&vault)?;
    call(&keys, "deleteOne", (object!(ctx; "_id" => id), majority(ctx)?))
}

fn add_name<'js>(This(vault): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = vault.ctx();
    errors::validate_arguments(ctx, &args, &[&[Arg::Any], &[Arg::String]], "KeyVault.addKeyAlternateName")?;
    let update = object!(ctx; "$addToSet" => object!(ctx; "keyAltNames" => argument(ctx, &args, 1)));
    update_key(&vault, argument(ctx, &args, 0), update.into_value())
}

fn remove_name<'js>(This(vault): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = vault.ctx();
    errors::validate_arguments(ctx, &args, &[&[Arg::Any], &[Arg::String]], "KeyVault.removeKeyAlternateName")?;
    let name = argument(ctx, &args, 1);
    let list = |items: Vec<Value<'js>>| -> Result<Array<'js>> {
        let array = Array::new(ctx.clone())?;
        for (index, item) in items.into_iter().enumerate() {
            array.set(index, item)?;
        }
        Ok(array)
    };
    let text = |text: &str| rquickjs::String::from_str(ctx.clone(), text).map(rquickjs::String::into_value);
    // The unique index does not allow an empty list, so the last name takes the field with it.
    let only_name = object!(ctx; "$eq" => list(vec![text("$keyAltNames")?, list(vec![name.clone()])?.into_value()])?);
    let others = object!(ctx; "$filter" => object!(ctx; "input" => "$keyAltNames",
        "cond" => object!(ctx; "$ne" => list(vec![text("$$this")?, name])?)));
    let names = object!(ctx; "$cond" => list(vec![only_name.into_value(), text("$$REMOVE")?, others.into_value()])?);
    let stage = object!(ctx; "$set" => object!(ctx; "keyAltNames" => names));
    update_key(&vault, argument(ctx, &args, 0), list(vec![stage.into_value()])?.into_value())
}

fn rewrap_keys<'js>(
    This(vault): This<Object<'js>>,
    filter: Value<'js>,
    Opt(options): Opt<Value<'js>>,
) -> Result<Object<'js>> {
    let ctx = vault.ctx();
    let conv = Conv::new(ctx)?;
    let filter = conv.to_raw_document(&filter)?;
    let provider = match options {
        Some(options) if truthy(&options)? => {
            let master_key: Value = property(&options, "masterKey")?;
            let key = object!(ctx; "provider" => property::<Value>(&options, "provider")?);
            Some(conv.to_document(assign(ctx, (key, master_key))?.as_value())?)
        }
        _ => None,
    };
    let mongo = mongo_of(&vault)?;
    let result = native::encryption_run(ctx, mongo.client(), &required(&mongo)?.options, |mut builder| {
        if let Some(provider) = &provider {
            builder = builder.key_encryption_key(provider)?;
        }
        builder.build_rewrap_many_datakey(&filter)
    })?;
    let updates = Array::new(ctx.clone())?;
    for key in result.get_array("v").into_iter().flatten().filter_map(Bson::as_document) {
        let field = |name: &str| conv.to_js(key.get(name).unwrap_or(&Bson::Null));
        let update = object!(ctx;
            "$set" => object!(ctx; "masterKey" => field("masterKey")?, "keyMaterial" => field("keyMaterial")?),
            "$currentDate" => object!(ctx; "updateDate" => true));
        let operation = object!(ctx; "filter" => object!(ctx; "_id" => field("_id")?), "update" => update);
        updates.set(updates.len(), object!(ctx; "updateOne" => operation))?;
    }
    let output = Object::new(ctx.clone())?;
    if !updates.is_empty() {
        let keys = data_keys(&vault)?;
        let written: Object = call(&keys, "bulkWrite", (updates, majority(ctx)?))?;
        output.set("bulkWriteResult", ShellClass::DriverBulkWriteResult.construct::<Object>(ctx, (written,))?)?;
    }
    Ok(output)
}

pub(super) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let title = "The key vault object for the current MongoDB connection";
    let mut class = ClassBuilder::new(ctx, ShellClass::KeyVault, title)?.docs(super::DOCUMENTATION);
    class.printable(|This(vault): This<Object<'js>>| -> Result<String> {
        Ok(format!("KeyVault class for {}", mongo_of(&vault)?.redacted_uri()))
    })?;
    crate::js::methods! { in class;
        "createKey"(3) => create_key, "Creates a data key, which encrypts fields.";
        "getKey"(1) => get_key, "Returns the data key with an ID.";
        "getKeyByAltName"(1) => get_key_by_name, "Returns the data key with an alternative name.";
        "getKeys"(0) => get_keys, "Returns a cursor over all data keys.";
        "deleteKey"(1) => delete_key, "Deletes the data key with an ID.";
        "addKeyAlternateName"(2) => add_name, "Adds an alternative name to a data key.";
        "removeKeyAlternateName"(2) => remove_name, "Removes an alternative name from a data key.";
        "rewrapManyDataKey"(2) => rewrap_keys, "Encrypts the matching data keys again, optionally with another KMS provider.";
        "createDataKey"(0) => create_key, "Alias of KeyVault.createKey()";
        "removeKeyAltName"(0) => remove_name, "Alias of KeyVault.removeKeyAlternateName()";
        "addKeyAltName"(0) => add_name, "Alias of KeyVault.addKeyAlternateName()";
    }
    class
        .finish(1, |ctx: Ctx<'js>, client: Object<'js>| -> Result<Object<'js>> {
            let mongo = mongo_of(&client)?;
            let encryption = required(&mongo)?;
            let namespace = encryption.options.key_vault_namespace.as_deref().unwrap_or_default();
            let Some((db, collection)) =
                namespace.split_once('.').filter(|(db, name)| !db.is_empty() && !name.is_empty())
            else {
                let message = format!("Invalid keyVaultNamespace '{namespace}'");
                return Err(errors::thrown(&ctx, ErrorClass::MongoshInvalidInputError, message));
            };
            let keys = mongo.database(db)?.collection(collection)?;
            let vault = Object::new(ctx)?;
            crate::js::hidden(&vault, "_mongo", mongo)?;
            crate::js::hidden(&vault, "_clientEncryption", client)?;
            crate::js::hidden(&vault, "_keyColl", keys)?;
            Ok(vault)
        })
        .map(drop)
}
