//! Collection statistics commands and reduction of per-shard results.

use crate::errors;
use crate::errors::{ErrorClass, ErrorCode};
use rquickjs::{function::This, Array, Coerced, Error, Exception, IntoJs, Object, Result, Value};

use crate::js::{assign, call, object, truthy, typeof_name};

use super::{active_namespace, array, full_name_method, invalid, mongo, or_object, reads, text, to_number};

fn aggregate<'js>(collection: &Object<'js>, stages: Array<'js>) -> Result<Array<'js>> {
    let cursor = reads::aggregation_cursor(collection, stages, Object::new(collection.ctx().clone())?)?;
    call(&cursor, "toArray", ())
}

pub(in crate::collection) fn storage_stats<'js>(collection: &Object<'js>, options: Object<'js>) -> Result<Array<'js>> {
    let ctx = collection.ctx();
    aggregate(collection, array(ctx, [object!(ctx; "$collStats" => object!(ctx; "storageStats" => options))])?)
}

const ADDITIVE: &[&str] = &["count", "size", "storageSize", "totalIndexSize", "totalSize", "numOrphanDocs"];
const FIRST_SHARD: &[&str] =
    &["userFlags", "capped", "max", "paddingFactorNote", "indexDetails", "wiredTiger", "timeseries"];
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

pub(in crate::collection) fn aggregated_stats<'js>(
    This(collection): This<Object<'js>>,
    scale: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let stats = storage_stats(&collection, object!(ctx; "scale" => 1))?;
    if stats.is_empty() {
        return Err(errors::coded(
            ctx,
            ErrorClass::MongoshRuntimeError,
            ErrorCode::NotConnected,
            format!("Error running $collStats aggregation stage on {}", full_name_method(&collection)?),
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
    let sharded = crate::command::run_named::<Object>(
        &mongo(&collection)?,
        "config",
        object!(ctx; "count" => "collections", "query" => active_namespace(ctx, &ns)?),
        Default::default(),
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

pub(in crate::collection) fn stats<'js>(
    This(collection): This<Object<'js>>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let options = if options.is_number() {
        object!(ctx; "scale" => options)
    } else if options.is_null() {
        return Err(crate::errors::nullish_property(&options, "indexDetailsKey"));
    } else {
        if !options.is_undefined() && !options.is_object() {
            let kind = typeof_name(&options);
            let string: rquickjs::Function = ctx.globals().get("String")?;
            let value: String = string.call((options,))?;
            return Err(Exception::throw_type(ctx, &format!("Cannot create property 'scale' on {kind} '{value}'")));
        }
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

pub(in crate::collection) fn size_stat<'js>(collection: &Object<'js>, key: &str) -> Result<Value<'js>> {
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

pub(in crate::collection) fn latency_stats<'js>(
    This(collection): This<Object<'js>>,
    options: Value<'js>,
) -> Result<Array<'js>> {
    let ctx = collection.ctx();
    aggregate(
        &collection,
        array(ctx, [object!(ctx; "$collStats" => object!(ctx; "latencyStats" => or_object(ctx, options)?))])?,
    )
}
