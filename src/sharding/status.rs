//! Collect the configuration, balancer, migration, and chunk details for sh.status().

use mongodb::bson::{doc, DateTime, Document};
use rquickjs::{
    function::This, object::Property, Array, Atom, Coerced, Constructor, Ctx, Error, Function, Object, Result, Symbol,
    Value,
};

use super::call;
use crate::{
    convert::Conv,
    errors::{self, ErrorClass, ErrorCode},
    js::{number::to_i64, object, Builtin, ShellSymbol},
};
use metadata::Chunks;

mod metadata;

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
    let date: Object = Builtin::Date.get(ctx)?;
    let now: f64 = call(&date, "now", ())?;
    let label =
        if time >= now - ACTIVE_THRESHOLD_MS as f64 { "active mongoses" } else { "most recently active mongoses" };
    let query = doc! { "ping": { "$gt": DateTime::from_millis(to_i64(time) - ACTIVE_THRESHOLD_MS) } };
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
    let ctor: Constructor = Builtin::Date.get(ctx)?;
    let yesterday: Object = ctor.construct(())?;
    let day: i32 = call(&yesterday, "getDate", ())?;
    let millis: f64 = call(&yesterday, "setDate", (day - 1,))?;
    let yesterday = DateTime::from_millis(to_i64(millis));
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
    let object: Object = Builtin::Object.get(&ctx)?;
    let row: Object = call(&object, "assign", (Object::new(ctx.clone())?, row))?;
    let opts: Object =
        call(&object, "assign", (Object::new(ctx.clone())?, opts, object!(ctx; "breakLength" => f64::INFINITY)))?;
    inspect.call((row, opts))
}

fn show_chunk_details(total: f64, verbose: bool) -> bool {
    verbose || total < 20.0 || total.is_nan()
}

fn chunk_details<'js>(ctx: &Ctx<'js>, chunks: &Chunks<'js>, verbose: bool) -> Result<Array<'js>> {
    let list = Array::new(ctx.clone())?;
    if !show_chunk_details(chunks.total, verbose) {
        list.set(0, "too many chunks to print, use verbose if you want to force print")?;
        return Ok(list);
    }

    let custom: Symbol = ShellSymbol::Inspect.get(ctx);
    let inspect = Function::new(ctx.clone(), inspect_chunk)?;
    for (index, row) in chunks.details.iter().enumerate() {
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

/// Migrations can be off for a collection whose balancing setting is on.
fn allows_migrations(collection: &Object<'_>) -> Result<bool> {
    for key in ["permitMigrations", "allowMigrations"] {
        if collection.get::<_, Value>(key)?.as_bool() == Some(false) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn collection_header<'js>(entry: &Object<'js>) -> Result<Object<'js>> {
    let ctx = entry.ctx();
    Ok(object!(ctx; "shardKey" => entry.get::<_, Value>("key")?,
        "unique" => flag(entry, "unique", false)?, "balancing" => flag(entry, "noBalance", true)?,
        "allowMigrations" => allows_migrations(entry)?))
}

fn collection_status<'js>(
    info: Object<'js>,
    chunks: &Chunks<'js>,
    tags: &[Object<'js>],
    verbose: bool,
) -> Result<Object<'js>> {
    let ctx = info.ctx();
    let metadata = Array::new(ctx.clone())?;
    for (index, shard) in chunks.counts.iter().enumerate() {
        metadata.set(
            index,
            object!(ctx; "shard" => shard.get::<_, Value>("shard")?,
            "nChunks" => shard.get::<_, Value>("nChunks")?),
        )?;
    }
    info.set("chunkMetadata", metadata)?;
    info.set("chunks", chunk_details(ctx, chunks, verbose)?)?;
    let list = Array::new(ctx.clone())?;
    for (index, tag) in tags.iter().enumerate() {
        list.set(index, object!(ctx;
            "tag" => tag.get::<_, Value>("tag")?, "min" => tag.get::<_, Value>("min")?, "max" => tag.get::<_, Value>("max")?,
        ))?;
    }
    info.set("tags", list)?;
    Ok(info)
}

fn database_status<'js>(
    config: &Object<'js>,
    chunks: &Object<'js>,
    verbose: bool,
    batch_metadata: bool,
) -> Result<Array<'js>> {
    let ctx = config.ctx();
    let databases = new_database_list(config)?;
    let names = databases.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>();
    let reader = metadata::Reader::new(config, chunks, &names, verbose, batch_metadata)?;
    let result = Array::new(ctx.clone())?;
    for (index, (name, database)) in databases.into_iter().enumerate() {
        let collections = Object::new(ctx.clone())?;
        reader.for_each_collection(&name, |entry| {
            let namespace = Atom::from_value(ctx.clone(), &entry.get::<_, Value>("_id")?)?;
            let header = collection_header(entry)?;
            let info = reader.with_details(entry, |chunks, tags| collection_status(header, chunks, tags, verbose))?;
            collections.prop(namespace, Property::from(info).writable().enumerable().configurable())
        })?;
        result.set(index, object!(ctx; "database" => database, "collections" => collections))?;
    }
    Ok(result)
}

pub(crate) fn printable_status(config: Object<'_>, verbose: bool, batch_metadata: bool) -> Result<Object<'_>> {
    let ctx = config.ctx();
    let chunks = collection(&config, "chunks")?;
    let version = collection(&config, "version")?;
    let Some(version) = call::<Option<Object>>(&version, "findOne", ())? else {
        return Err(errors::coded(ctx, ErrorClass::MongoshInvalidInputError, ErrorCode::NotMongos, "This db does not have sharding enabled. Be sure you are connecting to a mongos from the shell and not to a mongod."));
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

    result.set("databases", database_status(&config, &chunks, verbose, batch_metadata)?)?;
    version.remove("currentVersion")?;
    Ok(result)
}
