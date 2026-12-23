//! Collection statistics commands and reduction of per-shard results.

use rquickjs::{function::This, Array, Coerced, Error, Exception, IntoJs, Object, Result, Value};

use super::{active_namespace, full_name_method, invalid, or_object, text};
use crate::{
    collection::{array, reads, to_number},
    errors::{self, ErrorClass, ErrorCode},
    handles::Collection,
    js::{assign, call, object, truthy, typeof_name, Builtin},
};

fn aggregate<'js>(collection: &Collection<'js>, stages: Array<'js>) -> Result<Array<'js>> {
    let cursor = reads::aggregation_cursor(collection, stages, Object::new(collection.ctx().clone())?)?;
    call(&cursor, "toArray", ())
}

pub(in crate::collection) fn storage_stats<'js>(
    collection: &Collection<'js>,
    options: Object<'js>,
) -> Result<Array<'js>> {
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

/// The unscaled totals over the shards of a collection.
struct Totals<'js> {
    /// Fields that are taken from the first shard that has them.
    fields: Object<'js>,
    counts: Object<'js>,
    index_sizes: Object<'js>,
    size: f64,
    max_size: f64,
    indexes: f64,
}

impl<'js> Totals<'js> {
    fn new(fields: Object<'js>) -> Result<Self> {
        let ctx = fields.ctx().clone();
        Ok(Self {
            fields,
            counts: Object::new(ctx.clone())?,
            index_sizes: Object::new(ctx)?,
            size: 0.0,
            max_size: 0.0,
            indexes: 0.0,
        })
    }

    fn add(&mut self, storage: &Object<'js>) -> Result<()> {
        let objects = to_number(storage.get("count")?)?;
        for entry in storage.props::<String, Value>() {
            let (field, value) = entry?;
            match field.as_str() {
                name if FIRST_SHARD.contains(&name) => {
                    if self.fields.get::<_, Value>(name)?.is_undefined() {
                        self.fields.set(name, value)?;
                    }
                }
                name if ADDITIVE.contains(&name) => accumulate(&self.counts, name, to_number(value)?)?,
                "avgObjSize" => self.size += to_number(value)? * objects,
                "maxSize" => self.max_size = self.max_size.max(to_number(value)?),
                "nindexes" => self.indexes = self.indexes.max(to_number(value)?),
                "indexSizes" => {
                    if let Some(sizes) = value.as_object() {
                        for size in sizes.props::<String, Value>() {
                            let (key, value) = size?;
                            accumulate(&self.index_sizes, &key, to_number(value)?)?;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn write_scaled(&self, factor: f64) -> Result<()> {
        let result = &self.fields;
        for entry in self.counts.props::<String, f64>() {
            let (field, count) = entry?;
            result.set(field.as_str(), if SCALED.contains(&field.as_str()) { count / factor } else { count })?;
        }
        result.set("indexSizes", scale_index_sizes(&self.index_sizes, factor)?)?;
        let count = to_number(self.counts.get("count")?)?;
        result.set("avgObjSize", if count > 0.0 { self.size / count } else { 0.0 })?;
        if truthy(&result.get("capped")?)? {
            result.set("maxSize", self.max_size / factor)?;
        }
        Ok(())
    }
}

/// The statistics of one shard, with its sizes scaled.
fn scaled_shard<'js>(storage: &Object<'js>, factor: f64) -> Result<Object<'js>> {
    let ctx = storage.ctx();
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
    Ok(copy)
}

/// Whether the cluster lists the collection as sharded. A user who may not
/// read the config database gets false.
fn is_sharded(collection: &Collection<'_>, namespace: &str) -> Result<bool> {
    let ctx = collection.ctx();
    let command = object!(ctx; "count" => "collections", "query" => active_namespace(ctx, namespace)?);
    match crate::command::run_named::<Object>(&collection.mongo(), "config", command, Default::default()) {
        Ok(reply) => Ok(reply.get::<_, Value>("n")?.get::<Coerced<f64>>()?.0 > 0.0),
        Err(Error::Exception) => {
            ctx.catch();
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

pub(in crate::collection) fn aggregated_stats<'js>(
    This(collection): This<Collection<'js>>,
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
    let shard_stats = Object::new(ctx.clone())?;
    if truthy(&stats.get::<Object>(0)?.get("shard")?)? {
        result.set("shards", shard_stats.clone())?;
    }
    let mut totals = Totals::new(result.clone())?;
    for shard in stats.iter::<Object>() {
        let shard = shard?;
        let storage = or_object(ctx, shard.get("storageStats")?)?;
        let storage = storage.as_object().ok_or_else(|| Exception::throw_type(ctx, "not an object"))?;
        totals.add(storage)?;
        let shard_name: Value = shard.get("shard")?;
        if truthy(&shard_name)? {
            shard_stats.set(text(shard_name)?, scaled_shard(storage, factor)?)?;
        }
    }

    let ns = full_name_method(&collection)?;
    result.set("sharded", is_sharded(&collection, &ns)?)?;
    totals.write_scaled(factor)?;
    result.set("ns", ns)?;
    result.set("nindexes", totals.indexes)?;
    result.set("scaleFactor", scale)?;
    Ok(result)
}

pub(in crate::collection) fn stats<'js>(
    This(collection): This<Collection<'js>>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let options = if options.is_number() {
        object!(ctx; "scale" => options)
    } else if options.is_null() {
        return Err(errors::nullish_property(&options, "indexDetailsKey"));
    } else {
        if !options.is_undefined() && !options.is_object() {
            let kind = typeof_name(&options);
            let string: rquickjs::Function = Builtin::String.get(ctx)?;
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

pub(in crate::collection) fn size_stat<'js>(collection: &Collection<'js>, key: &str) -> Result<Value<'js>> {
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
    This(collection): This<Collection<'js>>,
    options: Value<'js>,
) -> Result<Array<'js>> {
    let ctx = collection.ctx();
    aggregate(
        &collection,
        array(ctx, [object!(ctx; "$collStats" => object!(ctx; "latencyStats" => or_object(ctx, options)?))])?,
    )
}
