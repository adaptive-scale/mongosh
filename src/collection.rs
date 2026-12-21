//! Collection methods at the shell's JavaScript boundary.

use rquickjs::{
    function::{IntoArgs, Rest, This},
    object::Property,
    Array, Atom, Coerced, Constructor, Ctx, Error, Exception, FromJs, Function, IntoJs, Object, Result, Symbol, Value,
};

use crate::{
    engine::msh,
    errors::{invalid, raise as throw},
    help,
    js::{argument, assign, call, constructor as class, method, object, pick, truthy, without},
};

// JavaScript methods receive undefined for omitted positional arguments.
macro_rules! positional {
    ($function:expr; $($index:expr),+) => {
        move |This(receiver): This<Object<'js>>, Rest(args): Rest<Value<'js>>| {
            let ctx = receiver.ctx().clone();
            ($function)(This(receiver), $(argument(&ctx, &args, $index)),+)
        }
    };
}

mod admin;
mod bulk;
mod explain;
mod indexes;
mod reads;
mod writes;

fn internal<'js, T: FromJs<'js>>(ctx: &Ctx<'js>, name: &str, args: impl IntoArgs<'js>) -> Result<T> {
    msh(ctx).get::<_, Function>(name)?.call(args)
}

fn argument_error(ctx: &Ctx<'_>, message: &str) -> Error {
    throw(ctx, "MongoInvalidArgumentError", (message,))
}

fn require_document(value: &Value<'_>, message: &str) -> Result<()> {
    if !value.is_object() || value.is_function() {
        return Err(argument_error(value.ctx(), message));
    }
    Ok(())
}

fn required<'js>(ctx: &Ctx<'js>, method: &str, args: &[Value<'js>], count: usize) -> Result<()> {
    for index in 0..count {
        if argument(ctx, args, index).is_undefined() {
            return Err(invalid(ctx, format!("Missing required argument at position {index} (Collection.{method})")));
        }
    }
    Ok(())
}

fn reject_operation_session(options: &Value<'_>) -> Result<()> {
    let Some(options) = options.as_object() else { return Ok(()) };
    // Shell sessions are attached through session.getDatabase(). The reference
    // spreads options, so only own enumerable session properties are considered.
    let session = Atom::from_str(options.ctx().clone(), "session")?;
    for key in options.keys::<Atom>() {
        let key = key?;
        if key == session && !crate::js::nullish(&options.get(key)?) {
            return Err(Exception::throw_type(options.ctx(), "o?.inTransaction is not a function"));
        }
    }
    Ok(())
}

fn or_object<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Value<'js>> {
    if truthy(&value)? {
        Ok(value)
    } else {
        Ok(Object::new(ctx.clone())?.into_value())
    }
}

fn get<'js, T: FromJs<'js>>(value: &Value<'js>, key: &str) -> Result<T> {
    if let Some(object) = value.as_object() {
        object.get(key)
    } else {
        T::from_js(value.ctx(), Value::new_undefined(value.ctx().clone()))
    }
}

fn text<'js>(value: Value<'js>) -> Result<String> {
    Ok(value.get::<Coerced<String>>()?.0)
}

fn to_number<'js>(value: Value<'js>) -> Result<f64> {
    let ctx = value.ctx();
    let bson: Object = msh(ctx).get("bson")?;
    let long: Object = bson.get("Long")?;
    if call(&long, "isLong", (value.clone(),))? {
        return call(value.as_object().unwrap(), "toNumber", ());
    }
    if truthy(&value)? {
        Ok(value.get::<Coerced<f64>>()?.0)
    } else {
        Ok(0.0)
    }
}

fn string_equals(value: &Value<'_>, expected: &str) -> Result<bool> {
    Ok(value.as_string().map(|s| s.to_string().map(|s| s == expected)).transpose()?.unwrap_or(false))
}

fn array<'js>(ctx: &Ctx<'js>, values: impl IntoIterator<Item = impl IntoJs<'js>>) -> Result<Array<'js>> {
    let array = Array::new(ctx.clone())?;
    for (index, value) in values.into_iter().enumerate() {
        array.set(index, value)?;
    }
    Ok(array)
}

fn construct<'js, T: FromJs<'js>>(ctx: &Ctx<'js>, name: &str, args: impl IntoArgs<'js>) -> Result<T> {
    msh(ctx).get::<_, Constructor>(name)?.construct(args)
}

fn database<'js>(collection: &Object<'js>) -> Result<Object<'js>> {
    collection.get("_database")
}

fn mongo<'js>(collection: &Object<'js>) -> Result<Object<'js>> {
    collection.get("_mongo")
}

fn name<'js>(collection: &Object<'js>) -> Result<Value<'js>> {
    collection.get("_name")
}

fn full_name(collection: &Object<'_>) -> Result<String> {
    let database: Value = database(collection)?.get("_name")?;
    Ok(format!("{}.{}", text(database)?, text(name(collection)?)?))
}

fn run<'js, T: FromJs<'js>>(collection: &Object<'js>, command: Object<'js>, read: bool) -> Result<T> {
    if read {
        call(collection, "_run", (command, object!(collection.ctx(); "read" => true)))
    } else {
        call(collection, "_run", (command,))
    }
}

fn run_write<'js, T: FromJs<'js>>(collection: &Object<'js>, command: Object<'js>) -> Result<T> {
    let ctx = collection.ctx();
    let options = object!(ctx; "collectionWrite" => true);
    if call::<bool>(&database(collection)?, "_inTransaction", ())? {
        // The driver otherwise inherits the transaction's read preference for
        // raw commands, even when the shell is executing a collection write.
        options.set("readPreference", object!(ctx; "mode" => "primary"))?;
    }
    call(collection, "_run", (command, options))
}

fn run_method<'js>(
    This(collection): This<Object<'js>>,
    command: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    call(&database(&collection)?, "_run", (command, options))
}

fn hide<'js>(object: &Object<'js>, name: &str, value: impl IntoJs<'js>) -> Result<()> {
    object.prop(name, Property::from(value).writable().configurable())
}

fn describe<'js>(
    constructor: &Function<'js>,
    help_text: &str,
    docs: Option<&str>,
    methods: &[(&str, &str)],
    plain: bool,
) -> Result<()> {
    let ctx = constructor.ctx();
    let name: String = constructor.get("name")?;
    let entries = Object::new(ctx.clone())?;
    for (method, description) in methods {
        entries.set(*method, *description)?;
    }
    let spec = object!(ctx; "type" => name.clone(), "help" => help_text, "methods" => entries);
    if plain {
        spec.set("plain", true)?;
    } else {
        spec.set("prefix", name)?;
    }
    if let Some(docs) = docs {
        spec.set("docs", format!("https://mongodb.com/docs/manual/reference/method/{docs}"))?;
    }
    help::describe_class(ctx.clone(), constructor.clone().into_inner(), spec)?;
    Ok(())
}

fn constructor<'js>(ctx: Ctx<'js>, mongo: Value<'js>, database: Value<'js>, name: Value<'js>) -> Result<Object<'js>> {
    let collection = Object::new(ctx)?;
    hide(&collection, "_mongo", mongo)?;
    hide(&collection, "_database", database)?;
    hide(&collection, "_name", name)?;
    Ok(collection)
}

fn explain_verbosity<'js>(ctx: Ctx<'js>, verbosity: Value<'js>) -> Result<Value<'js>> {
    match verbosity.as_bool() {
        Some(true) => "allPlansExecution".into_js(&ctx),
        Some(false) => "queryPlanner".into_js(&ctx),
        None if verbosity.is_undefined() => "queryPlanner".into_js(&ctx),
        None if verbosity.is_string() => Ok(verbosity),
        _ => Err(invalid(&ctx, "verbosity must be a string")),
    }
}

fn explain_verbosity_value<'js>(value: Value<'js>) -> Result<Value<'js>> {
    explain_verbosity(value.ctx().clone(), value)
}

fn command_explain_verbosity<'js>(explain: Value<'js>) -> Result<Value<'js>> {
    let ctx = explain.ctx().clone();
    if explain.is_string() || explain.is_bool() {
        return explain_verbosity(ctx, explain);
    }
    let verbosity: Value = get(&explain, "verbosity")?;
    if crate::js::nullish(&verbosity) {
        "allPlansExecution".into_js(&ctx)
    } else {
        Ok(verbosity)
    }
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    internals.set(
        "explainVerbosity",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>| {
            explain_verbosity(ctx.clone(), argument(&ctx, &args, 0))
        })?,
    )?;
    let proto = Object::new(ctx.clone())?;
    let symbols: Object = internals.get("symbols")?;
    proto.prop(
        symbols.get::<_, Symbol>("asPrintable")?,
        Property::from(Function::new(ctx.clone(), |This(collection): This<Object>| full_name(&collection))?)
            .writable()
            .configurable(),
    )?;
    method(&proto, "_run", 2, positional!(run_method; 0, 1))?;
    reads::register(&proto)?;
    writes::register(&proto)?;
    indexes::register(&proto)?;
    admin::register(&proto)?;
    bulk::register(&proto)?;
    explain::register(&proto)?;
    let ctor = class(proto, "Collection", 3, constructor)?;
    describe(&ctor, "Collection Class", Some("js-collection"), METHODS, false)?;
    internals.set("Collection", ctor)
}

const METHODS: &[(&str, &str)] = &[
    ("aggregate", "Runs an aggregation pipeline over the collection and returns a cursor."),
    ("bulkWrite", "Runs a list of insert, update, replace and delete operations in one call."),
    ("count", "Deprecated. Counts documents matching a query; use countDocuments instead."),
    ("countDocuments", "Counts the documents that match a query."),
    ("deleteMany", "Deletes every document that matches the filter."),
    ("deleteOne", "Deletes the first document that matches the filter."),
    ("distinct", "Returns the distinct values of a field among matching documents."),
    ("estimatedDocumentCount", "Returns a fast count of all documents from collection metadata."),
    ("find", "Returns a cursor over the documents that match a query."),
    ("findAndModify", "Finds one document and updates, replaces or removes it, returning it."),
    ("findOne", "Returns the first document that matches a query, or null."),
    ("renameCollection", "Renames the collection, optionally dropping an existing target."),
    ("findOneAndDelete", "Deletes one matching document and returns it."),
    ("findOneAndReplace", "Replaces one matching document and returns the old or new version."),
    ("findOneAndUpdate", "Updates one matching document and returns the old or new version."),
    ("insert", "Deprecated. Inserts one or more documents; use insertOne or insertMany."),
    ("insertMany", "Inserts an array of documents."),
    ("insertOne", "Inserts a single document."),
    ("isCapped", "Returns true if the collection is capped."),
    ("remove", "Deprecated. Removes matching documents; use deleteOne or deleteMany."),
    ("replaceOne", "Replaces the first document that matches the filter."),
    ("update", "Deprecated. Updates matching documents; use updateOne or updateMany."),
    ("updateMany", "Applies an update to every document that matches the filter."),
    ("updateOne", "Applies an update to the first document that matches the filter."),
    ("compactStructuredEncryptionData", "Compacts the metadata of a Queryable Encryption collection."),
    ("convertToCapped", "Converts the collection to a capped collection of the given size in bytes."),
    ("createIndexes", "Creates one index per key pattern in the given array."),
    ("createIndex", "Creates an index on the given key pattern."),
    ("ensureIndex", "Deprecated alias of createIndex."),
    ("getIndexes", "Returns the index definitions of the collection."),
    ("getIndexSpecs", "Alias of getIndexes."),
    ("getIndices", "Alias of getIndexes."),
    ("getIndexKeys", "Returns the key pattern of each index."),
    ("dropIndexes", "Drops the given indexes, or all but the _id index when called without arguments."),
    ("dropIndex", "Drops one index by name or key pattern."),
    ("totalIndexSize", "Returns the total size of all indexes in bytes."),
    ("reIndex", "Rebuilds all indexes on a standalone server."),
    ("getDB", "Returns the database this collection belongs to."),
    ("getMongo", "Returns the connection this collection uses."),
    ("dataSize", "Returns the uncompressed size of the documents in bytes."),
    ("storageSize", "Returns the storage allocated to the collection in bytes."),
    ("totalSize", "Returns the storage size plus the total index size in bytes."),
    ("drop", "Drops the collection and its indexes."),
    ("exists", "Returns the collection info document if the collection exists, otherwise null."),
    ("getFullName", "Returns the namespace as database.collection."),
    ("getName", "Returns the collection name."),
    ("runCommand", "Runs a database command with the collection name as its target."),
    ("explain", "Returns an object whose methods explain an operation instead of running it."),
    ("stats", "Returns storage and index statistics for the collection."),
    ("latencyStats", "Returns read, write and command latency histograms."),
    ("initializeOrderedBulkOp", "Starts a bulk operation whose writes run in order and stop on the first error."),
    ("initializeUnorderedBulkOp", "Starts a bulk operation whose writes may run in any order."),
    ("getPlanCache", "Returns an interface to the query plan cache of the collection."),
    ("mapReduce", "Deprecated. Runs a map-reduce job; use an aggregation instead."),
    ("validate", "Checks the collection data and indexes for correctness."),
    ("getShardVersion", "Returns the shard version of the collection (sharded clusters)."),
    ("getShardDistribution", "Reports how the data of a sharded collection is spread across shards."),
    ("getShardLocation", "Returns the shards that hold the collection."),
    ("watch", "Opens a change stream on the collection."),
    ("hideIndex", "Hides an index from the query planner."),
    ("unhideIndex", "Makes a hidden index visible to the query planner again."),
    ("analyzeShardKey", "Returns metrics for judging a shard key candidate."),
    ("configureQueryAnalyzer", "Turns query sampling for the collection on or off."),
    ("checkMetadataConsistency", "Returns a cursor over sharding metadata inconsistencies for the collection."),
    ("getSearchIndexes", "Returns the Atlas Search indexes of the collection."),
    ("createSearchIndex", "Creates one Atlas Search index."),
    ("createSearchIndexes", "Creates several Atlas Search indexes."),
    ("dropSearchIndex", "Drops an Atlas Search index by name."),
    ("updateSearchIndex", "Replaces the definition of an Atlas Search index."),
];
