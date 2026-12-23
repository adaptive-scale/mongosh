use rquickjs::{
    function::{Rest, This},
    Array, Ctx, Error, Exception, Function, IntoJs, Object, Result, Symbol, Value,
};

use super::{admin, reads, run, string_equals, text};
use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    errors::{self, invalid, required},
    handles::Collection,
    js::{array, assign, call, hidden as hide, nullish, object, object_or_empty as or_object, truthy, Builtin, Param},
};

const INDEX_OPTIONS: &[&str] = &[
    "background",
    "bits",
    "bucketSize",
    "collation",
    "default_language",
    "expireAfterSeconds",
    "hidden",
    "language_override",
    "max",
    "min",
    "name",
    "partialFilterExpression",
    "sparse",
    "storageEngine",
    "textIndexVersion",
    "unique",
    "version",
    "weights",
    "wildcardProjection",
    "2dsphereIndexVersion",
];

fn index_name(key: Value<'_>) -> Result<String> {
    let ctx = key.ctx();
    let map: Object = Builtin::Map.get(ctx)?;
    let entries: Array = if key.as_object().is_some_and(|key| key.is_instance_of(&map)) {
        let entries: Value = call(key.as_object().unwrap(), "entries", ())?;
        call(&Builtin::Array.get(ctx)?, "from", (entries,))?
    } else {
        call(&Builtin::Object.get(ctx)?, "entries", (key.clone(),))?
    };
    let mut parts = Vec::new();
    for pair in entries.iter::<Array>() {
        let pair = pair?;
        parts.push(format!("{}_{}", text(pair.get(0)?)?, text(pair.get(1)?)?));
    }
    Ok(parts.join("_"))
}

fn validate_options(options: &Value<'_>) -> Result<()> {
    if !options.is_undefined() && !options.is_null() && (options.as_object().is_none() || options.is_function()) {
        return Err(invalid(options.ctx(), "The \"options\" argument must be an object."));
    }
    Ok(())
}

/// Keep the caller's option order, which the server repeats in its errors.
fn index_specification<'js>(key: Value<'js>, options: &Value<'js>) -> Result<Object<'js>> {
    let ctx = key.ctx();
    let specification = Object::new(ctx.clone())?;
    for option in assign(ctx, (Object::new(ctx.clone())?, options.clone()))?.props::<String, Value>() {
        let (name, value) = option?;
        if INDEX_OPTIONS.contains(&name.as_str()) {
            specification.set(if name == "version" { "v" } else { &name }, value)?;
        }
    }
    if nullish(&specification.get("name")?) {
        specification.set("name", index_name(key.clone())?)?;
    }
    if !key.is_object() || key.is_array() {
        // Index specifications use a document even when the caller supplied a scalar or array.
        specification.set("key", assign(ctx, (Object::new(ctx.clone())?, key.clone()))?)?;
    } else {
        specification.set("key", key.clone())?;
    }
    Ok(specification)
}

fn create_indexes<'js>(
    This(collection): This<Collection<'js>>,
    Param(keys): Param<'js>,
    Param(options): Param<'js>,
    Param(quorum): Param<'js>,
) -> Result<Array<'js>> {
    let ctx = collection.ctx();
    required("Collection.createIndexes", &[&keys])?;
    validate_options(&options)?;
    let Some(keys) = keys.as_array() else {
        return Err(invalid(ctx, "The \"keyPatterns\" argument must be an array."));
    };
    let indexes = array(ctx, keys.iter::<Value>().map(|key| index_specification(key?, &options)))?;
    let command = object!(ctx; "createIndexes" => collection.name(), "indexes" => indexes.clone());
    if !quorum.is_undefined() {
        command.set("commitQuorum", quorum)?;
    }
    if let Some(concern) = crate::command::write_concern(&collection.database(), &options)? {
        command.set("writeConcern", concern)?;
    }
    run::<Value>(&collection, command, false)?;
    project(&indexes, "name")
}

fn create_index<'js>(
    collection: Collection<'js>,
    Param(keys): Param<'js>,
    Param(options): Param<'js>,
    Param(quorum): Param<'js>,
    legacy: bool,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    required(&format!("Collection.{}", if legacy { "ensureIndex" } else { "createIndex" }), &[&keys])?;
    validate_options(&options)?;
    let results: Array = call(&collection, "createIndexes", (array(ctx, [keys])?, options, quorum))?;
    if legacy {
        Ok(results.into_value())
    } else {
        results.get(0)
    }
}

pub(super) fn command_cursor<'js>(collection: &Collection<'js>, command: Object<'js>) -> Result<Object<'js>> {
    ShellClass::RunCommandCursor.construct(collection.ctx(), (collection.mongo(), collection.database(), command))
}

fn get_indexes<'js>(This(collection): This<Collection<'js>>) -> Result<Array<'js>> {
    let ctx = collection.ctx();
    let cursor = command_cursor(
        &collection,
        object!(ctx; "listIndexes" => collection.name(), "cursor" => Object::new(ctx.clone())?),
    )?;
    call(&cursor, "toArray", ())
}

fn project<'js>(entries: &Array<'js>, key: &str) -> Result<Array<'js>> {
    array(entries.ctx(), entries.iter::<Object>().map(|entry| entry?.get::<_, Value>(key)).collect::<Result<Vec<_>>>()?)
}

fn drop_indexes<'js>(This(collection): This<Collection<'js>>, Param(indexes): Param<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let indexes = if indexes.is_undefined() { "*".into_js(ctx)? } else { indexes };
    run(&collection, object!(ctx; "dropIndexes" => collection.name(), "index" => indexes), false)
}

fn drop_index<'js>(This(collection): This<Collection<'js>>, Param(index): Param<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    required("Collection.dropIndex", &[&index])?;
    if string_equals(&index, "*")? {
        return Err(invalid(ctx, "To drop indexes in the collection using '*', use db.collection.dropIndexes()."));
    }
    if index.is_array() {
        return Err(invalid(
            ctx,
            "The index to drop must be either the index name or the index specification document.",
        ));
    }
    run(&collection, object!(ctx; "dropIndexes" => collection.name(), "index" => index), false)
}

fn set_hidden<'js>(
    This(collection): This<Collection<'js>>,
    Param(index): Param<'js>,
    Param(hidden): Param<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let options = object!(ctx; "hidden" => hidden);
    if !nullish(&index) {
        let key = if index.is_string() { "name" } else { "keyPattern" };
        options.set(key, index)?;
    }
    run(&collection, object!(ctx; "collMod" => collection.name(), "index" => options), false)
}

fn total_index_size<'js>(This(collection): This<Collection<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    if !args.is_empty() {
        return Err(invalid(
            collection.ctx(),
            "\"totalIndexSize\" takes no argument. Use db.collection.stats to get detailed information.",
        ));
    }
    admin::stats::size_stat(&collection, "totalIndexSize")
}

fn search_indexes<'js>(
    This(collection): This<Collection<'js>>,
    Param(mut name): Param<'js>,
    Param(mut options): Param<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    if name.is_object() && !name.is_function() {
        options = name;
        name = Value::new_undefined(ctx.clone());
    }
    let spec = Object::new(ctx.clone())?;
    if !name.is_undefined() {
        spec.set("name", name)?;
    }
    let pipeline = array(ctx, [object!(ctx; "$listSearchIndexes" => spec)])?;
    let cursor: Object = ShellClass::AggregationCursor.construct(
        ctx,
        (collection.mongo(), collection.database(), collection.name(), pipeline, or_object(ctx, options)?),
    )?;
    call(&cursor, "toArray", ())
}

fn create_search_index<'js>(
    This(collection): This<Collection<'js>>,
    Param(name): Param<'js>,
    Param(kind): Param<'js>,
    Param(definition): Param<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let spec = if name.is_object() && !name.is_function() {
        name
    } else {
        let name = if truthy(&name)? { name } else { "default".into_js(ctx)? };
        let spec = object!(ctx; "name" => name);
        let definition = if kind.is_string() {
            spec.set("type", kind)?;
            definition
        } else {
            kind
        };
        spec.set("definition", assign(ctx, (Object::new(ctx.clone())?, definition))?)?;
        spec.into_value()
    };
    call::<Array>(&collection, "createSearchIndexes", (array(ctx, [spec])?,))?.get(0)
}

fn create_search_indexes<'js>(This(collection): This<Collection<'js>>, Param(specs): Param<'js>) -> Result<Array<'js>> {
    let ctx = collection.ctx();
    required("Collection.createSearchIndexes", &[&specs])?;
    let reply: Object =
        run(&collection, object!(ctx; "createSearchIndexes" => collection.name(), "indexes" => specs), false)?;
    let indexes: Value = reply.get("indexesCreated")?;
    if !truthy(&indexes)? {
        return Array::new(ctx.clone());
    }
    let indexes = indexes.as_array().ok_or_else(|| Exception::throw_type(ctx, "not a function"))?;
    project(indexes, "name")
}

fn plan_collection<'js>(plan: &Object<'js>) -> Result<Collection<'js>> {
    plan.get("_collection")
}

fn clear_plans<'js>(
    plan: &Object<'js>,
    query: Option<Value<'js>>,
    projection: Value<'js>,
    sort: Value<'js>,
) -> Result<Value<'js>> {
    let collection = plan_collection(plan)?;
    let ctx = collection.ctx();
    let command = object!(ctx; "planCacheClear" => collection.name());
    if let Some(query) = query {
        if !query.is_undefined() {
            command.set("query", query)?;
        }
        if truthy(&projection)? {
            command.set("projection", projection)?;
        }
        if truthy(&sort)? {
            command.set("sort", sort)?;
        }
    }
    run(&collection, command, false)
}

fn plan_list<'js>(This(plan): This<Object<'js>>, Param(pipeline): Param<'js>) -> Result<Value<'js>> {
    let collection = plan_collection(&plan)?;
    let ctx = collection.ctx();
    let stages = array(ctx, [object!(ctx; "$planCacheStats" => Object::new(ctx.clone())?)])?;
    if truthy(&pipeline)? {
        let symbol: Object = Builtin::Symbol.get(ctx)?;
        let iter: Symbol = symbol.get("iterator")?;
        let receiver: Object = Builtin::Object.get::<Function>(ctx)?.call((pipeline.clone(),))?;
        let next = receiver
            .get::<_, Value>(iter)?
            .into_function()
            .ok_or_else(|| Exception::throw_type(ctx, "t is not iterable"))?;
        let iterator: Object = next.call((This(pipeline),))?;
        loop {
            let item: Object = call(&iterator, "next", ())?;
            if truthy(&item.get("done")?)? {
                break;
            }
            stages.set(stages.len(), item.get::<_, Value>("value")?)?;
        }
    }
    call(&reads::aggregation_cursor(&collection, stages, Object::new(ctx.clone())?)?, "toArray", ())
}

fn plan_cache_class<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let title = "An interface to access the query plan cache object and associated PlanCache methods for a collection.";
    let mut class = ClassBuilder::new(ctx, ShellClass::PlanCache, title)?.manual("js-plan-cache/");
    class.printable(|This(plan): This<Object<'js>>| {
        Ok::<_, Error>(format!("PlanCache for collection {}.", plan_collection(&plan)?.name()))
    })?;
    crate::js::methods! { in class;
        "clear"(0) => |This(plan): This<Object<'js>>| {
            let empty = Value::new_undefined(plan.ctx().clone());
            clear_plans(&plan, None, empty.clone(), empty)
        }, "Removes cached query plan(s) for a collection.";
        "clearPlansByQuery"(3) => |This(plan): This<Object<'js>>, Param(query): Param<'js>, Param(projection): Param<'js>, Param(sort): Param<'js>| {
            clear_plans(&plan, Some(query), projection, sort)
        }, "Removes cached query plan(s) for a collection of the specified query shape.";
        "list"(1) => plan_list, "Lists cached query plan(s) for a collection.";
        "planCacheQueryShapes"(0) => |ctx: Ctx<'js>| -> Result<()> { Err(removed_plan_method(&ctx, "listQueryShapes")) };
        "getPlansByQuery"(0) => |ctx: Ctx<'js>| -> Result<()> { Err(removed_plan_method(&ctx, "getPlansByQuery")) }, "Deprecated. Please use PlanCache.list instead";
    }
    class.alias("listQueryShapes", "planCacheQueryShapes", "Deprecated. Please use PlanCache.list instead")?;
    class
        .finish(1, |ctx: Ctx<'js>, collection: Value<'js>| -> Result<Object<'js>> {
            let plan = Object::new(ctx)?;
            hide(&plan, "_collection", collection)?;
            Ok(plan)
        })
        .map(drop)
}

fn removed_plan_method(ctx: &Ctx<'_>, method: &str) -> Error {
    errors::deprecated(ctx, format!("PlanCache.{method} was deprecated, please use PlanCache.list instead"))
}

fn hide_index<'js>(collection: &Collection<'js>, index: Value<'js>, hidden: bool) -> Result<Value<'js>> {
    call(collection, "_setIndexHidden", (index, hidden))
}

fn drop_search_index<'js>(This(collection): This<Collection<'js>>, Param(index): Param<'js>) -> Result<()> {
    required("Collection.dropSearchIndex", &[&index])?;
    let command = object!(collection.ctx(); "dropSearchIndex" => collection.name(), "name" => index);
    run::<Value>(&collection, command, false).map(drop)
}

fn update_search_index<'js>(
    This(collection): This<Collection<'js>>,
    Param(index): Param<'js>,
    Param(definition): Param<'js>,
) -> Result<()> {
    let command = object!(collection.ctx();
        "updateSearchIndex" => collection.name(), "name" => index, "definition" => definition);
    run::<Value>(&collection, command, false).map(drop)
}

pub(super) fn register<'js>(class: &mut ClassBuilder<'js>) -> Result<()> {
    plan_cache_class(class.proto.ctx())?;
    crate::js::methods! { in class;
        "createIndexes"(3) => create_indexes, "Creates one index per key pattern in the given array.";
        "createIndex"(3) => |This(collection), keys, options, quorum| create_index(collection, keys, options, quorum, false), "Creates an index on the given key pattern.";
        "ensureIndex"(3) => |This(collection), keys, options, quorum| create_index(collection, keys, options, quorum, true), "Deprecated alias of createIndex.";
        "getIndexes"(0) => get_indexes, "Returns the index definitions of the collection.";
        "getIndexKeys"(0) => |This(collection): This<Collection<'js>>| project(&call(&collection, "getIndexes", ())?, "key"), "Returns the key pattern of each index.";
        "dropIndexes"(1) => drop_indexes, "Drops the given indexes, or all but the _id index when called without arguments.";
        "dropIndex"(1) => drop_index, "Drops one index by name or key pattern.";
        "_setIndexHidden"(2) => set_hidden;
        "hideIndex"(1) => |This(collection): This<Collection<'js>>, Param(index): Param<'js>| hide_index(&collection, index, true), "Hides an index from the query planner.";
        "unhideIndex"(1) => |This(collection): This<Collection<'js>>, Param(index): Param<'js>| hide_index(&collection, index, false), "Makes a hidden index visible to the query planner again.";
        "totalIndexSize"(0) => total_index_size, "Returns the total size of all indexes in bytes.";
        "reIndex"(0) => |This(collection): This<Collection<'js>>| {
            run::<Value>(&collection, object!(collection.ctx(); "reIndex" => collection.name()), false)
        }, "Rebuilds all indexes on a standalone server.";
        "getSearchIndexes"(2) => search_indexes, "Returns the Atlas Search indexes of the collection.";
        "createSearchIndex"(3) => create_search_index, "Creates one Atlas Search index.";
        "createSearchIndexes"(1) => create_search_indexes, "Creates several Atlas Search indexes.";
        "dropSearchIndex"(1) => drop_search_index, "Drops an Atlas Search index by name.";
        "updateSearchIndex"(2) => update_search_index, "Replaces the definition of an Atlas Search index.";
        "getPlanCache"(0) => |This(collection): This<Collection<'js>>| {
            ShellClass::PlanCache.construct::<Object>(collection.ctx(), (collection.clone(),))
        }, "Returns an interface to the query plan cache of the collection.";
    }
    for name in ["getIndexSpecs", "getIndices"] {
        class.alias(name, "getIndexes", "Alias of getIndexes.")?;
    }
    Ok(())
}
