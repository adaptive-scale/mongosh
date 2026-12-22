use super::*;

mod shards;
pub(super) mod stats;

use shards::{admin_run, shard_distribution, shard_location};
use stats::{aggregated_stats, latency_stats, size_stat};

use crate::js::typeof_name;

fn active_namespace<'js>(ctx: &Ctx<'js>, ns: &str) -> Result<Object<'js>> {
    Ok(object!(ctx; "_id" => ns, "dropped" => object!(ctx; "$ne" => true)))
}

fn drop_collection<'js>(This(collection): This<Object<'js>>, options: Value<'js>) -> Result<bool> {
    let ctx = collection.ctx();
    if options.is_null() {
        return Err(Exception::throw_type(ctx, "Cannot read properties of null (reading 'encryptedFields')"));
    }
    let command =
        assign(ctx, (object!(ctx; "drop" => name(&collection)?), pick(ctx, options, &["writeConcern", "comment"])?))?;
    match run::<Object>(&collection, command, false).and_then(|reply| crate::errors::check_single_write(&reply)) {
        Ok(()) => Ok(true),
        Err(Error::Exception) => {
            let error = ctx.catch();
            if string_equals(&get(&error, "codeName")?, "NamespaceNotFound")?
                || get::<Value>(&error, "code")?.as_number() == Some(26.0)
            {
                Ok(false)
            } else {
                Err(ctx.throw(error))
            }
        }
        Err(error) => Err(error),
    }
}

fn collection_info<'js>(collection: &Object<'js>) -> Result<Value<'js>> {
    let infos: Array =
        call(&database(collection)?, "getCollectionInfos", (object!(collection.ctx(); "name" => name(collection)?),))?;
    infos.get(0)
}

fn exists<'js>(This(collection): This<Object<'js>>) -> Result<Value<'js>> {
    let info = collection_info(&collection)?;
    Ok(if truthy(&info)? { info } else { Value::new_null(collection.ctx().clone()) })
}

fn is_capped<'js>(This(collection): This<Object<'js>>) -> Result<bool> {
    let info = collection_info(&collection)?;
    if info.is_undefined() {
        let message = format!("collection {} not found", full_name_method(&collection)?);
        return Err(throw(collection.ctx(), "MongoshRuntimeError", (message,)));
    }
    truthy(&get(&get(&info, "options")?, "capped")?)
}

fn rename<'js>(
    This(collection): This<Object<'js>>,
    new_name: Value<'js>,
    drop_target: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    crate::bson_bindings::assert_arg(ctx, &new_name, &["string"], 0, "Collection.renameCollection")?;
    let db = text(database(&collection)?.get("_name")?)?;
    let command = object!(ctx; "renameCollection" => full_name(&collection)?,
        "to" => format!("{db}.{}", text(new_name)?), "dropTarget" => truthy(&drop_target)?);
    let id: Option<crate::native::SessionId> = call(&database(&collection)?, "_sessionHandle", ())?;
    let options = crate::command::Options {
        session: crate::command::Session { id, in_transaction: id.is_some() },
        ..Default::default()
    };
    match crate::command::run_named::<Value>(&mongo(&collection)?, "admin", command, options) {
        Ok(_) => Ok(object!(ctx; "ok" => 1)),
        Err(Error::Exception) => {
            let error = ctx.catch();
            if get::<Value>(&error, "code")?.as_number() == Some(20.0) {
                let message = "This MongoDB deployment does not support retryable writes. Please add retryWrites=false to your connection string.";
                let response = object!(ctx; "message" => message, "errmsg" => message, "originalError" => error);
                Err(crate::errors::raise(ctx, "MongoServerError", (message, response)))
            } else if string_equals(&get(&error, "name")?, "MongoError")? {
                Ok(object!(ctx; "ok" => 0, "errmsg" => get::<Value>(&error, "errmsg")?,
                    "code" => get::<Value>(&error, "code")?, "codeName" => get::<Value>(&error, "codeName")?))
            } else {
                Err(ctx.throw(error))
            }
        }
        Err(error) => Err(error),
    }
}

fn run_command<'js>(
    This(collection): This<Object<'js>>,
    command: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    crate::bson_bindings::assert_arg(ctx, &command, &["string", "object"], 0, "Collection.runCommand")?;
    let command = if let Some(key) = command.as_string() {
        let key = key.to_string()?;
        if truthy(&options)? {
            let Some(options) = options.as_object() else {
                return Err(Exception::throw_type(ctx, "invalid 'in' operand"));
            };
            if options.contains_key(key.as_str())? {
                return Err(invalid(
                    ctx,
                    "The \"commandName\" argument cannot be passed as an option to \"runCommand\".",
                ));
            }
        }
        assign(ctx, (object!(ctx; key.as_str() => name(&collection)?), options))?.into_value()
    } else {
        if truthy(&options)? {
            return Err(invalid(ctx, "Collection.runCommand takes a command string as its first arugment"));
        }
        command
    };
    crate::database::execute(
        &database(&collection)?,
        command,
        Default::default(),
        crate::database::CommandTarget::Database,
    )
}

fn validate<'js>(This(collection): This<Object<'js>>, options: Value<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let options =
        if options.is_bool() { object!(ctx; "full" => options).into_value() } else { or_object(ctx, options)? };
    run(&collection, assign(ctx, (object!(ctx; "validate" => name(&collection)?), options))?, false)
}

fn full_name_method(collection: &Object<'_>) -> Result<String> {
    call(collection, "getFullName", ())
}

pub(super) fn map_reduce_command<'js>(
    collection: &Object<'js>,
    map: Value<'js>,
    reduce: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    if crate::js::nullish(&options) {
        let value = if options.is_null() { "null" } else { "undefined" };
        return Err(Exception::throw_type(ctx, &format!("Cannot read properties of {value} (reading 'out')")));
    }
    let options = if options.is_string() {
        object!(ctx; "out" => options)
    } else {
        assign(ctx, (Object::new(ctx.clone())?, options))?
    };
    if options.get::<_, Value>("out")?.is_undefined() {
        return Err(invalid(ctx, "Missing 'out' option"));
    }
    map_reduce_with_options(collection, map, reduce, options)
}

fn code<'js>(ctx: &Ctx<'js>, source: Value<'js>) -> Result<Object<'js>> {
    msh(ctx).get::<_, Object>("bson")?.get::<_, Constructor>("Code")?.construct((source,))
}

pub(super) fn warn_map_reduce(ctx: &Ctx<'_>) -> Result<()> {
    internal(ctx, "deprecated", ("Collection.mapReduce() is deprecated. Use an aggregation instead.\nSee https://mongodb.com/docs/manual/core/map-reduce for details.",))
}

fn map_reduce_with_options<'js>(
    collection: &Object<'js>,
    map: Value<'js>,
    reduce: Value<'js>,
    options: Object<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    assign(
        ctx,
        (
            object!(ctx; "mapReduce" => name(collection)?, "map" => code(ctx, map)?, "reduce" => code(ctx, reduce)?),
            options,
        ),
    )
}

fn map_reduce<'js>(
    This(collection): This<Object<'js>>,
    map: Value<'js>,
    reduce: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    warn_map_reduce(ctx)?;
    required(ctx, "mapReduce", &[map.clone(), reduce.clone(), options.clone()], 3)?;
    let options = if options.is_string() {
        object!(ctx; "out" => options)
    } else {
        assign(ctx, (Object::new(ctx.clone())?, options))?
    };
    if options.get::<_, Value>("out")?.is_undefined() {
        return Err(invalid(ctx, "Missing 'out' option"));
    }
    let command = map_reduce_with_options(&collection, map, reduce, options)?;
    let finalize: Value = command.get("finalize")?;
    if !finalize.is_undefined() && typeof_name(&finalize) != "object" {
        command.set("finalize", code(ctx, finalize)?)?;
    }
    run(&collection, command, false)
}

fn watch<'js>(This(collection): This<Object<'js>>, pipeline: Value<'js>, options: Value<'js>) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let (pipeline, options) = crate::cursor::watch_arguments(ctx, pipeline, options)?;
    let arguments =
        (mongo(&collection)?, database(&collection)?, name(&collection)?, pipeline, options, name(&collection)?);
    crate::cursor::open_watch(ctx, crate::cursor::WatchScope::CollectionOrDatabase, || Ok(arguments))
}

pub(super) fn register<'js>(proto: &Object<'js>) -> Result<()> {
    method(proto, "getDB", 0, |This(c): This<Object<'js>>| database(&c))?;
    method(proto, "getMongo", 0, |This(c): This<Object<'js>>| mongo(&c))?;
    method(proto, "getName", 0, |This(c): This<Object<'js>>| name(&c))?;
    method(proto, "getFullName", 0, |This(c): This<Object<'js>>| full_name(&c))?;
    method(proto, "drop", 1, positional!(drop_collection; 0))?;
    method(proto, "exists", 0, exists)?;
    method(proto, "isCapped", 0, is_capped)?;
    method(proto, "renameCollection", 2, positional!(rename; 0, 1))?;
    method(
        proto,
        "convertToCapped",
        1,
        positional!(|This(c): This<Object<'js>>, size: Value<'js>| {
        let command = object!(c.ctx(); "convertToCapped" => name(&c)?);
        if !size.is_undefined() {
            command.set("size", size)?;
        }
        run::<Value>(&c, command, false)
    }; 0),
    )?;
    method(proto, "runCommand", 2, positional!(run_command; 0, 1))?;
    method(proto, "validate", 1, positional!(validate; 0))?;
    method(proto, "compactStructuredEncryptionData", 0, |ctx: Ctx<'js>| -> Result<Value<'js>> {
        Err(invalid(
            &ctx,
            "The \"compactStructuredEncryptionData\" command requires Mongo instance configured with auto encryption.",
        ))
    })?;
    method(proto, "_aggregatedStats", 1, positional!(aggregated_stats; 0))?;
    method(proto, "stats", 1, positional!(stats::stats; 0))?;
    for (method_name, key) in [("dataSize", "size"), ("storageSize", "storageSize"), ("totalSize", "totalSize")] {
        method(proto, method_name, 0, move |This(c): This<Object<'js>>| size_stat(&c, key))?;
    }
    method(proto, "latencyStats", 1, positional!(latency_stats; 0))?;
    method(proto, "mapReduce", 3, positional!(map_reduce; 0, 1, 2))?;
    method(proto, "watch", 2, positional!(watch; 0, 1))?;
    method(proto, "getShardVersion", 0, |This(c): This<Object<'js>>| {
        admin_run(&c, object!(c.ctx(); "getShardVersion" => full_name_method(&c)?))
    })?;
    method(proto, "getShardDistribution", 0, shard_distribution)?;
    method(proto, "getShardLocation", 0, shard_location)?;
    method(
        proto,
        "analyzeShardKey",
        2,
        positional!(|This(c): This<Object<'js>>, key: Value<'js>, options: Value<'js>| {
        let ctx = c.ctx();
        required(ctx, "analyzeShardKey", std::slice::from_ref(&key), 1)?;
        admin_run(&c, assign(ctx,(object!(ctx; "analyzeShardKey" => full_name_method(&c)?, "key" => key), options))?)
    }; 0, 1),
    )?;
    method(
        proto,
        "configureQueryAnalyzer",
        1,
        positional!(|This(c): This<Object<'js>>, options: Value<'js>| {
        let ctx = c.ctx();
        required(ctx, "configureQueryAnalyzer", std::slice::from_ref(&options), 1)?;
        admin_run(&c, assign(ctx,(object!(ctx; "configureQueryAnalyzer" => full_name_method(&c)?), options))?)
    }; 0),
    )?;
    method(
        proto,
        "checkMetadataConsistency",
        1,
        positional!(|This(c): This<Object<'js>>, options: Value<'js>| {
            indexes::command_cursor(&c, crate::database::metadata_command(c.ctx(), name(&c)?, options)?)
    }; 0),
    )
    .map(drop)
}
