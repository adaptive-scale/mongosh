//! Aggregation and raw command cursors.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Ctx, Function, Object, Result, Value,
};

use super::{
    argument, assert_number, call, describe_cursor, find, format_sort, new_abstract, open_batch, set_defined, subclass,
    thrown, truthy,
};
use crate::engine::msh;
use crate::js::object;

fn aggregation<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let cursor = new_abstract(ctx.clone(), argument(&ctx, &args, 0))?;
    let pipeline: Array = argument(&ctx, &args, 3).get()?;
    for stage in pipeline.iter::<Value>() {
        if crate::js::nullish(&stage?) {
            return Err(rquickjs::Exception::throw_type(&ctx, "Cannot convert undefined or null to object"));
        }
    }
    crate::convert::prepare_query(&pipeline.clone().into_value())?;
    let options = argument(&ctx, &args, 4);
    cursor.set("_database", argument(&ctx, &args, 1))?;
    cursor.set("_collectionName", argument(&ctx, &args, 2))?;
    cursor.set("_pipeline", call::<Value>(pipeline.as_object(), "slice", ())?)?;
    let options: Object = call(&ctx.globals().get("Object")?, "assign", (Object::new(ctx.clone())?, options))?;
    cursor.set("_options", options)?;
    Ok(cursor)
}

fn run_command<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let cursor = new_abstract(ctx.clone(), argument(&ctx, &args, 0))?;
    let options = argument(&ctx, &args, 3);
    cursor.set("_database", argument(&ctx, &args, 1))?;
    cursor.set("_commandDoc", argument(&ctx, &args, 2))?;
    cursor.set("_options", if truthy(&options)? { options } else { Object::new(ctx)?.into_value() })?;
    Ok(cursor)
}

fn has_write_stage(This(cursor): This<Object<'_>>) -> Result<bool> {
    let pipeline: Array = cursor.get("_pipeline")?;
    let Some(index) = pipeline.len().checked_sub(1) else { return Ok(false) };
    let last: Value = pipeline.get(index)?;
    if let Some(last) = last.as_object().filter(|_| !last.is_function()) {
        Ok(last.contains_key("$out")? || last.contains_key("$merge")?)
    } else {
        Ok(false)
    }
}

fn command(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = cursor.ctx();
    let name: Value = cursor.get("_collectionName")?;
    let name = if name.is_null() { Value::new_int(ctx.clone(), 1) } else { name };
    let opts: Object = cursor.get("_options")?;
    let nested: Value = opts.get("cursor")?;
    let batch = if crate::js::nullish(&nested) {
        Object::new(ctx.clone())?
    } else {
        nested
            .into_object()
            .ok_or_else(|| thrown(ctx, "MongoInvalidArgumentError", "Cursor options must be an object"))?
    };
    let size: Value = opts.get("batchSize")?;
    if size.is_number() && !call::<bool>(&cursor, "_hasWriteStage", ())? {
        batch.set("batchSize", size)?;
    }
    let cmd = object!(ctx; "aggregate" => name, "pipeline" => cursor.get::<_, Value>("_pipeline")?, "cursor" => batch);
    for key in [
        "allowDiskUse",
        "maxTimeMS",
        "bypassDocumentValidation",
        "readConcern",
        "collation",
        "hint",
        "comment",
        "let",
        "writeConcern",
    ] {
        let value: Value = opts.get(key)?;
        if super::read_command_option(key, &value) && (key != "hint" || truthy(&value)?) {
            set_defined(&cmd, key, value)?;
        }
    }
    Ok(cmd)
}

fn open_aggregation(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = cursor.ctx();
    let database: Object = cursor.get("_database")?;
    let mongo: Object = cursor.get("_mongo")?;
    let opts: Object = cursor.get("_options")?;
    let options = Object::new(ctx.clone())?;
    set_defined(&options, "session", call(&database, "_sessionHandle", ())?)?;
    if !call::<bool>(&cursor, "_hasWriteStage", ())? {
        options.set("retryableRead", true)?;
        let pref: Value = opts.get("readPreference")?;
        let pref = if truthy(&pref)? {
            msh(ctx).get::<_, Function>("normalizeReadPreference")?.call((pref,))?
        } else {
            call(&mongo, "_readPreferenceForReads", ())?
        };
        set_defined(&options, "readPreference", pref)?;
    }
    let size: Value = opts.get("batchSize")?;
    if size.as_number().is_some_and(|size| size > 0.0) {
        options.set("batchSize", size)?;
    }
    set_defined(&options, "comment", opts.get("comment")?)?;
    set_defined(&options, "signal", opts.get("signal")?)?;
    open_batch(&cursor, database, options, None)
}

fn open_command(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = cursor.ctx();
    let database: Object = cursor.get("_database")?;
    let opts: Object = cursor.get("_options")?;
    let options = Object::new(ctx.clone())?;
    set_defined(&options, "session", call(&database, "_sessionHandle", ())?)?;
    for key in ["batchSize", "maxTimeMS", "comment"] {
        set_defined(&options, key, opts.get(key)?)?;
    }
    open_batch(&cursor, database, options, Some(cursor.get("_commandDoc")?))
}

fn add_stage<'js>(This(cursor): This<Object<'js>>, stage: Object<'js>) -> Result<Object<'js>> {
    call::<()>(&cursor, "_assertNotStarted", ())?;
    let pipeline: Array = cursor.get("_pipeline")?;
    pipeline.set(pipeline.len(), stage)?;
    Ok(cursor)
}

fn explain<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = cursor.ctx();
    let cmd: Object = call(&cursor, "_command", ())?;
    cmd.remove("writeConcern")?;
    let verbosity: Function = msh(ctx).get("explainVerbosity")?;
    let verbosity: Value = verbosity.call((argument(ctx, &args, 0),))?;
    let command = object!(ctx; "explain" => cmd, "verbosity" => verbosity);
    call(&cursor.get("_database")?, "_run", (command, object!(ctx; "read" => true)))
}

fn projection<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    call(&cursor, "_addStage", (object!(cursor.ctx(); "$project" => argument(cursor.ctx(), &args, 0)),))
}

fn skip<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(cursor.ctx(), &args, 0);
    assert_number(&value, "skip")?;
    call(&cursor, "_addStage", (object!(cursor.ctx(); "$skip" => value),))
}

fn sort<'js>(This(cursor): This<Object<'js>>, args: Rest<Value<'js>>) -> Result<Object<'js>> {
    let opts = format_sort(cursor.ctx().clone(), args)?;
    call(&cursor, "_addStage", (object!(cursor.ctx(); "$sort" => opts),))
}

fn register_aggregation(ctx: &Ctx<'_>) -> Result<()> {
    let (parent, proto) = subclass(ctx)?;

    crate::js::methods! { &proto;
        "_hasWriteStage"(0) => has_write_stage;
        "_command"(0) => command;
        "_open"(0) => open_aggregation;
        "_setBatchSize"(1) => find::set_batch;
        "_setMaxTimeMS"(1) => find::set_max_time;
        "_addStage"(1) => add_stage;
        "explain"(1) => explain;
        "projection"(1) => projection;
        "skip"(1) => skip;
        "sort"(2) => sort;
    }
    let methods = object!(ctx;
        "batchSize" => "Sets how many documents the server returns per batch, and how many the shell prints per iteration.",
        "close" => "Closes the cursor and frees its server resources.",
        "explain" => "Returns the execution plan of the aggregation pipeline.",
        "forEach" => "Calls a function for each document. Returning false stops the iteration.",
        "hasNext" => "Returns true when another document is available.",
        "isClosed" => "Returns true once the server-side cursor is closed.",
        "isExhausted" => "Returns true when the cursor is closed and no buffered documents remain.",
        "itcount" => "Iterates the cursor and returns how many documents it yielded.",
        "map" => "Applies a function to each document as it is returned.",
        "maxTimeMS" => "Sets a time limit in milliseconds for the pipeline on the server.",
        "next" => "Returns the next document, or null when the cursor is exhausted.",
        "objsLeftInBatch" => "Returns how many documents remain in the current batch.",
        "pretty" => "Kept for compatibility. Results are always pretty-printed.",
        "projection" => "Appends a $project stage to the pipeline.",
        "skip" => "Appends a $skip stage to the pipeline.",
        "sort" => "Appends a $sort stage to the pipeline.",
        "toArray" => "Returns all remaining documents as an array.",
        "tryNext" => "Returns the next document if one is ready.",
    );
    describe_cursor(parent, proto, "AggregationCursor", "Aggregation Cursor", 5, aggregation, methods)
}

fn register_command(ctx: &Ctx<'_>) -> Result<()> {
    let (parent, proto) = subclass(ctx)?;
    proto.prop(
        "_open",
        Property::from(Function::new(ctx.clone(), open_command)?.with_name("_open")?).writable().configurable(),
    )?;
    proto.prop(
        "_setBatchSize",
        Property::from(Function::new(ctx.clone(), find::set_batch)?.with_name("_setBatchSize")?.with_length(1)?)
            .writable()
            .configurable(),
    )?;
    proto.prop(
        "_setMaxTimeMS",
        Property::from(Function::new(ctx.clone(), find::set_max_time)?.with_name("_setMaxTimeMS")?.with_length(1)?)
            .writable()
            .configurable(),
    )?;
    let methods = object!(ctx;
        "batchSize" => "Sets how many documents the server returns per batch.",
        "close" => "Closes the cursor and frees its server resources.",
        "forEach" => "Calls a function for each document.",
        "hasNext" => "Returns true when another document is available.",
        "isClosed" => "Returns true once the server-side cursor is closed.",
        "isExhausted" => "Returns true when the cursor is closed and no buffered documents remain.",
        "itcount" => "Iterates the cursor and returns how many documents it yielded.",
        "maxTimeMS" => "Sets a time limit in milliseconds for each getMore.",
        "next" => "Returns the next document, or null when the cursor is exhausted.",
        "objsLeftInBatch" => "Returns how many documents remain in the current batch.",
        "toArray" => "Returns all remaining documents as an array.",
        "tryNext" => "Returns the next document if one is ready.",
    );
    describe_cursor(parent, proto, "RunCommandCursor", "Command Cursor", 4, run_command, methods)
}

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    register_aggregation(ctx)?;
    register_command(ctx)
}
