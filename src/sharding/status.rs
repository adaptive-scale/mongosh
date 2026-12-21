//! Collect the configuration, balancer, migration, and chunk details for sh.status().

use mongodb::bson::{doc, DateTime, Document, Regex};
use rquickjs::{
    function::This, object::Property, Array, Atom, Coerced, Constructor, Ctx, Error, Function, Object, Result, Symbol,
    Value,
};

use super::{call, invalid_input};
use crate::js::object;
use crate::{convert::Conv, engine::msh};

fn document<'js>(ctx: &Ctx<'js>, doc: Document) -> Result<Value<'js>> {
    Conv::new(ctx)?.document_to_js(&doc)
}

fn collection<'js>(db: &Object<'js>, name: &str) -> Result<Object<'js>> {
    call(db, "getCollection", (name,))
}

fn find<'js>(collection: &Object<'js>, filter: impl rquickjs::function::IntoArgs<'js>) -> Result<Object<'js>> {
    call(collection, "find", filter)
}

fn sort<'js>(cursor: Object<'js>, spec: Document) -> Result<Object<'js>> {
    let order = document(cursor.ctx(), spec)?;
    call(&cursor, "sort", (order,))
}

fn aggregate<'js>(collection: &Object<'js>, pipeline: Vec<Document>) -> Result<Array<'js>> {
    let ctx = collection.ctx();
    let conv = Conv::new(ctx)?;
    let stages = Array::new(ctx.clone())?;
    for (index, stage) in pipeline.iter().enumerate() {
        stages.set(index, conv.document_to_js(stage)?)?;
    }
    let cursor: Object = call(collection, "aggregate", (stages,))?;
    call(&cursor, "toArray", ())
}

fn option_yes(enabled: bool) -> &'static str {
    if enabled {
        "yes"
    } else {
        "no"
    }
}

fn find_status<'js>(db: &Object<'js>, name: &str, sort_field: &str) -> Result<Array<'js>> {
    let cursor = find(&collection(db, name)?, ())?;
    call(&sort(cursor, doc! { sort_field: 1 })?, "toArray", ())
}

fn mongos<'js>(report: &Object<'js>, config: &Object<'js>, verbose: bool) -> Result<()> {
    const ACTIVE_THRESHOLD_MS: i64 = 60_000;
    let ctx = config.ctx();
    let mongos = collection(config, "mongos")?;
    let cursor = sort(find(&mongos, ())?, doc! { "ping": -1 })?;
    let first: Object = call(&cursor, "limit", (1,))?;
    let Some(most_recent) = call::<Option<Object>>(&first, "tryNext", ())? else {
        return report.set("most recently active mongoses", "none");
    };
    let ping: Object = most_recent.get("ping")?;
    let time: f64 = call(&ping, "getTime", ())?;
    let date: Object = ctx.globals().get("Date")?;
    let now: f64 = call(&date, "now", ())?;
    let label =
        if time >= now - ACTIVE_THRESHOLD_MS as f64 { "active mongoses" } else { "most recently active mongoses" };
    let query = doc! { "ping": { "$gt": DateTime::from_millis(time as i64 - ACTIVE_THRESHOLD_MS) } };
    if verbose {
        let cursor = sort(find(&mongos, (document(ctx, query)?,))?, doc! { "ping": -1 })?;
        report.set(label, call::<Array>(&cursor, "toArray", ())?)
    } else {
        let entries = aggregate(
            &mongos,
            vec![
                doc! { "$match": query },
                doc! { "$group": { "_id": "$mongoVersion", "num": { "$sum": 1 } } },
                doc! { "$sort": { "num": -1 } },
            ],
        )?;
        let versions = Array::new(ctx.clone())?;
        for (index, entry) in entries.iter::<Object>().enumerate() {
            let entry = entry?;
            let key = Atom::from_value(ctx.clone(), &entry.get::<_, Value>("_id")?)?;
            let counts = Object::new(ctx.clone())?;
            let number: Value = entry.get("num")?;
            counts.prop(key, Property::from(number).writable().enumerable().configurable())?;
            versions.set(index, counts)?;
        }
        report.set(label, versions)
    }
}

fn settings<'js>(db: &Object<'js>, report: &Object<'js>, version: &Object<'js>) -> Result<()> {
    let ctx = db.ctx();
    let settings = collection(db, "settings")?;
    let autosplit: Option<Object> = call(&settings, "findOne", (object!(ctx; "_id" => "autosplit"),))?;
    let autosplit = match autosplit {
        Some(autosplit) => autosplit.get::<_, Coerced<bool>>("enabled")?.0,
        None => true,
    };
    report.set("autosplit", object!(ctx; "Currently enabled" => option_yes(autosplit)))?;
    if let Some(doc) = call::<Option<Object>>(&settings, "findOne", (object!(ctx; "_id" => "automerge"),))? {
        let enabled = doc.get::<_, Coerced<bool>>("enabled")?.0;
        report.set("automerge", object!(ctx; "Currently enabled" => option_yes(enabled)))?;
    }

    let balancer: Option<Object> = call(&settings, "findOne", (object!(ctx; "_id" => "balancer"),))?;
    let enabled = match balancer {
        Some(doc) => !doc.get::<_, Coerced<bool>>("stopped")?.0,
        None => true,
    };
    let running = match call::<Object>(db, "adminCommand", (object!(ctx; "balancerStatus" => 1),))
        .and_then(|status| status.get::<_, Coerced<bool>>("inBalancerRound"))
    {
        Ok(running) => option_yes(running.0),
        Err(Error::Exception) => {
            let _ = ctx.catch();
            "unknown"
        }
        Err(_) => "unknown",
    };
    let balancer = object!(ctx; "Currently enabled" => option_yes(enabled), "Currently running" => running);
    let protocol: Value = version.get("currentVersion")?;
    if protocol.is_undefined()
        || protocol.get::<Coerced<f64>>()?.0 > 5.0
        || version.get::<_, Coerced<bool>>("clusterId")?.0
    {
        balancer_rounds(db, &balancer)?;
        migrations(db, &balancer)?;
    }
    report.set("balancer", balancer)
}

fn balancer_rounds<'js>(db: &Object<'js>, balancer: &Object<'js>) -> Result<()> {
    let ctx = db.ctx();
    let actionlog = collection(db, "actionlog")?;
    let cursor = sort(find(&actionlog, (object!(ctx; "what" => "balancer.round"),))?, doc! { "time": -1 })?;
    let cursor: Object = call(&cursor, "limit", (5,))?;
    let rounds: Array = call(&cursor, "toArray", ())?;
    let mut count = 0;
    let mut first = None;
    for round in rounds.iter::<Object>() {
        let round = round?;
        if let Some(details) = round.get::<_, Value>("details")?.into_object() {
            if details.get::<_, Coerced<bool>>("errorOccurred")?.0 {
                count += 1;
                if count == 1 {
                    first = Some((details.get::<_, Value>("errmsg")?, round.get::<_, Value>("time")?));
                }
            }
        }
    }
    balancer.set("Failed balancer rounds in last 5 attempts", count)?;
    if let Some((error, time)) = first {
        balancer.set("Last reported error", error)?;
        balancer.set("Time of Reported error", time)?;
    }
    Ok(())
}

fn migrations<'js>(db: &Object<'js>, balancer: &Object<'js>) -> Result<()> {
    let ctx = db.ctx();
    let ctor: Constructor = ctx.globals().get("Date")?;
    let yesterday: Object = ctor.construct(())?;
    let day: i32 = call(&yesterday, "getDate", ())?;
    let millis: f64 = call(&yesterday, "setDate", (day - 1,))?;
    let yesterday = DateTime::from_millis(millis as i64);
    let changelog = collection(db, "changelog")?;
    let successful = aggregate(
        &changelog,
        vec![
            doc! { "$match": { "time": { "$gt": yesterday }, "what": "moveChunk.from",
            "details.errmsg": { "$exists": false }, "details.note": "success" } },
            doc! { "$group": { "_id": { "msg": "$details.errmsg" }, "count": { "$sum": 1 } } },
            doc! { "$project": { "_id": { "$ifNull": ["$_id.msg", "Success"] }, "count": "$count" } },
        ],
    )?;
    let failed = aggregate(
        &changelog,
        vec![
            doc! { "$match": { "time": { "$gt": yesterday }, "what": "moveChunk.from",
            "$or": [{ "details.errmsg": { "$exists": true } }, { "details.note": { "$ne": "success" } }] } },
            doc! { "$group": { "_id": { "msg": "$details.errmsg", "from": "$details.from", "to": "$details.to" },
            "count": { "$sum": 1 } } },
            doc! { "$project": { "_id": { "$ifNull": ["$_id.msg", "aborted"] }, "from": "$_id.from", "to": "$_id.to" } },
        ],
    )?;
    let label = "Migration Results for the last 24 hours";
    if successful.is_empty() && failed.is_empty() {
        return balancer.set(label, "No recent migrations");
    }
    let summary = Object::new(ctx.clone())?;
    for entry in successful.iter::<Object>().chain(failed.iter::<Object>()) {
        let entry = entry?;
        let count = Atom::from_value(ctx.clone(), &entry.get::<_, Value>("count")?)?;
        let message = entry.get::<_, Coerced<String>>("_id")?.0;
        if message == "Success" {
            summary.set(count, message)?;
        } else {
            let from = entry.get::<_, Coerced<String>>("from")?.0;
            let to = entry.get::<_, Coerced<String>>("to")?.0;
            summary.set(count, format!("Failed with error '{message}', from {from} to {to}"))?;
        }
    }
    balancer.set(label, summary)
}

fn new_database_list<'js>(db: &Object<'js>) -> Result<Vec<(String, Object<'js>)>> {
    let databases = find_status(db, "databases", "_id")?;
    let mut out = Vec::with_capacity(databases.len() + 1);
    for database in databases.iter::<Object>() {
        let database = database?;
        out.push((database.get("_id")?, database));
    }
    out.push(("config".to_owned(), object!(db.ctx(); "_id" => "config", "primary" => "config", "partitioned" => true)));
    out.sort_by(|(left, _), (right, _)| left.cmp(right));
    Ok(out)
}

fn sharded_collections<'js>(config: &Object<'js>, db_name: &str) -> Result<Array<'js>> {
    let regex = Regex { pattern: format!("^{}\\.", regex::escape(db_name)), options: String::new() };
    let query = doc! { "_id": regex, "$or": [{ "unsplittable": { "$exists": false } }, { "unsplittable": false }] };
    let cursor = find(&collection(config, "collections")?, (document(config.ctx(), query)?,))?;
    call(&sort(cursor, doc! { "_id": 1 })?, "toArray", ())
}

fn flag<'js>(collection: &Object<'js>, key: &str, invert: bool) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let value: Value = collection.get(key)?;
    let enabled = value.get::<Coerced<bool>>()?.0 ^ invert;
    if value.is_bool() || value.is_undefined() {
        return Ok(Value::new_bool(ctx.clone(), enabled));
    }
    let detail = Array::new(ctx.clone())?;
    detail.set(0, enabled)?;
    detail.set(1, object!(ctx; key => value))?;
    Ok(detail.into_value())
}

fn inspect_chunk<'js>(
    ctx: Ctx<'js>,
    This(row): This<Object<'js>>,
    _depth: Value<'js>,
    opts: Value<'js>,
    inspect: Function<'js>,
) -> Result<Value<'js>> {
    let object: Object = ctx.globals().get("Object")?;
    let row: Object = call(&object, "assign", (Object::new(ctx.clone())?, row))?;
    let opts: Object =
        call(&object, "assign", (Object::new(ctx.clone())?, opts, object!(ctx; "breakLength" => f64::INFINITY)))?;
    inspect.call((row, opts))
}

fn chunk_details<'js>(
    ctx: &Ctx<'js>,
    chunks: &Object<'js>,
    filter: Value<'js>,
    total: f64,
    verbose: bool,
) -> Result<Array<'js>> {
    let list = Array::new(ctx.clone())?;
    if total >= 20.0 && !verbose {
        list.set(0, "too many chunks to print, use verbose if you want to force print")?;
        return Ok(list);
    }
    let cursor = sort(find(chunks, (filter,))?, doc! { "min": 1 })?;
    let rows: Array = call(&cursor, "toArray", ())?;
    let symbols: Object = msh(ctx).get("symbols")?;
    let custom: Symbol = symbols.get("inspectCustom")?;
    let inspect = Function::new(ctx.clone(), inspect_chunk)?;
    for (index, row) in rows.iter::<Object>().enumerate() {
        let row = row?;
        let record = object!(ctx;
            "min" => row.get::<_, Value>("min")?,
            "max" => row.get::<_, Value>("max")?,
            "on shard" => row.get::<_, Value>("shard")?,
            "last modified" => row.get::<_, Value>("lastmod")?,
        );
        if row.get::<_, Coerced<bool>>("jumbo")?.0 {
            record.set("jumbo", "yes")?;
        }
        record.prop(custom.clone(), Property::from(inspect.clone()))?;
        list.set(index, record)?;
    }
    Ok(list)
}

fn chunk_map<'js>(
    config: &Object<'js>,
    chunks: &Object<'js>,
    entry: &Object<'js>,
    verbose: bool,
) -> Result<Object<'js>> {
    let ctx = config.ctx();
    let info = object!(ctx; "shardKey" => entry.get::<_, Value>("key")?,
        "unique" => flag(entry, "unique", false)?, "balancing" => flag(entry, "noBalance", true)?);
    let object: Object = ctx.globals().get("Object")?;
    let namespace: Value = entry.get("_id")?;
    let filter = if call::<bool>(&object, "hasOwn", (entry.clone(), "timestamp"))? {
        object!(ctx; "uuid" => entry.get::<_, Value>("uuid")?)
    } else {
        object!(ctx; "ns" => namespace.clone())
    };
    let conv = Conv::new(ctx)?;
    let per_shard = aggregate(
        chunks,
        vec![
            doc! { "$match": conv.to_document(filter.as_value())? },
            doc! { "$group": { "_id": "$shard", "cnt": { "$sum": 1 } } },
            doc! { "$project": { "_id": 0, "shard": "$_id", "nChunks": "$cnt" } },
            doc! { "$sort": { "shard": 1 } },
        ],
    )?;
    let mut total = 0.0;
    let metadata = Array::new(ctx.clone())?;
    for (index, shard) in per_shard.iter::<Object>().enumerate() {
        let shard = shard?;
        let count: Value = shard.get("nChunks")?;
        total += count.get::<Coerced<f64>>()?.0;
        metadata.set(index, object!(ctx; "shard" => shard.get::<_, Value>("shard")?, "nChunks" => count))?;
    }
    info.set("chunkMetadata", metadata)?;
    let tag_filter =
        if filter.get::<_, Value>("uuid")?.is_undefined() { filter.clone() } else { object!(ctx; "ns" => namespace) };
    info.set("chunks", chunk_details(ctx, chunks, filter.into_value(), total, verbose)?)?;
    let tags = collection(config, "tags")?;
    let cursor = sort(find(&tags, (tag_filter,))?, doc! { "min": 1 })?;
    let tags: Array = call(&cursor, "toArray", ())?;
    let list = Array::new(ctx.clone())?;
    for (index, tag) in tags.iter::<Object>().enumerate() {
        let tag = tag?;
        list.set(index, object!(ctx;
            "tag" => tag.get::<_, Value>("tag")?, "min" => tag.get::<_, Value>("min")?, "max" => tag.get::<_, Value>("max")?,
        ))?;
    }
    info.set("tags", list)?;
    Ok(info)
}

pub fn printable_status(config: Object<'_>, verbose: bool) -> Result<Object<'_>> {
    let ctx = config.ctx();
    let chunks = collection(&config, "chunks")?;
    let version = collection(&config, "version")?;
    let Some(version) = call::<Option<Object>>(&version, "findOne", ())? else {
        return Err(invalid_input(
            ctx,
            "This db does not have sharding enabled. Be sure you are connecting to a mongos from the shell and not to a mongod.".to_owned(),
            "SHAPI-10003",
        ));
    };
    let result = object!(ctx; "shardingVersion" => version.clone(), "shards" => find_status(&config, "shards", "_id")?);
    mongos(&result, &config, verbose)?;
    settings(&config, &result, &version)?;
    let admin: Object = call(&config, "getSiblingDB", ("admin",))?;
    let distribution = aggregate(&admin, vec![doc! { "$shardedDataDistribution": {} }]);
    let distribution = match distribution {
        Ok(rows) => rows.into_value(),
        Err(Error::Exception) => {
            ctx.catch();
            Value::new_undefined(ctx.clone())
        }
        Err(error) => return Err(error),
    };
    result.set("shardedDataDistribution", distribution)?;

    let databases = Array::new(ctx.clone())?;
    for (index, (name, database)) in new_database_list(&config)?.into_iter().enumerate() {
        let collections = Object::new(ctx.clone())?;
        for entry in sharded_collections(&config, &name)?.iter::<Object>() {
            let entry = entry?;
            let name = Atom::from_value(ctx.clone(), &entry.get::<_, Value>("_id")?)?;
            let info = chunk_map(&config, &chunks, &entry, verbose)?;
            collections.prop(name, Property::from(info).writable().enumerable().configurable())?;
        }
        databases.set(index, object!(ctx; "database" => database, "collections" => collections))?;
    }
    result.set("databases", databases)?;
    version.remove("currentVersion")?;
    Ok(result)
}
