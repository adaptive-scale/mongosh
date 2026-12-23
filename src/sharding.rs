//! Sharded cluster administration bindings for the shell's `sh` object.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Coerced, Ctx, Error, Object, Result, Value,
};

use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    database::{mongo, of_helper as database},
    errors::{self, validate_argument, validate_arguments, ArgumentType as Arg, Signature},
    js::{argument, call, object, truthy, Builtin},
};

pub(crate) mod status;

pub(crate) fn chunk_filter<'js>(
    entry: &Object<'js>,
    namespace: impl FnOnce() -> Result<Value<'js>>,
) -> Result<Object<'js>> {
    let ctx = entry.ctx();
    let object: Object = Builtin::Object.get(ctx)?;
    if call::<bool>(&object, "hasOwn", (entry.clone(), "timestamp"))? {
        Ok(object!(ctx; "uuid" => entry.get::<_, Value>("uuid")?))
    } else {
        Ok(object!(ctx; "ns" => namespace()?))
    }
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
    let uri: Coerced<String> = mongo(&database(&shard)?)?.get("_redactedUri")?;
    let name: Coerced<String> = database(&shard)?.get("_name")?;
    Ok(format!("Shard class connected to {} via db {}", uri.0, name.0))
}

fn admin<'js>(This(shard): This<Object<'js>>, cmd: Object<'js>) -> Result<Value<'js>> {
    crate::command::run_named(&mongo(&database(&shard)?)?, "admin", cmd, Default::default())
}

pub fn warn_if_not_mongos(mongo: Object<'_>) -> Result<()> {
    let result = call::<Object>(&mongo, "_hello", ()).and_then(|hello| crate::native::is_mongos(&hello));
    let is_mongos = match result {
        Ok(router) => router,
        Err(Error::Exception) => {
            let _ = mongo.ctx().catch();
            false
        }
        Err(_) => false,
    };
    if !is_mongos {
        crate::warnings::once(mongo.ctx(), "Warning: MongoshWarning: [SHAPI-10003] You are not connected to a mongos. This command may not work as expected.");
    }
    Ok(())
}

fn config<'js>(This(shard): This<Object<'js>>) -> Result<Object<'js>> {
    warn_if_not_mongos(mongo(&database(&shard)?)?)?;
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
    crate::warnings::deprecated(shard.ctx(), "Starting in MongoDB 6.0.3, automatic chunk splitting is not performed. This is because of balancing policy improvements. Auto-splitting commands still exist, but do not perform an operation. For details, see Balancing Policy Changes: https://www.mongodb.com/docs/manual/release-notes/6.0/#balancing-policy-changes\n");
    set_setting(shard, "autosplit", enabled)
}

fn get_status<'js>(This(shard): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = shard.ctx();
    let verbose = argument(ctx, &args, 0).get::<Coerced<bool>>()?.0;
    let db = argument(ctx, &args, 1);
    let supplied_database = db.get::<Coerced<bool>>()?.0;
    let config = if supplied_database { db.get::<Object>()? } else { call(&shard, "_config", ())? };
    let result = status::printable_status(config, verbose, !supplied_database)?;
    let command_result = ShellClass::CommandResult.constructor(ctx);
    command_result.construct(("StatsResult", result))
}

/// A method that sends its arguments as one admin command.
#[derive(Clone, Copy)]
struct RawCommand {
    method: &'static str,
    signature: &'static Signature,
    command: &'static str,
    /// The command fields that take the arguments after the first.
    fields: &'static [&'static str],
    constant: Option<(&'static str, Constant)>,
}

#[derive(Clone, Copy)]
enum Constant {
    Bool(bool),
    Null,
}

impl RawCommand {
    /// A method that is named after its command.
    const fn new(method: &'static str, signature: &'static Signature) -> Self {
        Self { method, signature, command: method, fields: &[], constant: None }
    }

    const fn command(self, command: &'static str) -> Self {
        Self { command, ..self }
    }

    const fn fields(self, fields: &'static [&'static str]) -> Self {
        Self { fields, ..self }
    }

    const fn constant(self, field: &'static str, value: Constant) -> Self {
        Self { constant: Some((field, value)), ..self }
    }

    fn register(self, class: &mut ClassBuilder<'_>, description: &'static str) -> Result<()> {
        let length = if self.fields.is_empty() { self.signature.len() } else { self.fields.len() + 1 };
        crate::js::method(&class.proto, self.method, length, move |This(shard), args| raw_command(shard, args, self))?;
        class.describe(self.method, description);
        Ok(())
    }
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
    match spec.constant {
        Some((key, Constant::Bool(value))) => cmd.set(key, value)?,
        Some((key, Constant::Null)) => cmd.set(key, Value::new_null(ctx.clone()))?,
        None => {}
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
    let object: Object = Builtin::Object.get(ctx)?;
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
    let object: Object = Builtin::Object.get(ctx)?;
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

/// Sharding databases and collections, and adding shards.
fn register_setup(class: &mut ClassBuilder<'_>) -> Result<()> {
    crate::js::methods! { in class;
        "_admin"(1) => admin;
        "_config"(0) => config;
        "_setting"(2) => setting;
        "_setBalancing"(2) => set_balancing;
    }
    RawCommand::new("enableSharding", &[&[Arg::String], &[Arg::Undefined, Arg::String]])
        .fields(&["primaryShard"])
        .register(class, "Creates a database in the cluster, optionally on a chosen primary shard.")?;
    RawCommand::new("commitReshardCollection", NAMESPACE)
        .register(class, "Forces a resharding operation to finish its commit phase.")?;
    RawCommand::new("abortReshardCollection", NAMESPACE)
        .register(class, "Aborts a resharding operation in progress.")?;
    crate::js::methods! { in class;
        "shardCollection"(4) => |This(shard), args| shard_collection(shard, args, "shardCollection"), "Shards a collection on the given shard key.";
        "reshardCollection"(4) => |This(shard), args| shard_collection(shard, args, "reshardCollection"), "Changes the shard key of a sharded collection.";
        "status"(2) => get_status, "Prints the sharding configuration, balancer state and chunk distribution. Pass true for more detail.";
    }
    RawCommand::new("addShard", NAMESPACE)
        .fields(&["name"])
        .register(class, "Adds a shard (replica set connection string) to the cluster.")?;
    Ok(())
}

/// Zones and their older names, tags.
fn register_zones(class: &mut ClassBuilder<'_>) -> Result<()> {
    RawCommand::new("addShardToZone", NAMESPACE_AND_NAME)
        .fields(&["zone"])
        .register(class, "Assigns a shard to a zone.")?;
    crate::js::methods! { in class;
        "addShardTag"(2) => |This(shard), args| zone_alias(shard, args, "addShardTag", "addShardToZone", "addShardToZone", NAMESPACE_AND_NAME), "Alias of addShardToZone.";
    }
    RawCommand::new("updateZoneKeyRange", NAMED_ZONE_RANGE)
        .fields(&["min", "max", "zone"])
        .register(class, "Assigns a range of shard key values to a zone.")?;
    crate::js::methods! { in class;
        "addTagRange"(4) => |This(shard), args| zone_alias(shard, args, "addTagRange", "updateZoneKeyRange", "updateZoneKeyRange", NAMED_ZONE_RANGE), "Alias of updateZoneKeyRange.";
    }
    RawCommand::new("removeRangeFromZone", ZONE_RANGE)
        .command("updateZoneKeyRange")
        .fields(&["min", "max"])
        .constant("zone", Constant::Null)
        .register(class, "Removes the zone assignment of a range of shard key values.")?;
    crate::js::methods! { in class;
        "removeTagRange"(3) => |This(shard), args| zone_alias(shard, args, "removeTagRange", "removeRangeFromZone", "updateZoneKeyRange", ZONE_RANGE), "Alias of updateZoneKeyRange.";
    }
    RawCommand::new("removeShardFromZone", NAMESPACE_AND_NAME)
        .fields(&["zone"])
        .register(class, "Removes a shard from a zone.")?;
    crate::js::methods! { in class;
        "removeShardTag"(2) => |This(shard), args| zone_alias(shard, args, "removeShardTag", "removeShardFromZone", "removeShardFromZone", NAMESPACE_AND_NAME), "Alias of removeShardFromZone.";
    }
    Ok(())
}

/// Splitting and moving chunks.
fn register_chunks(class: &mut ClassBuilder<'_>) -> Result<()> {
    crate::js::methods! { in class;
        "enableAutoSplit"(0) => |This(shard)| set_autosplit(shard, true), "Enables automatic chunk splitting (servers before 6.0.3).";
        "disableAutoSplit"(0) => |This(shard)| set_autosplit(shard, false), "Disables automatic chunk splitting (servers before 6.0.3).";
    }
    RawCommand::new("splitAt", NAMESPACE_AND_QUERY)
        .command("split")
        .fields(&["middle"])
        .register(class, "Splits a chunk at the given shard key value.")?;
    RawCommand::new("splitFind", NAMESPACE_AND_QUERY)
        .command("split")
        .fields(&["find"])
        .register(class, "Splits the chunk containing the matching document at its median.")?;
    RawCommand::new("moveChunk", &[&[Arg::String], &[Arg::Object], &[Arg::String]])
        .fields(&["find", "to"])
        .register(class, "Moves the chunk containing the matching document to another shard.")?;
    RawCommand::new(
        "moveRange",
        &[&[Arg::String], &[Arg::String], &[Arg::Object, Arg::Undefined], &[Arg::Object, Arg::Undefined]],
    )
    .fields(&["toShard", "min", "max"])
    .register(class, "Moves a range of shard key values to another shard.")?;
    RawCommand::new("balancerCollectionStatus", NAMESPACE)
        .register(class, "Reports whether the chunks of a collection are balanced.")?;
    Ok(())
}

/// The balancer and the automatic merging of chunks.
fn register_balancer(class: &mut ClassBuilder<'_>) -> Result<()> {
    crate::js::methods! { in class;
        "enableBalancing"(1) => |This(shard), args| balance_collection(shard, args, "enableBalancing", false), "Lets the balancer move chunks of a collection.";
        "disableBalancing"(1) => |This(shard), args| balance_collection(shard, args, "disableBalancing", true), "Stops the balancer from moving chunks of a collection.";
        "getBalancerState"(0) => get_balancer_state, "Returns true when the balancer is enabled.";
    }
    RawCommand::new("isBalancerRunning", &[])
        .command("balancerStatus")
        .register(class, "Returns the balancer status, including whether a round is in progress.")?;
    crate::js::methods! { in class;
        "startBalancer"(1) => |This(shard), args| balancer(shard, args, "startBalancer", "balancerStart"), "Enables the balancer.";
        "stopBalancer"(1) => |This(shard), args| balancer(shard, args, "stopBalancer", "balancerStop"), "Disables the balancer and waits for the current round to end.";
        "setBalancerState"(1) => set_balancer_state, "Enables or disables the balancer.";
        "getShardedDataDistribution"(1) => data_distribution, "Returns a cursor over the data distribution of sharded collections.";
        "startAutoMerger"(0) => |This(shard)| set_setting(shard, "automerge", true), "Enables automatic merging of chunks.";
        "stopAutoMerger"(0) => |This(shard)| set_setting(shard, "automerge", false), "Disables automatic merging of chunks.";
        "isAutoMergerEnabled"(0) => auto_merger_enabled, "Returns whether automatic chunk merging is enabled.";
        "disableAutoMerger"(1) => |This(shard), args| auto_merge_collection(shard, args, "disableAutoMerger", false), "Disables automatic chunk merging for one collection.";
        "enableAutoMerger"(1) => |This(shard), args| auto_merge_collection(shard, args, "enableAutoMerger", true), "Re-enables automatic chunk merging for one collection.";
        "checkMetadataConsistency"(1) => check_metadata, "Returns a cursor over sharding metadata inconsistencies in the cluster.";
        "shardAndDistributeCollection"(4) => shard_and_distribute, "Shards a collection and immediately redistributes its data.";
    }
    Ok(())
}

/// Moving unsharded collections, and draining shards.
fn register_moves(class: &mut ClassBuilder<'_>) -> Result<()> {
    RawCommand::new("moveCollection", NAMESPACE_AND_NAME)
        .fields(&["toShard"])
        .register(class, "Moves an unsharded collection to another shard.")?;
    RawCommand::new("abortMoveCollection", NAMESPACE)
        .register(class, "Aborts a moveCollection operation in progress.")?;
    RawCommand::new("unshardCollection", NAMESPACE_AND_NAME)
        .fields(&["toShard"])
        .register(class, "Turns a sharded collection back into an unsharded one.")?;
    RawCommand::new("abortUnshardCollection", NAMESPACE)
        .register(class, "Aborts an unshardCollection operation in progress.")?;
    crate::js::methods! { in class;
        "listShards"(0) => list_shards, "Returns the shards of the cluster.";
        "isConfigShardEnabled"(0) => config_shard_enabled, "Reports whether the config server also acts as a shard.";
    }
    RawCommand::new("enableMigrations", &[&[Arg::Any]])
        .command("setAllowMigrations")
        .constant("allowMigrations", Constant::Bool(true))
        .register(class, "Allows chunk migrations for a collection.")?;
    RawCommand::new("disableMigrations", &[&[Arg::Any]])
        .command("setAllowMigrations")
        .constant("allowMigrations", Constant::Bool(false))
        .register(class, "Blocks chunk migrations for a collection.")?;
    RawCommand::new("getTransitionToDedicatedConfigServerStatus", &[])
        .register(class, "Reports progress of moving data off a config shard.")?;
    RawCommand::new("shardDrainingStatus", &[&[Arg::Undefined, Arg::String]])
        .register(class, "Reports progress of draining a shard that is being removed.")?;
    Ok(())
}

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    let mut class = ClassBuilder::new(ctx, ShellClass::Shard, "The Shard Class")?.manual("js-sharding");
    class.printable(printable)?;
    register_setup(&mut class)?;
    register_zones(&mut class)?;
    register_chunks(&mut class)?;
    register_balancer(&mut class)?;
    register_moves(&mut class)?;
    class.finish(1, new_shard).map(drop)
}
