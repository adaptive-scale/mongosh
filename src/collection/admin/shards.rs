//! Collection location and distribution from sharded-cluster metadata.

use rquickjs::{
    function::{Rest, This},
    Array, Ctx, IntoJs, Object, Result, Value,
};

use super::{active_namespace, full_name_method, get, stats::storage_stats, text};
use crate::{
    classes::ShellClass,
    collection::{array, to_number},
    errors::{self, ErrorClass, ErrorCode},
    handles::Collection,
    js::{assign, call, object, truthy},
};

fn config_collection<'js>(config: &Object<'js>, name: &str) -> Result<Object<'js>> {
    call(config, "getCollection", (name,))
}

pub(super) fn admin_run<'js>(collection: &Collection<'js>, command: Object<'js>) -> Result<Value<'js>> {
    crate::command::run_named(&collection.mongo(), "admin", command, Default::default())
}

fn configured_sharded_namespace<'js>(config: &Object<'js>, ns: &str) -> Result<Option<Object<'js>>> {
    let ctx = config.ctx();
    let coll = config_collection(config, "collections")?;
    let query = active_namespace(ctx, ns)?;
    query.set("unsplittable", object!(ctx; "$ne" => true))?;
    call(&coll, "findOne", (query,))
}

pub(super) fn shard_location<'js>(This(collection): This<Collection<'js>>) -> Result<Object<'js>> {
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
    let cursor: Object = call(&collection.database(), "aggregate", (pipeline,))?;
    let locations: Array = call(&cursor, "toArray", ())?;
    if let Some(location) = locations.get::<Option<Object>>(0)? {
        return Ok(object!(ctx; "shards" => location.get::<_, Value>("shards")?,
            "sharded" => location.get::<_, Value>("sharded")?));
    }
    Err(errors::coded(
        ctx,
        ErrorClass::MongoshRuntimeError,
        ErrorCode::CommandFailed,
        format!("Error finding location information for {ns}"),
    ))
}

fn sharded_collection_info<'js>(
    collection: &Collection<'js>,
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
                errors::coded(
                    ctx,
                    ErrorClass::MongoshRuntimeError,
                    ErrorCode::CommandFailed,
                    format!("Error finding collection information for {buckets}"),
                )
            });
        }
    }
    Err(errors::coded(
        ctx,
        ErrorClass::MongoshInvalidInputError,
        ErrorCode::NotSharded,
        format!("Collection {} is not sharded", collection.name()),
    ))
}

struct ShardRow {
    shard: String,
    size: f64,
    count: f64,
    average: f64,
}

fn shard_storage(storage: &Value<'_>) -> Result<(f64, f64, f64)> {
    let count: Value = get(storage, "count")?;
    let count = if crate::js::nullish(&count) { f64::NAN } else { to_number(count)? };
    let average = to_number(get(storage, "avgObjSize")?)?;
    let orphans = to_number(get(storage, "numOrphanDocs")?)?;
    // Storage statistics still include documents awaiting range deletion.
    let size = to_number(get(storage, "size")?)? - orphans * average;
    Ok((size, count, average))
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

pub(super) fn shard_distribution<'js>(This(collection): This<Collection<'js>>) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let config = collection.mongo().database("config")?;
    let stats = storage_stats(&collection, Object::new(ctx.clone())?)?;
    let entry = sharded_collection_info(&collection, &config, &stats)?;
    let chunk_namespace = crate::sharding::chunk_filter(&entry, || entry.get("_id"))?;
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
        let (size, count, average) = shard_storage(&storage)?;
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
    ShellClass::CommandResult.construct(ctx, ("StatsResult", result))
}
