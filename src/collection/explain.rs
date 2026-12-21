use super::*;

fn owner<'js>(explain: &Object<'js>) -> Result<Object<'js>> {
    explain.get("_collection")
}

fn verbosity<'js>(explain: &Object<'js>) -> Result<Value<'js>> {
    explain.get("_verbosity")
}

fn explain<'js>(This(collection): This<Object<'js>>, verbosity: Value<'js>) -> Result<Object<'js>> {
    construct(
        collection.ctx(),
        "Explainable",
        (mongo(&collection)?, collection.clone(), explain_verbosity_value(verbosity)?),
    )
}

fn explain_command<'js>(This(explain): This<Object<'js>>, command: Value<'js>) -> Result<Value<'js>> {
    let ctx = explain.ctx();
    run(&owner(&explain)?, object!(ctx; "explain" => command, "verbosity" => verbosity(&explain)?), true)
}

fn find<'js>(
    This(explain): This<Object<'js>>,
    query: Value<'js>,
    projection: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = explain.ctx();
    let options = assign(ctx, (Object::new(ctx.clone())?, options))?;
    if truthy(&projection)? {
        options.set("projection", projection)?;
    }
    construct(ctx, "ExplainableCursor", (mongo(&explain)?, owner(&explain)?, query, options, verbosity(&explain)?))
}

fn aggregate<'js>(This(explain): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = explain.ctx();
    let (pipeline, options) = reads::pipeline_options(ctx, args)?;
    for stage in pipeline.iter::<Value>() {
        let stage = stage?;
        if crate::js::nullish(&stage) {
            let value = if stage.is_null() { "null" } else { "undefined" };
            return Err(Exception::throw_type(ctx, &format!("Cannot read properties of {value} (reading '$out')")));
        }
    }
    let options = match options.as_object() {
        Some(options) => without(options, &["explain"])?,
        None => assign(ctx, (Object::new(ctx.clone())?, options))?,
    };
    let collection = owner(&explain)?;
    let cursor: Object = construct(
        ctx,
        "AggregationCursor",
        (mongo(&explain)?, database(&collection)?, name(&collection)?, pipeline, options),
    )?;
    call(&cursor, "explain", (verbosity(&explain)?,))
}

fn count<'js>(This(explain): This<Object<'js>>, query: Value<'js>, options: Value<'js>) -> Result<Value<'js>> {
    let ctx = explain.ctx();
    let command = assign(
        ctx,
        (
            object!(ctx; "count" => name(&owner(&explain)?)?, "query" => or_object(ctx, query)?),
            pick(ctx, options, &["limit", "skip", "hint", "maxTimeMS", "collation"])?,
        ),
    )?;
    call(&explain, "_explain", (command,))
}

fn distinct<'js>(
    This(explain): This<Object<'js>>,
    key: Value<'js>,
    query: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = explain.ctx();
    let command = assign(
        ctx,
        (
            object!(ctx; "distinct" => name(&owner(&explain)?)?, "key" => key, "query" => or_object(ctx, query)?),
            pick(ctx, options, &["collation", "maxTimeMS"])?,
        ),
    )?;
    call(&explain, "_explain", (command,))
}

fn modify_options<'js>(explain: &Object<'js>, options: Value<'js>) -> Result<Object<'js>> {
    let ctx = explain.ctx();
    assign(ctx, (Object::new(ctx.clone())?, options, object!(ctx; "explain" => verbosity(explain)?)))
}

fn remove<'js>(This(explain): This<Object<'js>>, query: Value<'js>, options: Value<'js>) -> Result<Value<'js>> {
    let ctx = explain.ctx();
    internal::<()>(
        ctx,
        "deprecated",
        ("Collection.remove() is deprecated. Use deleteOne, deleteMany, findOneAndDelete, or bulkWrite.",),
    )?;
    let options = writes::remove_options(options)?;
    let limit = i32::from(truthy(&get(&options, "justOne")?)?).into_js(ctx)?;
    let statement = writes::delete_statement(or_object(ctx, query)?, options, limit)?;
    call(
        &explain,
        "_explain",
        (object!(ctx; "delete" => name(&owner(&explain)?)?, "deletes" => array(ctx, [statement])?),),
    )
}

fn update<'js>(
    This(explain): This<Object<'js>>,
    filter: Value<'js>,
    update: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = explain.ctx();
    internal::<()>(
        ctx,
        "deprecated",
        ("Collection.update() is deprecated. Use updateOne, updateMany, or bulkWrite.",),
    )?;
    let options = or_object(ctx, options)?;
    let collection = owner(&explain)?;
    let multi = truthy(&get(&options, "multi")?)?;
    let statement: Object = call(&collection, "_updateStatement", (filter, update, options, multi))?;
    call(&explain, "_explain", (object!(ctx; "update" => name(&collection)?, "updates" => array(ctx, [statement])?),))
}

fn map_reduce<'js>(
    This(explain): This<Object<'js>>,
    map: Value<'js>,
    reduce: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    call(&explain, "_explain", (admin::map_reduce_command(&owner(&explain)?, map, reduce, options)?,))
}

fn explained<'js>(This(cursor): This<Object<'js>>) -> Result<Value<'js>> {
    let mut result: Value = cursor.get("_explained")?;
    if result.is_null() {
        result = call(&cursor, "explain", (verbosity(&cursor)?,))?;
        cursor.set("_explained", result.clone())?;
    }
    Ok(result)
}

fn as_printable<'js>(ctx: &Ctx<'js>) -> Result<Symbol<'js>> {
    msh(ctx).get::<_, Object>("symbols")?.get("asPrintable")
}

fn cursor_class<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let parent: Object = msh(ctx).get("Cursor")?;
    let parent_proto: Object = parent.get("prototype")?;
    let proto = Object::new_proto(ctx.clone(), Some(&parent_proto))?;
    proto.prop(as_printable(ctx)?, Property::from(Function::new(ctx.clone(), explained)?).writable().configurable())?;
    method(&proto, "finish", 0, |This(cursor): This<Object<'js>>| {
        let key = as_printable(cursor.ctx())?;
        cursor.get::<_, Function>(key)?.call::<_, Value>((This(cursor),))
    })?;
    let ctor = class(
        proto,
        "ExplainableCursor",
        5,
        |ctx: Ctx<'js>,
         mongo: Value<'js>,
         owner: Value<'js>,
         filter: Value<'js>,
         options: Value<'js>,
         verbosity: Value<'js>|
         -> Result<Object<'js>> {
            let cursor: Object = construct(&ctx, "Cursor", (mongo, owner, filter, options))?;
            cursor.set("_verbosity", verbosity)?;
            cursor.set("_explained", Value::new_null(ctx))?;
            Ok(cursor)
        },
    )?;
    ctor.set_prototype(Some(&parent))?;
    describe(&ctor, "Explainable Cursor", None, &[], false)?;
    msh(ctx).set("ExplainableCursor", ctor)
}

pub(super) fn register<'js>(collection: &Object<'js>) -> Result<()> {
    let ctx = collection.ctx();
    cursor_class(ctx)?;
    let proto = Object::new(ctx.clone())?;
    let print = Function::new(ctx.clone(), |This(explain): This<Object<'js>>| {
        let name: String = call(&owner(&explain)?, "getFullName", ())?;
        Ok::<_, Error>(format!("Explainable({name})"))
    })?;
    proto.prop(as_printable(ctx)?, Property::from(print).writable().configurable())?;
    method(&proto, "_explain", 1, positional!(explain_command; 0))?;
    method(&proto, "getCollection", 0, |This(explain): This<Object<'js>>| owner(&explain))?;
    method(&proto, "getVerbosity", 0, |This(explain): This<Object<'js>>| verbosity(&explain))?;
    method(
        &proto,
        "setVerbosity",
        1,
        positional!(|This(explain): This<Object<'js>>, value| {
        explain.set("_verbosity", explain_verbosity_value(value)?)
    }; 0),
    )?;
    method(&proto, "find", 3, positional!(find; 0, 1, 2))?;
    method(&proto, "aggregate", 0, aggregate)?;
    method(&proto, "count", 2, positional!(count; 0, 1))?;
    method(&proto, "distinct", 3, positional!(distinct; 0, 1, 2))?;
    method(
        &proto,
        "findAndModify",
        1,
        positional!(|This(e): This<Object<'js>>, opts| {
        call::<Value>(&owner(&e)?, "findAndModify", (modify_options(&e, opts)?,))
    }; 0),
    )?;
    method(
        &proto,
        "findOneAndDelete",
        2,
        positional!(|This(e): This<Object<'js>>, filter: Value<'js>, opts| {
        call::<Value>(&owner(&e)?, "findOneAndDelete", (filter, modify_options(&e, opts)?))
    }; 0, 1),
    )?;
    for key in ["findOneAndReplace", "findOneAndUpdate"] {
        method(
            &proto,
            key,
            3,
            positional!(|This(e): This<Object<'js>>, filter: Value<'js>, update: Value<'js>, opts| {
            call::<Value>(&owner(&e)?, key, (filter, update, modify_options(&e, opts)?))
        }; 0, 1, 2),
        )?;
    }
    method(&proto, "remove", 2, positional!(remove; 0, 1))?;
    method(&proto, "update", 3, positional!(update; 0, 1, 2))?;
    method(&proto, "mapReduce", 3, positional!(map_reduce; 0, 1, 2))?;
    let ctor = class(
        proto,
        "Explainable",
        3,
        |ctx: Ctx<'js>, mongo: Value<'js>, collection: Value<'js>, verbosity: Value<'js>| -> Result<Object<'js>> {
            let explain = Object::new(ctx)?;
            hide(&explain, "_mongo", mongo)?;
            hide(&explain, "_collection", collection)?;
            hide(&explain, "_verbosity", verbosity)?;
            Ok(explain)
        },
    )?;
    describe(&ctor, "Explainable Class", Some("db.collection.explain"), METHODS, false)?;
    msh(ctx).set("Explainable", ctor)?;
    method(collection, "explain", 1, positional!(explain; 0)).map(drop)
}

const METHODS: &[(&str, &str)] = &[
    ("getCollection", "Returns the collection being explained."),
    ("getVerbosity", "Returns the current explain verbosity."),
    ("setVerbosity", "Sets the explain verbosity: queryPlanner, executionStats or allPlansExecution."),
    ("find", "Explains a find. Cursor modifiers such as sort() and limit() can be chained."),
    ("aggregate", "Explains an aggregation pipeline."),
    ("count", "Explains a count."),
    ("distinct", "Explains a distinct."),
    ("findAndModify", "Explains a findAndModify."),
    ("findOneAndDelete", "Explains a findOneAndDelete."),
    ("findOneAndReplace", "Explains a findOneAndReplace."),
    ("findOneAndUpdate", "Explains a findOneAndUpdate."),
    ("remove", "Explains a delete."),
    ("update", "Explains an update."),
    ("mapReduce", "Explains a map-reduce job."),
];
