use super::*;

use crate::js::typeof_name;

fn drop_collection<'js>(This(collection): This<Object<'js>>, options: Value<'js>) -> Result<bool> {
    let ctx = collection.ctx();
    let command =
        assign(ctx, (object!(ctx; "drop" => name(&collection)?), pick(ctx, options, &["writeConcern", "comment"])?))?;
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
    truthy(&get(&get(&collection_info(&collection)?, "options")?, "capped")?)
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
    let options = object!(ctx; "session" => call::<Value>(&database(&collection)?, "_sessionHandle", ())?);
    match call::<Value>(&mongo(&collection)?, "_run", ("admin", command, options)) {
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
    required(ctx, "runCommand", std::slice::from_ref(&command), 1)?;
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
    call(&collection, "_run", (command,))
}

fn validate<'js>(This(collection): This<Object<'js>>, options: Value<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let options =
        if options.is_bool() { object!(ctx; "full" => options).into_value() } else { or_object(ctx, options)? };
    run(&collection, assign(ctx, (object!(ctx; "validate" => name(&collection)?), options))?, false)
}

fn aggregate<'js>(collection: &Object<'js>, stages: Array<'js>) -> Result<Array<'js>> {
    let cursor = reads::aggregation_cursor(collection, stages, Object::new(collection.ctx().clone())?)?;
    call(&cursor, "toArray", ())
}

fn storage_stats<'js>(collection: &Object<'js>, options: Object<'js>) -> Result<Array<'js>> {
    let ctx = collection.ctx();
    aggregate(collection, array(ctx, [object!(ctx; "$collStats" => object!(ctx; "storageStats" => options))])?)
}

const ADDITIVE: &[&str] = &["count", "size", "storageSize", "totalIndexSize", "totalSize", "numOrphanDocs"];
const FIRST_SHARD: &[&str] = &["userFlags", "capped", "max", "paddingFactorNote", "indexDetails", "wiredTiger"];
const SCALED: &[&str] = &["size", "storageSize", "totalIndexSize", "totalSize"];

fn accumulate(target: &Object<'_>, key: &str, value: f64) -> Result<()> {
    target.set(key, to_number(target.get(key)?)? + value)
}

fn scale_index_sizes<'js>(sizes: &Object<'js>, scale: f64) -> Result<Object<'js>> {
    let result = Object::new(sizes.ctx().clone())?;
    for entry in sizes.props::<String, Value>() {
        let (key, value) = entry?;
        result.set(key, to_number(value)? / scale)?;
    }
    Ok(result)
}

fn full_name_method(collection: &Object<'_>) -> Result<String> {
    call(collection, "getFullName", ())
}

fn aggregated_stats<'js>(This(collection): This<Object<'js>>, scale: Value<'js>) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let stats = storage_stats(&collection, object!(ctx; "scale" => 1))?;
    if stats.is_empty() {
        return Err(throw(
            ctx,
            "MongoshRuntimeError",
            (
                format!("Error running $collStats aggregation stage on {}", full_name_method(&collection)?),
                "SHAPI-10004",
            ),
        ));
    }
    let factor = scale.get::<Coerced<f64>>()?.0;
    let result = object!(ctx; "ok" => 1);
    let counts = Object::new(ctx.clone())?;
    let index_sizes = Object::new(ctx.clone())?;
    let shard_stats = Object::new(ctx.clone())?;
    let mut max_size: f64 = 0.0;
    let mut unscaled_size = 0.0;
    let mut nindexes: Option<f64> = None;
    if truthy(&stats.get::<Object>(0)?.get("shard")?)? {
        result.set("shards", shard_stats.clone())?;
    }

    for shard in stats.iter::<Object>() {
        let shard = shard?;
        let storage = or_object(ctx, shard.get("storageStats")?)?;
        let storage = storage.as_object().ok_or_else(|| Exception::throw_type(ctx, "not an object"))?;
        let objects = to_number(storage.get("count")?)?;
        for entry in storage.props::<String, Value>() {
            let (field, value) = entry?;
            if FIRST_SHARD.contains(&field.as_str()) {
                if result.get::<_, Value>(field.as_str())?.is_undefined() {
                    result.set(field, value)?;
                }
            } else if ADDITIVE.contains(&field.as_str()) {
                accumulate(&counts, &field, to_number(value)?)?;
            } else {
                match field.as_str() {
                    "avgObjSize" => unscaled_size += to_number(value)? * objects,
                    "maxSize" => max_size = max_size.max(to_number(value)?),
                    "nindexes" => {
                        let value = to_number(value)?;
                        nindexes = Some(nindexes.map_or(value, |count| count.max(value)));
                    }
                    "indexSizes" => {
                        if let Some(sizes) = value.as_object() {
                            for size in sizes.props::<String, Value>() {
                                let (key, value) = size?;
                                accumulate(&index_sizes, &key, to_number(value)?)?;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let shard_name: Value = shard.get("shard")?;
        if truthy(&shard_name)? {
            let copy = assign(ctx, (Object::new(ctx.clone())?, storage.clone()))?;
            for field in SCALED {
                let value: Value = copy.get(*field)?;
                if !value.is_undefined() {
                    copy.set(*field, to_number(value)? / factor)?;
                }
            }
            if let Some(sizes) = copy.get::<_, Option<Object>>("indexSizes")? {
                copy.set("indexSizes", scale_index_sizes(&sizes, factor)?)?;
            }
            shard_stats.set(text(shard_name)?, copy)?;
        }
    }

    let ns = full_name_method(&collection)?;
    let sharded = call::<Object>(
        &mongo(&collection)?,
        "_run",
        (
            "config",
            object!(ctx; "count" => "collections", "query" => active_namespace(ctx, &ns)?),
            Object::new(ctx.clone())?,
        ),
    );
    let sharded = match sharded {
        Ok(reply) => reply.get::<_, Value>("n")?.get::<Coerced<f64>>()?.0 > 0.0,
        Err(Error::Exception) => {
            ctx.catch();
            false
        }
        Err(error) => return Err(error),
    };
    result.set("sharded", sharded)?;
    for entry in counts.props::<String, f64>() {
        let (field, count) = entry?;
        result.set(field.as_str(), if SCALED.contains(&field.as_str()) { count / factor } else { count })?;
    }
    result.set("indexSizes", scale_index_sizes(&index_sizes, factor)?)?;
    let count = to_number(counts.get("count")?)?;
    result.set("avgObjSize", if count > 0.0 { unscaled_size / count } else { 0.0 })?;
    if truthy(&result.get("capped")?)? {
        result.set("maxSize", max_size / factor)?;
    }
    result.set("ns", ns)?;
    result.set("nindexes", nindexes.unwrap_or(0.0))?;
    result.set("scaleFactor", scale)?;
    Ok(result)
}

fn stats<'js>(This(collection): This<Object<'js>>, options: Value<'js>) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let options = if options.is_number() {
        object!(ctx; "scale" => options)
    } else {
        assign(ctx, (Object::new(ctx.clone())?, options))?
    };
    let key: Value = options.get("indexDetailsKey")?;
    let index: Value = options.get("indexDetailsName")?;
    if truthy(&key)? && truthy(&index)? {
        return Err(invalid(ctx, "Cannot filter indexDetails on both indexDetailsKey and indexDetailsName"));
    }
    if truthy(&key)? && typeof_name(&key) != "object" {
        return Err(invalid(
            ctx,
            format!("Expected options.indexDetailsKey to be a document, got {}", typeof_name(&key)),
        ));
    }
    if truthy(&index)? && !index.is_string() {
        return Err(invalid(
            ctx,
            format!("Expected options.indexDetailsName to be a string, got {}", typeof_name(&index)),
        ));
    }
    let scale: Value = options.get("scale")?;
    let scale = if truthy(&scale)? { scale } else { 1.into_js(ctx)? };
    let result: Object = call(&collection, "_aggregatedStats", (scale,))?;
    if !truthy(&options.get("indexDetails")?)? {
        result.remove("indexDetails")?;
        if let Some(shards) = result.get::<_, Option<Object>>("shards")? {
            for shard in shards.props::<String, Object>() {
                shard?.1.remove("indexDetails")?;
            }
        }
    }
    Ok(result)
}

pub(super) fn size_stat<'js>(collection: &Object<'js>, key: &str) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let pipeline = array(
        ctx,
        [
            object!(ctx; "$collStats" => object!(ctx; "storageStats" => Object::new(ctx.clone())?)),
            object!(ctx; "$group" => object!(ctx; "_id" => Value::new_null(ctx.clone()),
            "value" => object!(ctx; "$sum" => format!("$storageStats.{key}")))),
        ],
    )?;
    let results = aggregate(collection, pipeline)?;
    match results.get::<Option<Object>>(0)? {
        Some(result) => result.get("value"),
        None => Ok(Value::new_int(ctx.clone(), 0)),
    }
}

fn latency_stats<'js>(This(collection): This<Object<'js>>, options: Value<'js>) -> Result<Array<'js>> {
    let ctx = collection.ctx();
    aggregate(
        &collection,
        array(ctx, [object!(ctx; "$collStats" => object!(ctx; "latencyStats" => or_object(ctx, options)?))])?,
    )
}

pub(super) fn map_reduce_command<'js>(
    collection: &Object<'js>,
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
    map_reduce_with_options(collection, map, reduce, options)
}

fn code<'js>(ctx: &Ctx<'js>, source: Value<'js>) -> Result<Object<'js>> {
    msh(ctx).get::<_, Object>("bson")?.get::<_, Constructor>("Code")?.construct((source,))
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
    required(ctx, "mapReduce", &[map.clone(), reduce.clone(), options.clone()], 3)?;
    internal::<()>(ctx, "deprecated", ("Collection.mapReduce() is deprecated. Use an aggregation instead.\nSee https://mongodb.com/docs/manual/core/map-reduce for details.",))?;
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
    let (pipeline, options) = if let Some(pipeline) = pipeline.as_array() {
        (pipeline.clone(), options)
    } else {
        (Array::new(ctx.clone())?, if pipeline.is_undefined() { options } else { pipeline })
    };
    let cursor: Object = construct(
        ctx,
        "ChangeStreamCursor",
        (
            mongo(&collection)?,
            database(&collection)?,
            name(&collection)?,
            pipeline,
            or_object(ctx, options)?,
            name(&collection)?,
        ),
    )?;
    call::<Value>(&call(&cursor, "_cursor", ())?, "start", ())?;
    msh(ctx).set("currentCursor", cursor.clone())?;
    Ok(cursor)
}

fn active_namespace<'js>(ctx: &Ctx<'js>, ns: &str) -> Result<Object<'js>> {
    Ok(object!(ctx; "_id" => ns, "dropped" => object!(ctx; "$ne" => true)))
}

fn config_collection<'js>(config: &Object<'js>, name: &str) -> Result<Object<'js>> {
    call(config, "getCollection", (name,))
}

fn admin_run<'js>(collection: &Object<'js>, command: Object<'js>) -> Result<Value<'js>> {
    call(&mongo(collection)?, "_run", ("admin", command, Object::new(collection.ctx().clone())?))
}

fn configured_sharded_namespace<'js>(config: &Object<'js>, ns: &str) -> Result<Option<Object<'js>>> {
    let ctx = config.ctx();
    let coll = config_collection(config, "collections")?;
    let query = active_namespace(ctx, ns)?;
    query.set("unsplittable", object!(ctx; "$ne" => true))?;
    call(&coll, "findOne", (query,))
}

fn shard_location<'js>(This(collection): This<Object<'js>>) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let ns = full_name_method(&collection)?;
    let pipeline = array(
        ctx,
        [
            object!(ctx; "$listClusterCatalog" => object!(ctx; "shards" => true)),
            object!(ctx; "$match" => object!(ctx; "ns" => ns.as_str())),
            object!(ctx; "$project" => object!(ctx; "_id" => 0, "shards" => 1, "sharded" => 1)),
        ],
    )?;
    let cursor: Object = call(&database(&collection)?, "aggregate", (pipeline,))?;
    let locations: Array = call(&cursor, "toArray", ())?;
    if let Some(location) = locations.get::<Option<Object>>(0)? {
        return Ok(object!(ctx; "shards" => location.get::<_, Value>("shards")?,
            "sharded" => location.get::<_, Value>("sharded")?));
    }
    Err(throw(ctx, "MongoshRuntimeError", (format!("Error finding location information for {ns}"), "COMMON-10004")))
}

fn sharded_collection_info<'js>(
    collection: &Object<'js>,
    config: &Object<'js>,
    stats: &Array<'js>,
) -> Result<Object<'js>> {
    if let Some(entry) = configured_sharded_namespace(config, &full_name_method(collection)?)? {
        return Ok(entry);
    }

    let ctx = collection.ctx();
    for stat in stats.iter::<Object>() {
        let storage: Value = stat?.get("storageStats")?;
        let timeseries: Value = get(&storage, "timeseries")?;
        let buckets: Value = get(&timeseries, "bucketsNs")?;
        if let Some(buckets) = buckets.as_string() {
            let buckets = buckets.to_string()?;
            return configured_sharded_namespace(config, &buckets)?.ok_or_else(|| {
                throw(
                    ctx,
                    "MongoshRuntimeError",
                    (format!("Error finding collection information for {buckets}"), "COMMON-10004"),
                )
            });
        }
    }
    Err(throw(
        ctx,
        "MongoshInvalidInputError",
        (format!("Collection {} is not sharded", text(name(collection)?)?), "SHAPI-10001"),
    ))
}

struct ShardRow {
    shard: String,
    size: f64,
    count: f64,
    average: f64,
}

fn data_format<'js>(ctx: &Ctx<'js>, size: f64) -> Result<String> {
    crate::sharding::data_format(ctx.clone(), Rest(vec![size.into_js(ctx)?]))
}

fn percentage(value: f64, total: f64) -> f64 {
    if total == 0.0 {
        0.0
    } else {
        ((value / total) * 10000.0).floor() / 100.0
    }
}

fn shard_distribution<'js>(This(collection): This<Object<'js>>) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let config: Object = call(&mongo(&collection)?, "getDB", ("config",))?;
    let stats = storage_stats(&collection, Object::new(ctx.clone())?)?;
    let entry = sharded_collection_info(&collection, &config, &stats)?;
    let object: Object = ctx.globals().get("Object")?;
    let chunk_namespace = if call::<bool>(&object, "hasOwn", (entry.clone(), "timestamp"))? {
        object!(ctx; "uuid" => entry.get::<_, Value>("uuid")?)
    } else {
        object!(ctx; "ns" => entry.get::<_, Value>("_id")?)
    };
    let config_chunks = config_collection(&config, "chunks")?;
    let config_shards = config_collection(&config, "shards")?;
    let result = Object::new(ctx.clone())?;
    let (mut total_chunks, mut total_size, mut total_count) = (0.0, 0.0, 0.0);
    let mut rows = Vec::new();
    for stat in stats.iter::<Object>() {
        let stat = stat?;
        let name: Value = stat.get("shard")?;
        if !truthy(&name)? {
            continue;
        }
        let storage: Value = stat.get("storageStats")?;
        let chunk_query = assign(ctx, (object!(ctx; "shard" => name.clone()), chunk_namespace.clone()))?;
        let chunks: f64 = call(&config_chunks, "countDocuments", (chunk_query,))?;
        let count: Value = get(&storage, "count")?;
        let count = if crate::js::nullish(&count) { f64::NAN } else { to_number(count)? };
        let average = to_number(get(&storage, "avgObjSize")?)?;
        let orphans = to_number(get(&storage, "numOrphanDocs")?)?;
        // Storage statistics still include documents awaiting range deletion.
        let size = to_number(get(&storage, "size")?)? - orphans * average;
        let shard_info: Option<Object> = call(&config_shards, "findOne", (object!(ctx; "_id" => name.clone()),))?;
        let host = if let Some(shard_info) = shard_info { text(shard_info.get("host")?)? } else { "null".to_owned() };
        let shard = text(name)?;
        result.set(
            format!("Shard {shard} at {host}"),
            object!(ctx;
            "data" => data_format(ctx, size)?, "docs" => count, "chunks" => chunks,
            "estimated data per chunk" => data_format(ctx, if chunks == 0.0 { 0.0 } else { size / chunks })?,
            "estimated docs per chunk" => if chunks == 0.0 { 0.0 } else { (count / chunks).floor() }),
        )?;
        total_chunks += chunks;
        total_size += size;
        total_count += count;
        rows.push(ShardRow { shard, size, count, average });
    }
    let totals = object!(ctx; "data" => data_format(ctx, total_size)?, "docs" => total_count, "chunks" => total_chunks);
    for row in rows {
        totals.set(
            format!("Shard {}", row.shard),
            array(
                ctx,
                [
                    format!("{} % data", percentage(row.size, total_size)),
                    format!("{} % docs in cluster", percentage(row.count, total_count)),
                    format!("{} avg obj size on shard", data_format(ctx, row.average)?),
                ],
            )?,
        )?;
    }
    result.set("Totals", totals)?;
    construct(ctx, "CommandResult", ("StatsResult", result))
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
    method(proto, "compactStructuredEncryptionData", 0, |This(c): This<Object<'js>>| {
        run::<Value>(&c, object!(c.ctx(); "compactStructuredEncryptionData" => name(&c)?), false)
    })?;
    method(proto, "_aggregatedStats", 1, positional!(aggregated_stats; 0))?;
    method(proto, "stats", 1, positional!(stats; 0))?;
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
