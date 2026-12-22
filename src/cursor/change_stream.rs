//! Change stream cursor behavior.

use crate::errors;
use crate::errors::ErrorClass;
use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Function, Object, Result, Value,
};

use super::{argument, block_warning, call, describe_cursor, new_abstract, open_batch, set_defined, subclass};
use crate::command::{wire_fields, Accept, Fields};
use crate::engine::msh;
use crate::js::{assign, object};

const AGGREGATE_OPTIONS: &Fields = &[
    ("allowDiskUse", Accept::Defined),
    ("bypassDocumentValidation", Accept::Defined),
    ("collation", Accept::Object),
    ("comment", Accept::Defined),
    ("hint", Accept::Defined),
    ("let", Accept::Defined),
    ("maxTimeMS", Accept::Number),
    ("readConcern", Accept::Defined),
    ("writeConcern", Accept::Defined),
];
const DRIVER_OPTIONS: &[&str] = &[
    "batchSize",
    "bsonRegExp",
    "checkKeys",
    "cursor",
    "enableUtf8Validation",
    "explain",
    "fieldsAsRaw",
    "ignoreUndefined",
    "maxAwaitTimeMS",
    "promoteBuffers",
    "promoteLongs",
    "promoteValues",
    "raw",
    "readPreference",
    "serializeFunctions",
    "session",
    "timeoutMode",
    "timeoutMS",
    "useBigInt64",
];

pub(crate) struct WatchArguments<'js> {
    pipeline: Array<'js>,
    options: Object<'js>,
}

pub(crate) enum WatchTarget<'js> {
    Collection(Value<'js>),
    Database(Value<'js>),
    Deployment(Value<'js>),
}

impl<'js> WatchArguments<'js> {
    pub(crate) fn parse(pipeline: Value<'js>, options: Value<'js>) -> Result<Self> {
        let ctx = pipeline.ctx().clone();
        let (pipeline, options) = if let Some(array) = pipeline.as_array() {
            (array.clone(), options)
        } else {
            (Array::new(ctx.clone())?, if pipeline.is_undefined() { options } else { pipeline })
        };
        if options.is_null() {
            return Err(crate::errors::nullish_property(&options, "resumeAfter"));
        }
        let options = assign(&ctx, (Object::new(ctx.clone())?, options))?;
        Ok(Self { pipeline, options })
    }

    pub(crate) fn open(
        self,
        mongo: Object<'js>,
        database: Value<'js>,
        target: WatchTarget<'js>,
    ) -> Result<Object<'js>> {
        let ctx = mongo.ctx().clone();
        let null = Value::new_null(ctx.clone());
        let (collection, description, options, current) = match target {
            WatchTarget::Collection(name) => (name.clone(), name, self.options, true),
            WatchTarget::Database(name) => (null, name, self.options, true),
            WatchTarget::Deployment(uri) => {
                let options = assign(&ctx, (object!(ctx; "allChangesForCluster" => true), self.options))?;
                (null, uri, options, false)
            }
        };
        let internals = msh(&ctx);
        let constructor: Constructor = internals.get("ChangeStreamCursor")?;
        let cursor: Object =
            constructor.construct((mongo, database, collection, self.pipeline, options, description))?;
        let batch: Object = call(&cursor, "_cursor", ())?;
        call::<()>(&batch, "start", ())?;
        if current {
            internals.set("currentCursor", cursor.clone())?;
        }
        Ok(cursor)
    }
}

fn new_change_stream<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let cursor = new_abstract(ctx.clone(), argument(&ctx, &args, 0))?;
    let options = match argument(&ctx, &args, 4).into_object() {
        Some(options) => options,
        None => Object::new(ctx.clone())?,
    };
    cursor.set("_database", argument(&ctx, &args, 1))?;
    cursor.set("_collectionName", argument(&ctx, &args, 2))?;
    cursor.set("_pipeline", argument(&ctx, &args, 3))?;
    cursor.set("_options", options)?;
    cursor.set("_description", argument(&ctx, &args, 5))?;
    Ok(cursor)
}

fn open(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = cursor.ctx();
    let opts: Object = cursor.get("_options")?;
    let stage = Object::new(ctx.clone())?;
    for key in opts.keys::<String>() {
        let key = key?;
        if !AGGREGATE_OPTIONS.iter().any(|(name, _)| *name == key) && !DRIVER_OPTIONS.contains(&key.as_str()) {
            let value: Value = opts.get(key.as_str())?;
            stage.prop(key, Property::from(value).writable().enumerable().configurable())?;
        }
    }
    let pipeline = Array::new(ctx.clone())?;
    pipeline.set(0, object!(ctx; "$changeStream" => stage))?;
    for (index, stage) in cursor.get::<_, Array>("_pipeline")?.iter::<Value>().enumerate() {
        pipeline.set(index + 1, stage?)?;
    }
    let name: Value = cursor.get("_collectionName")?;
    let name = if name.is_null() { Value::new_int(ctx.clone(), 1) } else { name };
    let size: Value = opts.get("batchSize")?;
    let batch = Object::new(ctx.clone())?;
    if size.is_number() {
        batch.set("batchSize", size.clone())?;
    }
    let command = object!(ctx; "aggregate" => name, "pipeline" => pipeline, "cursor" => batch);
    let command = assign(ctx, (command, wire_fields(ctx, opts.as_value(), AGGREGATE_OPTIONS)?))?;
    let database: Object = cursor.get("_database")?;
    let options = Object::new(ctx.clone())?;
    set_defined(&options, "batchSize", size)?;
    set_defined(&options, "maxTimeMS", opts.get("maxAwaitTimeMS")?)?;
    options.set("tailable", true)?;
    options.set("awaitData", true)?;
    options.set("trackResumeToken", true)?;
    open_batch(&cursor, database, options, super::request::Source::ChangeStream(command.into_value()))
}

fn page(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let internals = msh(cursor.ctx());
    let result = super::new_page(&cursor)?;
    let docs: Array = result.get("documents")?;
    super::append_page(&cursor, &docs, |index| {
        let configured: Coerced<f64> = internals.get::<_, Function>("displayBatchSize")?.call(())?;
        Ok((index as f64) < configured.0)
    })?;
    result.set("cursorHasMore", true)?;
    Ok(result)
}

fn printable(This(cursor): This<Object<'_>>) -> Result<String> {
    let description: Coerced<String> = cursor.get("_description")?;
    Ok(format!("ChangeStreamCursor on {}", description.0))
}

fn maybe_warn(cursor: &Object<'_>, what: &str) -> Result<()> {
    if !cursor.get::<_, Coerced<bool>>("_blockWarningsDisabled")?.0 {
        block_warning(cursor.ctx(), &format!("If there are no documents in the batch, {what} will block."))?;
    }
    Ok(())
}

fn has_next(This(cursor): This<Object<'_>>) -> Result<bool> {
    maybe_warn(&cursor, "hasNext")?;
    let batch: Object = call(&cursor, "_cursor", ())?;
    call(&batch, "hasNext", ())
}

fn next(This(cursor): This<Object<'_>>) -> Result<Value<'_>> {
    maybe_warn(&cursor, "next")?;
    wait_for_event(This(cursor))
}

fn wait_for_event(This(cursor): This<Object<'_>>) -> Result<Value<'_>> {
    let batch: Object = call(&cursor, "_cursor", ())?;
    if super::Lifecycle::get(&batch)?.killed() {
        return Err(errors::thrown(cursor.ctx(), ErrorClass::MongoAPIError, "ChangeStream is closed"));
    }
    let doc: Value = call(&batch, "next", ())?;
    if doc.is_null() {
        return Err(errors::thrown(cursor.ctx(), ErrorClass::MongoRuntimeError, "ChangeStream is closed"));
    }
    call(&cursor, "_apply", (doc,))
}

fn try_next(This(cursor): This<Object<'_>>) -> Result<Value<'_>> {
    if is_closed(This(cursor.clone()))? {
        return Err(errors::thrown(
            cursor.ctx(),
            ErrorClass::MongoshRuntimeError,
            "Cannot call tryNext on closed cursor",
        ));
    }
    super::try_next(This(cursor))
}

fn is_closed(This(cursor): This<Object<'_>>) -> Result<bool> {
    let Some(batch) = cursor.get::<_, Option<Object>>("_batch")? else { return Ok(false) };
    // The server can close its cursor in the batch that carries invalidate.
    // Keep that batch readable until the caller consumes its final event.
    let state = super::Lifecycle::get(&batch)?;
    Ok(state.killed() || state.closed() && call::<usize>(&batch, "buffered", ())? == 0)
}

fn close(This(cursor): This<Object<'_>>) -> Result<()> {
    let batch: Object = call(&cursor, "_cursor", ())?;
    // Explicitly closed change streams cannot be read, even with no live
    // server cursor.
    super::batch::close_cursor(&batch, true)
}

fn resume_token(This(cursor): This<Object<'_>>) -> Result<Value<'_>> {
    if let Some(batch) = cursor.get::<_, Option<Object>>("_batch")? {
        batch.get("resumeToken")
    } else {
        Ok(Value::new_undefined(cursor.ctx().clone()))
    }
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let (parent, proto) = subclass(ctx)?;

    proto.prop(
        crate::js::ShellSymbol::Printable.get(ctx)?,
        Property::from(Function::new(ctx.clone(), printable)?).writable().configurable(),
    )?;

    crate::js::methods! { &proto;
        "_open"(0) => open;
        "_tailable"(0) => || true;
        "_it"(0) => page;
        "_iterate"(1) => wait_for_event;
        "batchSize"(1) => |ctx: Ctx<'js>| -> Result<()> {
            Err(errors::thrown(&ctx, ErrorClass::MongoshUnimplementedError, "Cannot call batchSize on a change stream cursor"))
        };
        "maxTimeMS"(1) => |ctx: Ctx<'js>| -> Result<()> {
            Err(errors::thrown(&ctx, ErrorClass::MongoshUnimplementedError, "Cannot call maxTimeMS on a change stream cursor"))
        };
        "objsLeftInBatch"(0) => |ctx: Ctx<'js>| -> Result<()> {
            Err(errors::thrown(&ctx, ErrorClass::MongoshUnimplementedError, "Cannot call objsLeftInBatch on a change stream cursor"))
        };
        "hasNext"(0) => has_next;
        "close"(0) => close;
        "next"(0) => next;
        "tryNext"(0) => try_next;
        "isClosed"(0) => is_closed;
        "isExhausted"(0) => |ctx: Ctx<'js>| -> Result<()> {
            Err(errors::thrown(&ctx, ErrorClass::MongoshInvalidInputError, "isExhausted is not implemented for ChangeStreams because after closing a cursor, the remaining documents in the batch are no longer accessible. If you want to see if the cursor is closed use isClosed. If you want to see if there are documents left in the batch, use tryNext."))
        };
        "toArray"(0) => |ctx: Ctx<'js>| -> Result<()> {
            Err(errors::thrown(&ctx, ErrorClass::MongoshUnimplementedError, "Cannot call toArray on a change stream cursor"))
        };
        "getResumeToken"(0) => resume_token;
    }
    for name in ["batchSize", "maxTimeMS"] {
        crate::help::attach_help(&proto.get(name)?, "", None, Some("Not available on change streams"))?;
    }
    crate::help::attach_help(&proto.get("objsLeftInBatch")?, "", None, None)?;
    let methods = object!(ctx;
        "close" => "Closes the change stream.",
        "getResumeToken" => "Returns the token to resume the stream after the last event received.",
        "hasNext" => "Waits until another event is available. Blocks while the stream is idle.",
        "isClosed" => "Returns true once the change stream is closed.",
        "itcount" => "Returns the number of events currently available.",
        "next" => "Returns the next event, waiting for one if necessary.",
        "tryNext" => "Returns the next event if one is available, otherwise null.",
    );
    describe_cursor(parent, proto, "ChangeStreamCursor", "Change Stream Cursor", 6, new_change_stream, methods)
}
