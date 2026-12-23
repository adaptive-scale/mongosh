use rquickjs::{function::This, Array, Ctx, Exception, Object, Result, Value};

use super::{indexes, run, string_equals, text};
use crate::{
    class_builder::ClassBuilder,
    command::{run_on, Target},
    errors::{self, invalid, required, ArgumentType as Arg, ErrorClass},
    handles::Collection,
    js::{
        assign, call, object, object_or_empty as or_object, pick, property as get, recover, set_defined, truthy,
        typeof_name, Param,
    },
};
use shards::{admin_run, shard_distribution, shard_location};
use stats::{aggregated_stats, latency_stats, size_stat};

mod shards;
pub(super) mod stats;

fn active_namespace<'js>(ctx: &Ctx<'js>, ns: &str) -> Result<Object<'js>> {
    Ok(object!(ctx; "_id" => ns, "dropped" => object!(ctx; "$ne" => true)))
}

fn drop_collection<'js>(This(collection): This<Collection<'js>>, Param(options): Param<'js>) -> Result<bool> {
    let ctx = collection.ctx();
    if options.is_null() {
        return Err(errors::nullish_property(&options, "encryptedFields"));
    }
    crate::encryption::drop_state_collections(&collection.database(), &collection.name(), &options)?;
    let command =
        assign(ctx, (object!(ctx; "drop" => collection.name()), pick(ctx, options, &["writeConcern", "comment"])?))?;
    crate::command::apply_default_write_concern(&collection.database(), &command)?;
    let dropped = run::<Value>(&collection, command, false).map(|_| true);
    recover(ctx, dropped, |error| {
        let is_missing = string_equals(&get(error, "codeName")?, "NamespaceNotFound")? || errors::has_code(error, 26)?;
        Ok(is_missing.then_some(false))
    })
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
    Param(new_name): Param<'js>,
    Param(drop_target): Param<'js>,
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
    let renamed = crate::command::run_named::<Value>(&collection.mongo(), "admin", command, options);
    recover(ctx, renamed.and_then(|_| Ok(object!(ctx; "ok" => 1))), |error| {
        if errors::has_code(error, 20)? {
            let message = "This MongoDB deployment does not support retryable writes. Please add retryWrites=false to your connection string.";
            let response = object!(ctx; "message" => message, "errmsg" => message, "originalError" => error.clone());
            return Err(errors::raise(ctx, ErrorClass::MongoServerError, (message, response)));
        }
        if !string_equals(&get(error, "name")?, "MongoError")? {
            return Ok(None);
        }
        let part = |name| get::<Value>(error, name);
        Ok(Some(object!(ctx; "ok" => 0, "errmsg" => part("errmsg")?, "code" => part("code")?,
            "codeName" => part("codeName")?)))
    })
}

fn run_command<'js>(
    This(collection): This<Collection<'js>>,
    Param(command): Param<'js>,
    Param(options): Param<'js>,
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

fn validate<'js>(This(collection): This<Collection<'js>>, Param(options): Param<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let options =
        if options.is_bool() { object!(ctx; "full" => options).into_value() } else { or_object(ctx, options)? };
    run(&collection, assign(ctx, (object!(ctx; "validate" => collection.name()), options))?, false)
}

fn full_name_method(collection: &Collection<'_>) -> Result<String> {
    call(collection, "getFullName", ())
}

fn code<'js>(ctx: &Ctx<'js>, source: Value<'js>) -> Result<Object<'js>> {
    crate::bson_bindings::constructor(ctx, "Code")?.construct((source,))
}

pub(super) fn warn_map_reduce(ctx: &Ctx<'_>) {
    crate::warnings::deprecated(ctx, "Collection.mapReduce() is deprecated. Use an aggregation instead.\nSee https://mongodb.com/docs/manual/core/map-reduce for details.");
}

pub(super) fn map_reduce_command<'js>(
    collection: &Collection<'js>,
    map: Value<'js>,
    reduce: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let options = if options.is_string() {
        object!(ctx; "out" => options)
    } else {
        assign(ctx, (Object::new(ctx.clone())?, options))?
    };
    if options.get::<_, Value>("out")?.is_undefined() {
        return Err(invalid(ctx, "Missing 'out' option"));
    }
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
    Param(map): Param<'js>,
    Param(reduce): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    warn_map_reduce(ctx);
    required("Collection.mapReduce", &[&map, &reduce, &options])?;
    let command = map_reduce_command(&collection, map, reduce, options)?;
    let finalize: Value = command.get("finalize")?;
    if !finalize.is_undefined() && typeof_name(&finalize) != "object" {
        command.set("finalize", code(ctx, finalize)?)?;
    }
    run(&collection, command, false)
}

fn watch<'js>(
    This(collection): This<Collection<'js>>,
    Param(pipeline): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Object<'js>> {
    use crate::cursor::{WatchArguments, WatchTarget};

    WatchArguments::parse(pipeline, options)?.open(&collection.database(), WatchTarget::Collection(collection.name()))
}

fn convert_to_capped<'js>(This(collection): This<Collection<'js>>, Param(size): Param<'js>) -> Result<Value<'js>> {
    let command = object!(collection.ctx(); "convertToCapped" => collection.name());
    set_defined(&command, "size", size)?;
    run(&collection, command, false)
}

/// Run an admin command that names the collection, with the options as its other fields.
fn admin_command<'js>(collection: &Collection<'js>, name: &str, options: Value<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    admin_run(collection, assign(ctx, (object!(ctx; name => full_name_method(collection)?), options))?)
}

fn analyze_shard_key<'js>(
    This(collection): This<Collection<'js>>,
    Param(key): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Value<'js>> {
    required("Collection.analyzeShardKey", &[&key])?;
    let ctx = collection.ctx();
    let options = assign(ctx, (object!(ctx; "key" => key), options))?;
    admin_command(&collection, "analyzeShardKey", options.into_value())
}

fn configure_analyzer<'js>(This(collection): This<Collection<'js>>, Param(options): Param<'js>) -> Result<Value<'js>> {
    required("Collection.configureQueryAnalyzer", &[&options])?;
    admin_command(&collection, "configureQueryAnalyzer", options)
}

pub(super) fn register<'js>(class: &mut ClassBuilder<'js>) -> Result<()> {
    crate::js::methods! { in class;
        "getDB"(0) => |This(collection): This<Collection<'js>>| collection.database(), "Returns the database this collection belongs to.";
        "getMongo"(0) => |This(collection): This<Collection<'js>>| collection.mongo(), "Returns the connection this collection uses.";
        "getName"(0) => |This(collection): This<Collection<'js>>| collection.name(), "Returns the collection name.";
        "getFullName"(0) => |This(collection): This<Collection<'js>>| collection.full_name(), "Returns the namespace as database.collection.";
        "drop"(1) => drop_collection, "Drops the collection and its indexes.";
        "exists"(0) => exists, "Returns the collection info document if the collection exists, otherwise null.";
        "isCapped"(0) => is_capped, "Returns true if the collection is capped.";
        "renameCollection"(2) => rename, "Renames the collection, optionally dropping an existing target.";
        "convertToCapped"(1) => convert_to_capped, "Converts the collection to a capped collection of the given size in bytes.";
        "runCommand"(2) => run_command, "Runs a database command with the collection name as its target.";
        "validate"(1) => validate, "Checks the collection data and indexes for correctness.";
        "compactStructuredEncryptionData"(0) => |ctx: Ctx<'js>| -> Result<()> {
            Err(invalid(&ctx, "The \"compactStructuredEncryptionData\" command requires Mongo instance configured with auto encryption."))
        }, "Compacts the metadata of a Queryable Encryption collection.";
        "_aggregatedStats"(1) => aggregated_stats;
        "stats"(1) => stats::stats, "Returns storage and index statistics for the collection.";
        "dataSize"(0) => |This(collection): This<Collection<'js>>| size_stat(&collection, "size"), "Returns the uncompressed size of the documents in bytes.";
        "storageSize"(0) => |This(collection): This<Collection<'js>>| size_stat(&collection, "storageSize"), "Returns the storage allocated to the collection in bytes.";
        "totalSize"(0) => |This(collection): This<Collection<'js>>| size_stat(&collection, "totalSize"), "Returns the storage size plus the total index size in bytes.";
        "latencyStats"(1) => latency_stats, "Returns read, write and command latency histograms.";
        "mapReduce"(3) => map_reduce, "Deprecated. Runs a map-reduce job; use an aggregation instead.";
        "watch"(2) => watch, "Opens a change stream on the collection.";
        "getShardVersion"(0) => |This(collection): This<Collection<'js>>| {
            admin_command(&collection, "getShardVersion", Value::new_undefined(collection.ctx().clone()))
        }, "Returns the shard version of the collection (sharded clusters).";
        "getShardDistribution"(0) => shard_distribution, "Reports how the data of a sharded collection is spread across shards.";
        "getShardLocation"(0) => shard_location, "Returns the shards that hold the collection.";
        "analyzeShardKey"(2) => analyze_shard_key, "Returns metrics for judging a shard key candidate.";
        "configureQueryAnalyzer"(1) => configure_analyzer, "Turns query sampling for the collection on or off.";
        "checkMetadataConsistency"(1) => |This(collection): This<Collection<'js>>, Param(options): Param<'js>| {
            indexes::command_cursor(&collection, crate::database::metadata_command(collection.ctx(), collection.name(), options)?)
        }, "Returns a cursor over sharding metadata inconsistencies for the collection.";
    }
    Ok(())
}
