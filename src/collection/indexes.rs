use rquickjs::{
    function::{Rest, This},
    Array, Ctx, Error, Exception, Function, IntoJs, Object, Result, Symbol, Value,
};

use super::{admin, array, reads, required, run, string_equals, text};
use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    errors::{self, invalid, ErrorClass, ErrorCode},
    handles::Collection,
    js::{assign, call, hidden as hide, method, object, object_or_empty as or_object, truthy, Builtin},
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
    if crate::js::nullish(&specification.get("name")?) {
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
    keys: Value<'js>,
    options: Value<'js>,
    quorum: Value<'js>,
) -> Result<Array<'js>> {
    let ctx = collection.ctx();
    required(ctx, "createIndexes", std::slice::from_ref(&keys), 1)?;
    validate_options(&options)?;
    let Some(keys) = keys.as_array() else {
        return Err(invalid(ctx, "The \"keyPatterns\" argument must be an array."));
    };
    let indexes = Array::new(ctx.clone())?;
    for (index, key) in keys.iter::<Value>().enumerate() {
        indexes.set(index, index_specification(key?, &options)?)?;
    }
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
    keys: Value<'js>,
    options: Value<'js>,
    quorum: Value<'js>,
    legacy: bool,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    required(ctx, if legacy { "ensureIndex" } else { "createIndex" }, std::slice::from_ref(&keys), 1)?;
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

fn drop_indexes<'js>(This(collection): This<Collection<'js>>, indexes: Value<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let indexes = if indexes.is_undefined() { "*".into_js(ctx)? } else { indexes };
    run(&collection, object!(ctx; "dropIndexes" => collection.name(), "index" => indexes), false)
}

fn drop_index<'js>(This(collection): This<Collection<'js>>, index: Value<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    required(ctx, "dropIndex", std::slice::from_ref(&index), 1)?;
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
    index: Value<'js>,
    hidden: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let options = object!(ctx; "hidden" => hidden);
    if !crate::js::nullish(&index) {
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
    mut name: Value<'js>,
    mut options: Value<'js>,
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
    name: Value<'js>,
    kind: Value<'js>,
    definition: Value<'js>,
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

fn create_search_indexes<'js>(This(collection): This<Collection<'js>>, specs: Value<'js>) -> Result<Array<'js>> {
    let ctx = collection.ctx();
    required(ctx, "createSearchIndexes", std::slice::from_ref(&specs), 1)?;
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

fn plan_list<'js>(This(plan): This<Object<'js>>, pipeline: Value<'js>) -> Result<Value<'js>> {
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

fn plan_cache<'js>(ctx: &Ctx<'js>, collection: &Object<'js>) -> Result<()> {
    let title = "An interface to access the query plan cache object and associated PlanCache methods for a collection.";
    let mut class = ClassBuilder::new(ctx, ShellClass::PlanCache, title)?.manual("js-plan-cache/");
    class.printable(|This(plan): This<Object<'js>>| {
        Ok::<_, Error>(format!("PlanCache for collection {}.", plan_collection(&plan)?.name()))
    })?;
    let proto = &class.proto;
    method(proto, "clear", 0, |This(plan): This<Object<'js>>| {
        let empty = Value::new_undefined(plan.ctx().clone());
        clear_plans(&plan, None, empty.clone(), empty)
    })?;
    method(
        proto,
        "clearPlansByQuery",
        3,
        positional!(|This(plan): This<Object<'js>>, query, projection, sort| {
        clear_plans(&plan, Some(query), projection, sort)
    }; 0, 1, 2),
    )?;
    method(proto, "list", 1, positional!(plan_list; 0))?;
    for (method_name, removed) in [("planCacheQueryShapes", "listQueryShapes"), ("getPlansByQuery", "getPlansByQuery")]
    {
        method(proto, method_name, 0, move |ctx: Ctx<'js>| -> Result<Value<'js>> {
            Err(errors::coded(
                &ctx,
                ErrorClass::MongoshDeprecatedError,
                ErrorCode::Deprecated,
                format!("PlanCache.{removed} was deprecated, please use PlanCache.list instead"),
            ))
        })?;
    }
    proto.set("listQueryShapes", proto.get::<_, Function>("planCacheQueryShapes")?)?;
    class.describe_all(PLAN_METHODS);
    class.finish(1, |ctx: Ctx<'js>, collection: Value<'js>| -> Result<Object<'js>> {
        let plan = Object::new(ctx)?;
        hide(&plan, "_collection", collection)?;
        Ok(plan)
    })?;
    method(collection, "getPlanCache", 0, |This(c): This<Collection<'js>>| {
        ShellClass::PlanCache.construct::<Object>(c.ctx(), (c.clone(),))
    })
    .map(drop)
}

pub(super) fn register<'js>(proto: &Object<'js>) -> Result<()> {
    method(proto, "createIndexes", 3, positional!(create_indexes; 0, 1, 2))?;
    for (key, legacy) in [("createIndex", false), ("ensureIndex", true)] {
        method(
            proto,
            key,
            3,
            positional!(|This(c), keys, options, quorum| create_index(c, keys, options, quorum, legacy); 0, 1, 2),
        )?;
    }
    method(proto, "getIndexes", 0, get_indexes)?;
    for alias in ["getIndexSpecs", "getIndices"] {
        proto.set(alias, proto.get::<_, Function>("getIndexes")?)?;
    }
    method(proto, "getIndexKeys", 0, |This(c): This<Collection<'js>>| project(&call(&c, "getIndexes", ())?, "key"))?;
    method(proto, "dropIndexes", 1, positional!(drop_indexes; 0))?;
    method(proto, "dropIndex", 1, positional!(drop_index; 0))?;
    method(proto, "_setIndexHidden", 2, positional!(set_hidden; 0, 1))?;
    for (key, hidden) in [("hideIndex", true), ("unhideIndex", false)] {
        method(
            proto,
            key,
            1,
            positional!(|This(c): This<Collection<'js>>, index| call::<Value>(&c, "_setIndexHidden", (index, hidden)); 0),
        )?;
    }
    method(proto, "totalIndexSize", 0, total_index_size)?;
    method(proto, "reIndex", 0, |This(c): This<Collection<'js>>| {
        run::<Value>(&c, object!(c.ctx(); "reIndex" => c.name()), false)
    })?;
    method(proto, "getSearchIndexes", 2, positional!(search_indexes; 0, 1))?;
    method(proto, "createSearchIndex", 3, positional!(create_search_index; 0, 1, 2))?;
    method(proto, "createSearchIndexes", 1, positional!(create_search_indexes; 0))?;
    method(
        proto,
        "dropSearchIndex",
        1,
        positional!(|This(c): This<Collection<'js>>, index| {
        required(c.ctx(), "dropSearchIndex", std::slice::from_ref(&index), 1)?;
        run::<Value>(&c, object!(c.ctx(); "dropSearchIndex" => c.name(), "name" => index), false)?;
        Ok::<_, Error>(())
    }; 0),
    )?;
    method(
        proto,
        "updateSearchIndex",
        2,
        positional!(|This(c): This<Collection<'js>>, index: Value<'js>, definition: Value<'js>| {
        run::<Value>(&c, object!(c.ctx(); "updateSearchIndex" => c.name(), "name" => index, "definition" => definition), false)?;
        Ok::<_, Error>(())
    }; 0, 1),
    )?;
    plan_cache(proto.ctx(), proto)
}

const PLAN_METHODS: &[(&str, &str)] = &[
    ("clear", "Removes cached query plan(s) for a collection."),
    ("clearPlansByQuery", "Removes cached query plan(s) for a collection of the specified query shape."),
    ("list", "Lists cached query plan(s) for a collection."),
    ("listQueryShapes", "Deprecated. Please use PlanCache.list instead"),
    ("getPlansByQuery", "Deprecated. Please use PlanCache.list instead"),
];
