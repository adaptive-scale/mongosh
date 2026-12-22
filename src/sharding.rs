//! Sharded cluster administration bindings for the shell's `sh` object.

use rquickjs::{
    function::{Opt, Rest, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Error, Function, Object, Result, Value,
};

use crate::errors::{validate_argument, validate_arguments, ArgumentType as Arg, Signature};

use crate::js::{argument, call, object, truthy};
use crate::{engine::msh, errors, help};

mod status;

pub(crate) fn chunk_filter<'js>(
    entry: &Object<'js>,
    namespace: impl FnOnce() -> Result<Value<'js>>,
) -> Result<Object<'js>> {
    let ctx = entry.ctx();
    let object: Object = ctx.globals().get("Object")?;
    if call::<bool>(&object, "hasOwn", (entry.clone(), "timestamp"))? {
        Ok(object!(ctx; "uuid" => entry.get::<_, Value>("uuid")?))
    } else {
        Ok(object!(ctx; "ns" => namespace()?))
    }
}

fn database<'js>(shard: &Object<'js>) -> Result<Object<'js>> {
    shard.get("_database")
}

fn mongo<'js>(shard: &Object<'js>) -> Result<Object<'js>> {
    database(shard)?.get("_mongo")
}

fn invalid_input(ctx: &Ctx<'_>, message: String, code: &str) -> Error {
    errors::raise(ctx, "MongoshInvalidInputError", (message, code))
}

const NAMESPACE: &Signature = &[&[Arg::String]];
const NAMESPACE_AND_NAME: &Signature = &[&[Arg::String], &[Arg::String]];
const NAMESPACE_AND_QUERY: &Signature = &[&[Arg::String], &[Arg::Object]];
const ZONE_RANGE: &Signature = &[&[Arg::String], &[Arg::Object], &[Arg::Object]];
const NAMED_ZONE_RANGE: &Signature = &[&[Arg::String], &[Arg::Object], &[Arg::Object], &[Arg::Any]];

fn validate<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], signature: &Signature, method: &str) -> Result<()> {
    validate_arguments(ctx, args, signature, &format!("Shard.{method}"))
}

fn new_shard<'js>(ctx: Ctx<'js>, database: Object<'js>) -> Result<Object<'js>> {
    let shard = Object::new(ctx)?;
    shard.prop("_database", Property::from(database).writable().configurable())?;
    Ok(shard)
}

fn printable(This(shard): This<Object<'_>>) -> Result<String> {
    let uri: Coerced<String> = mongo(&shard)?.get("_redactedUri")?;
    let name: Coerced<String> = database(&shard)?.get("_name")?;
    Ok(format!("Shard class connected to {} via db {}", uri.0, name.0))
}

fn admin<'js>(This(shard): This<Object<'js>>, cmd: Object<'js>) -> Result<Value<'js>> {
    crate::command::run_named(&mongo(&shard)?, "admin", cmd, Default::default())
}

pub fn warn_if_not_mongos(mongo: Object<'_>) -> Result<()> {
    let result = call::<Object>(&mongo, "_hello", ()).and_then(|hello| crate::mongo::topology::is_mongos(&hello));
    let is_mongos = match result {
        Ok(router) => router,
        Err(Error::Exception) => {
            let _ = mongo.ctx().catch();
            false
        }
        Err(_) => false,
    };
    if !is_mongos {
        msh(mongo.ctx()).get::<_, Function>("warnOnce")?.call::<_, ()>((
            "Warning: MongoshWarning: [SHAPI-10003] You are not connected to a mongos. This command may not work as expected.",
        ))?;
    }
    Ok(())
}

fn config<'js>(This(shard): This<Object<'js>>) -> Result<Object<'js>> {
    warn_if_not_mongos(mongo(&shard)?)?;
    call(&database(&shard)?, "getSiblingDB", ("config",))
}

fn config_collection<'js>(shard: &Object<'js>, collection: &str) -> Result<Object<'js>> {
    let config: Object = call(shard, "_config", ())?;
    call(&config, "getCollection", (collection,))
}

fn majority<'js>(ctx: &Ctx<'js>, timeout: i32) -> Result<Object<'js>> {
    Ok(object!(ctx; "w" => "majority", "wtimeout" => timeout))
}

fn lookup_setting<'js>(shard: &Object<'js>, id: &str) -> Result<Value<'js>> {
    let query = object!(shard.ctx(); "_id" => id);
    call(&config_collection(shard, "settings")?, "findOne", (query,))
}

fn setting<'js>(This(shard): This<Object<'js>>, id: Value<'js>, update: Object<'js>) -> Result<Value<'js>> {
    let ctx = shard.ctx();
    let collection = config_collection(&shard, "settings")?;
    let filter = object!(ctx; "_id" => id);
    let options = object!(ctx; "upsert" => true, "writeConcern" => majority(ctx, 30000)?);
    call(&collection, "updateOne", (filter, update, options))
}

fn set_setting<'js>(shard: Object<'js>, id: &str, enabled: bool) -> Result<Value<'js>> {
    let update = object!(shard.ctx(); "$set" => object!(shard.ctx(); "enabled" => enabled));
    call(&shard, "_setting", (id, update))
}

fn set_autosplit(shard: Object<'_>, enabled: bool) -> Result<Value<'_>> {
    let deprecated: Function = msh(shard.ctx()).get("deprecated")?;
    deprecated.call::<_, ()>(("Starting in MongoDB 6.0.3, automatic chunk splitting is not performed. This is because of balancing policy improvements. Auto-splitting commands still exist, but do not perform an operation. For details, see Balancing Policy Changes: https://www.mongodb.com/docs/manual/release-notes/6.0/#balancing-policy-changes\n",))?;
    set_setting(shard, "autosplit", enabled)
}

fn get_status<'js>(This(shard): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = shard.ctx();
    let verbose = argument(ctx, &args, 0).get::<Coerced<bool>>()?.0;
    let db = argument(ctx, &args, 1);
    let supplied_database = db.get::<Coerced<bool>>()?.0;
    let config = if supplied_database { db.get::<Object>()? } else { call(&shard, "_config", ())? };
    let result = status::printable_status(config, verbose, !supplied_database)?;
    let command_result: Constructor = msh(ctx).get("CommandResult")?;
    command_result.construct(("StatsResult", result))
}

#[derive(Clone, Copy)]
struct RawCommand {
    method: &'static str,
    command: &'static str,
    signature: &'static Signature,
    fields: &'static [&'static str],
    constants: &'static [(&'static str, Constant)],
}

#[derive(Clone, Copy)]
enum Constant {
    Bool(bool),
    Null,
}

/// Commands that use the config database, and so warn without a mongos.
const CONFIG_COMMANDS: &[&str] = &[
    "addShard",
    "addShardToZone",
    "getTransitionToDedicatedConfigServerStatus",
    "isBalancerRunning",
    "moveRange",
    "removeRangeFromZone",
    "removeShardFromZone",
    "shardDrainingStatus",
    "updateZoneKeyRange",
];

fn raw_command<'js>(shard: Object<'js>, args: Rest<Value<'js>>, spec: RawCommand) -> Result<Value<'js>> {
    let ctx = shard.ctx();
    validate(ctx, &args.0, spec.signature, spec.method)?;
    if CONFIG_COMMANDS.contains(&spec.method) {
        call::<Object>(&shard, "_config", ())?;
    }
    let primary = argument(ctx, &args.0, 0);
    let primary = if spec.signature.is_empty() || crate::js::nullish(&primary) {
        Value::new_int(ctx.clone(), 1)
    } else {
        primary
    };
    let cmd = object!(ctx; spec.command => primary);
    for (index, key) in spec.fields.iter().enumerate() {
        let value = argument(ctx, &args.0, index + 1);
        if !value.is_undefined() {
            cmd.set(*key, value)?;
        }
    }
    for (key, value) in spec.constants {
        match value {
            Constant::Bool(value) => cmd.set(*key, *value)?,
            Constant::Null => cmd.set(*key, Value::new_null(ctx.clone()))?,
        }
    }
    let result = call(&shard, "_admin", (cmd,));
    if spec.command == "enableSharding" {
        command_not_found(ctx, result, ". Are you connected to mongos?")
    } else {
        result
    }
}

fn list_shards<'js>(This(shard): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = shard.ctx();
    validate(ctx, &args, &[&[Arg::Undefined, Arg::Object]], "listShards")?;
    call::<Object>(&shard, "_config", ())?;
    let cmd = object!(ctx; "listShards" => 1);
    let filter = argument(ctx, &args, 0);
    if truthy(&filter)? {
        cmd.set("filter", filter)?;
    }
    call::<Object>(&shard, "_admin", (cmd,))?.get("shards")
}

fn zone_alias<'js>(
    shard: Object<'js>,
    Rest(args): Rest<Value<'js>>,
    alias: &str,
    method: &str,
    command: &str,
    signature: &Signature,
) -> Result<Value<'js>> {
    let ctx = shard.ctx();
    validate(ctx, &args, signature, alias)?;
    let suffix = format!(". This method aliases to {command} which exists only for server versions > 3.4.");
    command_not_found(ctx, call(&shard, method, (Rest(args),)), &suffix)
}

fn command_not_found<'js>(ctx: &Ctx<'js>, result: Result<Value<'js>>, suffix: &str) -> Result<Value<'js>> {
    match result {
        Err(Error::Exception) => {
            let error = ctx.catch();
            if let Some(object) = error.as_object() {
                if errors::has_code_name(&error, "CommandNotFound")? {
                    let message: Coerced<String> = object.get("message")?;
                    object.set("message", format!("{}{suffix}", message.0))?;
                }
            }
            Err(ctx.throw(error))
        }
        result => result,
    }
}

fn collection_args<'js>(ctx: &Ctx<'js>, args: &[Value<'js>]) -> (Value<'js>, Value<'js>) {
    let unique = argument(ctx, args, 2);
    if unique.is_object() && !unique.is_function() {
        (Value::new_undefined(ctx.clone()), unique)
    } else {
        (unique, argument(ctx, args, 3))
    }
}

fn shard_collection<'js>(shard: Object<'js>, Rest(args): Rest<Value<'js>>, method: &str) -> Result<Value<'js>> {
    let ctx = shard.ctx();
    let signature: &Signature =
        &[&[Arg::String], &[Arg::Object], &[Arg::Boolean, Arg::Object, Arg::Undefined], &[Arg::Object, Arg::Undefined]];
    validate(ctx, &args, signature, method)?;
    let namespace = argument(ctx, &args, 0);
    let key = argument(ctx, &args, 1);
    let (unique, options) = collection_args(ctx, &args);
    let command = object!(ctx; method => namespace, "key" => key);
    if !unique.is_undefined() {
        command.set("unique", unique)?;
    }
    let object: Object = ctx.globals().get("Object")?;
    let command: Object = call(&object, "assign", (command, options))?;
    command_not_found(ctx, call(&shard, "_admin", (command,)), ". Are you connected to mongos?")
}

fn shard_and_distribute<'js>(This(shard): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = shard.ctx();
    let ns = argument(ctx, &args, 0);
    let key = argument(ctx, &args, 1);
    call::<Value>(
        &shard,
        "shardCollection",
        (ns.clone(), key.clone(), argument(ctx, &args, 2), argument(ctx, &args, 3)),
    )?;
    let (unique, options) = collection_args(ctx, &args);
    let object: Object = ctx.globals().get("Object")?;
    let force = object!(ctx; "forceRedistribution" => true);
    let options: Object = call(&object, "assign", (Object::new(ctx.clone())?, options, force))?;
    options.remove("presplitHashedZones")?;
    call(&shard, "reshardCollection", (ns, key, unique, options))
}

fn set_balancing<'js>(This(shard): This<Object<'js>>, ns: Value<'js>, disabled: Value<'js>) -> Result<Value<'js>> {
    let ctx = shard.ctx();
    let filter = object!(ctx; "_id" => ns);
    let update = object!(ctx; "$set" => object!(ctx; "noBalance" => disabled));
    let options = object!(ctx; "writeConcern" => majority(ctx, 60000)?);
    call(&config_collection(&shard, "collections")?, "updateOne", (filter, update, options))
}

fn balance_collection<'js>(
    shard: Object<'js>,
    Rest(args): Rest<Value<'js>>,
    method: &str,
    disabled: bool,
) -> Result<Value<'js>> {
    validate(shard.ctx(), &args, NAMESPACE, method)?;
    call(&shard, "_setBalancing", (argument(shard.ctx(), &args, 0), disabled))
}

fn get_balancer_state(This(shard): This<Object<'_>>) -> Result<bool> {
    let doc = lookup_setting(&shard, "balancer")?;
    match doc.as_object() {
        Some(doc) => Ok(!doc.get::<_, Coerced<bool>>("stopped")?.0),
        None => Ok(doc.is_null()),
    }
}

fn balancer<'js>(shard: Object<'js>, Rest(args): Rest<Value<'js>>, method: &str, command: &str) -> Result<Value<'js>> {
    let ctx = shard.ctx();
    validate(ctx, &args, &[&[Arg::Undefined, Arg::Number]], method)?;
    let timeout = argument(ctx, &args, 0);
    let timeout = if timeout.is_undefined() { Value::new_int(ctx.clone(), 60000) } else { timeout };
    call(&shard, "_admin", (object!(ctx; command => 1, "maxTimeMS" => timeout),))
}

fn set_balancer_state<'js>(This(shard): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let enabled = argument(shard.ctx(), &args, 0);
    validate_argument(&enabled, &[Arg::Boolean], 0, "Shard.setBalancerState")?;
    let enabled = enabled.get::<bool>()?;
    call(&shard, if enabled { "startBalancer" } else { "stopBalancer" }, ())
}

fn data_distribution<'js>(This(shard): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = shard.ctx();
    let db: Object = call(&database(&shard)?, "getSiblingDB", ("admin",))?;
    let options = argument(ctx, &args, 0);
    let options = if options.is_undefined() { Object::new(ctx.clone())?.into_value() } else { options };
    let pipeline = Array::new(ctx.clone())?;
    pipeline.set(0, object!(ctx; "$shardedDataDistribution" => options))?;
    let cursor: Object = call(&db, "aggregate", (pipeline,))?;
    match call::<bool>(&cursor, "hasNext", ()) {
        Err(Error::Exception) => {
            let error = ctx.catch();
            if let Some(object) = error.as_object() {
                if object.get::<_, Value>("code")?.as_int() == Some(40324) {
                    let message: Coerced<String> = object.get("message")?;
                    object.set("message", format!("sh.getShardedDataDistribution only works on mongos and MongoDB server versions greater than 6.0.3 [Original Error: {}]", message.0))?;
                }
            }
            Err(ctx.throw(error))
        }
        Err(error) => Err(error),
        Ok(_) => Ok(cursor.into_value()),
    }
}

fn auto_merger_enabled<'js>(This(shard): This<Object<'js>>) -> Result<Value<'js>> {
    let doc = lookup_setting(&shard, "automerge")?;
    if doc.is_null() {
        Ok(Value::new_bool(shard.ctx().clone(), true))
    } else {
        doc.get::<Object>()?.get("enabled")
    }
}

fn auto_merge_collection<'js>(
    shard: Object<'js>,
    Rest(args): Rest<Value<'js>>,
    method: &str,
    enabled: bool,
) -> Result<Value<'js>> {
    let ctx = shard.ctx();
    validate(ctx, &args, NAMESPACE, method)?;
    let filter = object!(ctx; "_id" => argument(ctx, &args, 0));
    let update = if enabled {
        object!(ctx; "$unset" => object!(ctx; "enableAutoMerge" => 1))
    } else {
        object!(ctx; "$set" => object!(ctx; "enableAutoMerge" => false))
    };
    let options = object!(ctx; "writeConcern" => majority(ctx, 60000)?);
    call(&config_collection(&shard, "collections")?, "updateOne", (filter, update, options))
}

fn check_metadata(This(shard): This<Object<'_>>) -> Result<Value<'_>> {
    let admin: Object = call(&database(&shard)?, "getSiblingDB", ("admin",))?;
    call(&admin, "checkMetadataConsistency", ())
}

fn config_shard_enabled<'js>(This(shard): This<Object<'js>>) -> Result<Object<'js>> {
    let ctx = shard.ctx();
    let shards: Array = call(&shard, "listShards", ())?;
    for shard in shards.iter::<Object>() {
        let shard = shard?;
        if shard.get::<_, Option<String>>("_id")?.as_deref() == Some("config") {
            let result = object!(ctx; "enabled" => true);
            for key in ["host", "tags"] {
                let value: Value = shard.get(key)?;
                if !value.is_undefined() {
                    result.set(key, value)?;
                }
            }
            return Ok(result);
        }
    }
    Ok(object!(ctx; "enabled" => false))
}

pub fn data_format<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let bytes = argument(&ctx, &args, 0);
    if bytes.is_undefined() || bytes.is_null() {
        return Ok("0B".to_owned());
    }
    let bytes = bytes.get::<Coerced<f64>>()?.0;
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * KIB;
    const GIB: f64 = MIB * KIB;
    let (number, unit) = if bytes < KIB {
        (bytes.floor(), "B")
    } else if bytes < MIB {
        ((bytes / KIB).floor(), "KiB")
    } else if bytes < GIB {
        (((bytes / KIB).floor() / KIB * 100.0).floor() / 100.0, "MiB")
    } else {
        (((bytes / MIB).floor() / KIB * 100.0).floor() / 100.0, "GiB")
    };
    let number = Value::new_float(ctx, number).get::<Coerced<String>>()?.0;
    Ok(format!("{number}{unit}"))
}

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    let internals = msh(ctx);
    let proto = Object::new(ctx.clone())?;

    proto.prop(
        crate::js::ShellSymbol::Printable.get(ctx)?,
        Property::from(Function::new(ctx.clone(), printable)?).writable().configurable(),
    )?;
    let methods = Object::new(ctx.clone())?;
    macro_rules! def {
        ($name:literal($length:literal) => $func:expr $(, $description:literal)?) => {{
            crate::js::methods! { &proto, methods; $name($length) => $func $(, $description)?; }
        }};
    }
    macro_rules! cmd {
        ($name:literal($length:literal), $signature:expr, $wire:literal, $fields:expr, $constants:expr, $description:literal) => {{
            let spec = RawCommand { method: $name, command: $wire, signature: $signature, fields: $fields, constants: $constants };
            def!($name($length) => move |This(shard), args| raw_command(shard, args, spec), $description);
        }};
    }
    def!("_admin"(1) => admin);
    def!("_config"(0) => config);
    def!("_setting"(2) => setting);
    def!("_setBalancing"(2) => set_balancing);
    cmd!(
        "enableSharding"(2),
        &[&[Arg::String], &[Arg::Undefined, Arg::String]],
        "enableSharding",
        &["primaryShard"],
        &[],
        "Creates a database in the cluster, optionally on a chosen primary shard."
    );
    cmd!(
        "commitReshardCollection"(1),
        NAMESPACE,
        "commitReshardCollection",
        &[],
        &[],
        "Forces a resharding operation to finish its commit phase."
    );
    cmd!(
        "abortReshardCollection"(1),
        NAMESPACE,
        "abortReshardCollection",
        &[],
        &[],
        "Aborts a resharding operation in progress."
    );
    def!("shardCollection"(4) => |This(shard), args| shard_collection(shard, args, "shardCollection"), "Shards a collection on the given shard key.");
    def!("reshardCollection"(4) => |This(shard), args| shard_collection(shard, args, "reshardCollection"), "Changes the shard key of a sharded collection.");
    def!("status"(2) => get_status, "Prints the sharding configuration, balancer state and chunk distribution. Pass true for more detail.");
    cmd!(
        "addShard"(2),
        NAMESPACE,
        "addShard",
        &["name"],
        &[],
        "Adds a shard (replica set connection string) to the cluster."
    );
    cmd!("addShardToZone"(2), NAMESPACE_AND_NAME, "addShardToZone", &["zone"], &[], "Assigns a shard to a zone.");
    def!("addShardTag"(2) => |This(shard), args| zone_alias(shard, args, "addShardTag", "addShardToZone", "addShardToZone", NAMESPACE_AND_NAME), "Alias of addShardToZone.");
    cmd!(
        "updateZoneKeyRange"(4),
        NAMED_ZONE_RANGE,
        "updateZoneKeyRange",
        &["min", "max", "zone"],
        &[],
        "Assigns a range of shard key values to a zone."
    );
    def!("addTagRange"(4) => |This(shard), args| zone_alias(shard, args, "addTagRange", "updateZoneKeyRange", "updateZoneKeyRange", NAMED_ZONE_RANGE), "Alias of updateZoneKeyRange.");
    cmd!(
        "removeRangeFromZone"(3),
        ZONE_RANGE,
        "updateZoneKeyRange",
        &["min", "max"],
        &[("zone", Constant::Null)],
        "Removes the zone assignment of a range of shard key values."
    );
    def!("removeTagRange"(3) => |This(shard), args| zone_alias(shard, args, "removeTagRange", "removeRangeFromZone", "updateZoneKeyRange", ZONE_RANGE), "Alias of updateZoneKeyRange.");
    cmd!(
        "removeShardFromZone"(2),
        NAMESPACE_AND_NAME,
        "removeShardFromZone",
        &["zone"],
        &[],
        "Removes a shard from a zone."
    );
    def!("removeShardTag"(2) => |This(shard), args| zone_alias(shard, args, "removeShardTag", "removeShardFromZone", "removeShardFromZone", NAMESPACE_AND_NAME), "Alias of removeShardFromZone.");
    def!("enableAutoSplit"(0) => |This(shard)| set_autosplit(shard, true), "Enables automatic chunk splitting (servers before 6.0.3).");
    def!("disableAutoSplit"(0) => |This(shard)| set_autosplit(shard, false), "Disables automatic chunk splitting (servers before 6.0.3).");
    cmd!("splitAt"(2), NAMESPACE_AND_QUERY, "split", &["middle"], &[], "Splits a chunk at the given shard key value.");
    cmd!(
        "splitFind"(2),
        NAMESPACE_AND_QUERY,
        "split",
        &["find"],
        &[],
        "Splits the chunk containing the matching document at its median."
    );
    cmd!(
        "moveChunk"(3),
        &[&[Arg::String], &[Arg::Object], &[Arg::String]],
        "moveChunk",
        &["find", "to"],
        &[],
        "Moves the chunk containing the matching document to another shard."
    );
    cmd!(
        "moveRange"(4),
        &[&[Arg::String], &[Arg::String], &[Arg::Object, Arg::Undefined], &[Arg::Object, Arg::Undefined]],
        "moveRange",
        &["toShard", "min", "max"],
        &[],
        "Moves a range of shard key values to another shard."
    );
    cmd!(
        "balancerCollectionStatus"(1),
        NAMESPACE,
        "balancerCollectionStatus",
        &[],
        &[],
        "Reports whether the chunks of a collection are balanced."
    );
    def!("enableBalancing"(1) => |This(shard), args| balance_collection(shard, args, "enableBalancing", false), "Lets the balancer move chunks of a collection.");
    def!("disableBalancing"(1) => |This(shard), args| balance_collection(shard, args, "disableBalancing", true), "Stops the balancer from moving chunks of a collection.");
    def!("getBalancerState"(0) => get_balancer_state, "Returns true when the balancer is enabled.");
    cmd!(
        "isBalancerRunning"(0),
        &[],
        "balancerStatus",
        &[],
        &[],
        "Returns the balancer status, including whether a round is in progress."
    );
    def!("startBalancer"(1) => |This(shard), args| balancer(shard, args, "startBalancer", "balancerStart"), "Enables the balancer.");
    def!("stopBalancer"(1) => |This(shard), args| balancer(shard, args, "stopBalancer", "balancerStop"), "Disables the balancer and waits for the current round to end.");
    def!("setBalancerState"(1) => set_balancer_state, "Enables or disables the balancer.");
    def!("getShardedDataDistribution"(1) => data_distribution, "Returns a cursor over the data distribution of sharded collections.");
    def!("startAutoMerger"(0) => |This(shard)| set_setting(shard, "automerge", true), "Enables automatic merging of chunks.");
    def!("stopAutoMerger"(0) => |This(shard)| set_setting(shard, "automerge", false), "Disables automatic merging of chunks.");
    def!("isAutoMergerEnabled"(0) => auto_merger_enabled, "Returns whether automatic chunk merging is enabled.");
    def!("disableAutoMerger"(1) => |This(shard), args| auto_merge_collection(shard, args, "disableAutoMerger", false), "Disables automatic chunk merging for one collection.");
    def!("enableAutoMerger"(1) => |This(shard), args| auto_merge_collection(shard, args, "enableAutoMerger", true), "Re-enables automatic chunk merging for one collection.");
    def!("checkMetadataConsistency"(1) => check_metadata, "Returns a cursor over sharding metadata inconsistencies in the cluster.");
    def!("shardAndDistributeCollection"(4) => shard_and_distribute, "Shards a collection and immediately redistributes its data.");
    cmd!(
        "moveCollection"(2),
        NAMESPACE_AND_NAME,
        "moveCollection",
        &["toShard"],
        &[],
        "Moves an unsharded collection to another shard."
    );
    cmd!(
        "abortMoveCollection"(1),
        NAMESPACE,
        "abortMoveCollection",
        &[],
        &[],
        "Aborts a moveCollection operation in progress."
    );
    cmd!(
        "unshardCollection"(2),
        NAMESPACE_AND_NAME,
        "unshardCollection",
        &["toShard"],
        &[],
        "Turns a sharded collection back into an unsharded one."
    );
    cmd!(
        "abortUnshardCollection"(1),
        NAMESPACE,
        "abortUnshardCollection",
        &[],
        &[],
        "Aborts an unshardCollection operation in progress."
    );
    def!("listShards"(0) => list_shards, "Returns the shards of the cluster.");
    def!("isConfigShardEnabled"(0) => config_shard_enabled, "Reports whether the config server also acts as a shard.");
    cmd!(
        "enableMigrations"(1),
        &[&[Arg::Any]],
        "setAllowMigrations",
        &[],
        &[("allowMigrations", Constant::Bool(true))],
        "Allows chunk migrations for a collection."
    );
    cmd!(
        "disableMigrations"(1),
        &[&[Arg::Any]],
        "setAllowMigrations",
        &[],
        &[("allowMigrations", Constant::Bool(false))],
        "Blocks chunk migrations for a collection."
    );
    cmd!(
        "getTransitionToDedicatedConfigServerStatus"(0),
        &[],
        "getTransitionToDedicatedConfigServerStatus",
        &[],
        &[],
        "Reports progress of moving data off a config shard."
    );
    cmd!(
        "shardDrainingStatus"(1),
        &[&[Arg::Undefined, Arg::String]],
        "shardDrainingStatus",
        &[],
        &[],
        "Reports progress of draining a shard that is being removed."
    );

    let constructor =
        Constructor::new_prototype(ctx, proto, new_shard)?.into_inner().with_name("Shard")?.with_length(1)?;
    let manual: String = internals.get::<_, Object>("docs")?.get("manual")?;
    let description = object!(ctx; "type" => "Shard", "help" => "The Shard Class",
        "prefix" => "Shard", "docs" => format!("{manual}/js-sharding"), "methods" => methods);
    help::describe_class(ctx.clone(), constructor.clone().into_inner(), description)?;
    internals.set("Shard", constructor)?;
    internals.set("dataFormat", Function::new(ctx.clone(), data_format)?)?;
    internals.set("warnIfNotMongos", Function::new(ctx.clone(), warn_if_not_mongos)?)?;
    internals.set(
        "getPrintableShardStatus",
        Function::new(ctx.clone(), |config, Opt(verbose): Opt<Coerced<bool>>| {
            status::printable_status(config, verbose.is_some_and(|verbose| verbose.0), false)
        })?,
    )
}
