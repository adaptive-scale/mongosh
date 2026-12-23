use rquickjs::{function::This, Array, Ctx, Error, Exception, Object, Result, Value};

use super::{indexes, required, run, string_equals, text};
use crate::{
    command::{run_on, Target},
    errors::{self, invalid, ArgumentType as Arg, ErrorClass},
    handles::Collection,
    js::{assign, call, method, object, object_or_empty as or_object, pick, property as get, truthy, typeof_name},
};
use shards::{admin_run, shard_distribution, shard_location};
use stats::{aggregated_stats, latency_stats, size_stat};

mod shards;
pub(super) mod stats;

fn active_namespace<'js>(ctx: &Ctx<'js>, ns: &str) -> Result<Object<'js>> {
    Ok(object!(ctx; "_id" => ns, "dropped" => object!(ctx; "$ne" => true)))
}

fn drop_collection<'js>(This(collection): This<Collection<'js>>, options: Value<'js>) -> Result<bool> {
    let ctx = collection.ctx();
    if options.is_null() {
        return Err(errors::nullish_property(&options, "encryptedFields"));
    }
    let command =
        assign(ctx, (object!(ctx; "drop" => collection.name()), pick(ctx, options, &["writeConcern", "comment"])?))?;
    crate::command::apply_default_write_concern(&collection.database(), &command)?;
    match run::<Value>(&collection, command, false) {
        Ok(_) => Ok(true),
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

fn collection_info<'js>(collection: &Collection<'js>) -> Result<Value<'js>> {
    let infos: Array =
        call(&collection.database(), "getCollectionInfos", (object!(collection.ctx(); "name" => collection.name()),))?;
    infos.get(0)
}

fn exists<'js>(This(collection): This<Collection<'js>>) -> Result<Value<'js>> {
    let info = collection_info(&collection)?;
    Ok(if truthy(&info)? { info } else { Value::new_null(collection.ctx().clone()) })
}

fn is_capped<'js>(This(collection): This<Collection<'js>>) -> Result<bool> {
    let info = collection_info(&collection)?;
    if info.is_undefined() {
        let message = format!("collection {} not found", full_name_method(&collection)?);
        return Err(errors::thrown(collection.ctx(), ErrorClass::MongoshRuntimeError, message));
    }
    truthy(&get(&get(&info, "options")?, "capped")?)
}

fn rename<'js>(
    This(collection): This<Collection<'js>>,
    new_name: Value<'js>,
    drop_target: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    errors::validate_argument(&new_name, &[Arg::String], 0, "Collection.renameCollection")?;
    let db = collection.database().name();
    let command = object!(ctx; "renameCollection" => collection.full_name(),
        "to" => format!("{db}.{}", text(new_name)?), "dropTarget" => truthy(&drop_target)?);
    let id = crate::command::session_of(&collection.database())?.id;
    let options = crate::command::Options {
        session: crate::command::Session { id, in_transaction: id.is_some() },
        ..Default::default()
    };
    match crate::command::run_named::<Value>(&collection.mongo(), "admin", command, options) {
        Ok(_) => Ok(object!(ctx; "ok" => 1)),
        Err(Error::Exception) => {
            let error = ctx.catch();
            if get::<Value>(&error, "code")?.as_number() == Some(20.0) {
                let message = "This MongoDB deployment does not support retryable writes. Please add retryWrites=false to your connection string.";
                let response = object!(ctx; "message" => message, "errmsg" => message, "originalError" => error);
                Err(errors::raise(ctx, ErrorClass::MongoServerError, (message, response)))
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
    This(collection): This<Collection<'js>>,
    command: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    errors::validate_argument(&command, &[Arg::String, Arg::Object], 0, "Collection.runCommand")?;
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
        assign(ctx, (object!(ctx; key.as_str() => collection.name()), options))?.into_value()
    } else {
        if truthy(&options)? {
            return Err(invalid(ctx, "Collection.runCommand takes a command string as its first arugment"));
        }
        command
    };
    run_on(&collection.database(), command, Default::default(), Target::Database)
}

fn validate<'js>(This(collection): This<Collection<'js>>, options: Value<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let options =
        if options.is_bool() { object!(ctx; "full" => options).into_value() } else { or_object(ctx, options)? };
    run(&collection, assign(ctx, (object!(ctx; "validate" => collection.name()), options))?, false)
}

fn full_name_method(collection: &Collection<'_>) -> Result<String> {
    call(collection, "getFullName", ())
}

pub(super) fn map_reduce_command<'js>(
    collection: &Collection<'js>,
    map: Value<'js>,
    reduce: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    if crate::js::nullish(&options) {
        return Err(errors::nullish_property(&options, "out"));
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
    crate::bson_bindings::constructor(ctx, "Code")?.construct((source,))
}

pub(super) fn warn_map_reduce(ctx: &Ctx<'_>) {
    crate::warnings::deprecated(ctx, "Collection.mapReduce() is deprecated. Use an aggregation instead.\nSee https://mongodb.com/docs/manual/core/map-reduce for details.");
}

fn map_reduce_with_options<'js>(
    collection: &Collection<'js>,
    map: Value<'js>,
    reduce: Value<'js>,
    options: Object<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    assign(
        ctx,
        (
            object!(ctx; "mapReduce" => collection.name(), "map" => code(ctx, map)?, "reduce" => code(ctx, reduce)?),
            options,
        ),
    )
}

fn map_reduce<'js>(
    This(collection): This<Collection<'js>>,
    map: Value<'js>,
    reduce: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    warn_map_reduce(ctx);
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

fn watch<'js>(
    This(collection): This<Collection<'js>>,
    pipeline: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    use crate::cursor::{WatchArguments, WatchTarget};

    WatchArguments::parse(pipeline, options)?.open(&collection.database(), WatchTarget::Collection(collection.name()))
}

pub(super) fn register<'js>(proto: &Object<'js>) -> Result<()> {
    method(proto, "getDB", 0, |This(c): This<Collection<'js>>| c.database())?;
    method(proto, "getMongo", 0, |This(c): This<Collection<'js>>| c.mongo())?;
    method(proto, "getName", 0, |This(c): This<Collection<'js>>| c.name())?;
    method(proto, "getFullName", 0, |This(c): This<Collection<'js>>| c.full_name())?;
    method(proto, "drop", 1, positional!(drop_collection; 0))?;
    method(proto, "exists", 0, exists)?;
    method(proto, "isCapped", 0, is_capped)?;
    method(proto, "renameCollection", 2, positional!(rename; 0, 1))?;
    method(
        proto,
        "convertToCapped",
        1,
        positional!(|This(c): This<Collection<'js>>, size: Value<'js>| {
        let command = object!(c.ctx(); "convertToCapped" => c.name());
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
        method(proto, method_name, 0, move |This(c): This<Collection<'js>>| size_stat(&c, key))?;
    }
    method(proto, "latencyStats", 1, positional!(latency_stats; 0))?;
    method(proto, "mapReduce", 3, positional!(map_reduce; 0, 1, 2))?;
    method(proto, "watch", 2, positional!(watch; 0, 1))?;
    method(proto, "getShardVersion", 0, |This(c): This<Collection<'js>>| {
        admin_run(&c, object!(c.ctx(); "getShardVersion" => full_name_method(&c)?))
    })?;
    method(proto, "getShardDistribution", 0, shard_distribution)?;
    method(proto, "getShardLocation", 0, shard_location)?;
    method(
        proto,
        "analyzeShardKey",
        2,
        positional!(|This(c): This<Collection<'js>>, key: Value<'js>, options: Value<'js>| {
        let ctx = c.ctx();
        required(ctx, "analyzeShardKey", std::slice::from_ref(&key), 1)?;
        admin_run(&c, assign(ctx,(object!(ctx; "analyzeShardKey" => full_name_method(&c)?, "key" => key), options))?)
    }; 0, 1),
    )?;
    method(
        proto,
        "configureQueryAnalyzer",
        1,
        positional!(|This(c): This<Collection<'js>>, options: Value<'js>| {
        let ctx = c.ctx();
        required(ctx, "configureQueryAnalyzer", std::slice::from_ref(&options), 1)?;
        admin_run(&c, assign(ctx,(object!(ctx; "configureQueryAnalyzer" => full_name_method(&c)?), options))?)
    }; 0),
    )?;
    method(
        proto,
        "checkMetadataConsistency",
        1,
        positional!(|This(c): This<Collection<'js>>, options: Value<'js>| {
            indexes::command_cursor(&c, crate::database::metadata_command(c.ctx(), c.name(), options)?)
    }; 0),
    )
    .map(drop)
}
