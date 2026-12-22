//! Aggregation and raw command cursors.

use crate::errors;
use crate::errors::ErrorClass;
use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Ctx, Function, Object, Result, Value,
};

use super::{argument, call, describe_cursor, find, new_abstract, open_batch, set_defined, subclass, truthy};
use crate::engine::msh;
use crate::{
    command::{wire_fields, Accept, Execution, Fields, OperationOptions},
    js::{assign, object},
};

const FIELDS: &Fields = &[
    ("bypassDocumentValidation", Accept::True),
    ("allowDiskUse", Accept::Boolean),
    ("hint", Accept::Truthy),
    ("let", Accept::Truthy),
    ("comment", Accept::Defined),
    ("readConcern", Accept::Defined),
    ("collation", Accept::Object),
    ("maxTimeMS", Accept::Number),
];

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
    let resolved = OperationOptions::resolve(&options)?;
    cursor.set("_database", argument(&ctx, &args, 1))?;
    cursor.set("_collectionName", argument(&ctx, &args, 2))?;
    cursor.set("_pipeline", call::<Value>(pipeline.as_object(), "slice", ())?)?;
    let options: Object = call(&ctx.globals().get("Object")?, "assign", (Object::new(ctx.clone())?, options))?;
    if options.contains_key("background")? {
        crate::native::write_text("Warning: the background option is not supported by the aggregate method and will be ignored, use runCommand to use { background: true } with Atlas Data Federation\n", false);
    }
    super::initial_max_time(&cursor, &options)?;
    options.set("readConcern", resolved.read_concern)?;
    cursor.set("_options", options)?;
    cursor.set("_readPref", resolved.read_preference.for_cursor(&ctx)?)?;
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
        nested.into_object().ok_or_else(|| {
            errors::thrown(ctx, ErrorClass::MongoInvalidArgumentError, "Cursor options must be an object")
        })?
    };
    let size: Value = opts.get("batchSize")?;
    if truthy(&size)? && !call::<bool>(&cursor, "_hasWriteStage", ())? {
        batch.set("batchSize", size)?;
    }
    let cmd = object!(ctx; "aggregate" => name, "pipeline" => cursor.get::<_, Value>("_pipeline")?, "cursor" => batch);
    let cmd = assign(ctx, (cmd, wire_fields(ctx, opts.as_value(), FIELDS)?))?;
    if call(&cursor, "_hasWriteStage", ())? {
        if let Some(concern) = crate::database::write_concern(&cursor.get("_database")?, opts.as_value())? {
            cmd.set("writeConcern", concern)?;
        }
    }
    Ok(cmd)
}

fn open_aggregation(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = cursor.ctx();
    let database: Object = cursor.get("_database")?;
    let opts: Object = cursor.get("_options")?;
    let options = wire_fields(ctx, opts.as_value(), Execution::FIELDS)?;
    let write_stage = call(&cursor, "_hasWriteStage", ())?;
    let read_preference = if write_stage { None } else { Some(cursor.get("_readPref")?) };
    let size: Value = opts.get("batchSize")?;
    if size.as_number().is_some_and(|size| size > 0.0) {
        options.set("batchSize", size)?;
    }
    set_defined(&options, "comment", opts.get("comment")?)?;
    set_defined(&options, "signal", opts.get("signal")?)?;
    open_batch(&cursor, database, options, super::request::Source::Aggregate { write_stage, read_preference })
}

fn open_command(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = cursor.ctx();
    let database: Object = cursor.get("_database")?;
    let opts: Object = cursor.get("_options")?;
    let options = Object::new(ctx.clone())?;
    for key in ["batchSize", "maxTimeMS", "comment"] {
        set_defined(&options, key, opts.get(key)?)?;
    }
    open_batch(&cursor, database, options, super::request::Source::Command(cursor.get("_commandDoc")?))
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
    let options = crate::command::Options { operation: crate::command::Operation::Read, ..Default::default() };
    crate::database::execute(
        &cursor.get("_database")?,
        command.into_value(),
        options,
        crate::database::CommandTarget::Database,
    )
}

fn projection<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    call(&cursor, "_addStage", (object!(cursor.ctx(); "$project" => argument(cursor.ctx(), &args, 0)),))
}

fn skip<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = cursor.ctx();
    let value = argument(ctx, &args, 0);
    let value = if value.is_undefined() { Value::new_null(ctx.clone()) } else { value };
    call(&cursor, "_addStage", (object!(cursor.ctx(); "$skip" => value),))
}

fn sort<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = cursor.ctx();
    let value = argument(ctx, &args, 0);
    let value = if value.is_undefined() { Value::new_null(ctx.clone()) } else { value };
    call(&cursor, "_addStage", (object!(ctx; "$sort" => value),))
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
        "batchSize" => super::documentation::BATCH_SIZE,
        "close" => super::documentation::CLOSE,
        "explain" => "Returns the execution plan of the aggregation pipeline.",
        "forEach" => super::documentation::FOR_EACH,
        "hasNext" => super::documentation::HAS_NEXT,
        "isClosed" => super::documentation::IS_CLOSED,
        "isExhausted" => super::documentation::IS_EXHAUSTED,
        "itcount" => super::documentation::ITCOUNT,
        "map" => super::documentation::MAP,
        "maxTimeMS" => "Sets a time limit in milliseconds for the pipeline on the server.",
        "next" => super::documentation::NEXT,
        "objsLeftInBatch" => super::documentation::OBJS_LEFT_IN_BATCH,
        "pretty" => super::documentation::PRETTY,
        "projection" => "Appends a $project stage to the pipeline.",
        "skip" => "Appends a $skip stage to the pipeline.",
        "sort" => "Appends a $sort stage to the pipeline.",
        "toArray" => super::documentation::TO_ARRAY,
        "tryNext" => super::documentation::TRY_NEXT,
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
        "close" => super::documentation::CLOSE,
        "forEach" => "Calls a function for each document.",
        "hasNext" => super::documentation::HAS_NEXT,
        "isClosed" => super::documentation::IS_CLOSED,
        "isExhausted" => super::documentation::IS_EXHAUSTED,
        "itcount" => super::documentation::ITCOUNT,
        "maxTimeMS" => "Sets a time limit in milliseconds for each getMore.",
        "next" => super::documentation::NEXT,
        "objsLeftInBatch" => super::documentation::OBJS_LEFT_IN_BATCH,
        "toArray" => super::documentation::TO_ARRAY,
        "tryNext" => super::documentation::TRY_NEXT,
    );
    describe_cursor(parent, proto, "RunCommandCursor", "Command Cursor", 4, run_command, methods)
}

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    register_aggregation(ctx)?;
    register_command(ctx)
}
