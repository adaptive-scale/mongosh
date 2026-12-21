//! Change stream cursor behavior.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Function, Object, Result, Symbol, Value,
};

use super::{
    argument, block_warning, call, describe_cursor, error_code, new_abstract, open_batch, set_defined, subclass,
    thrown, truthy,
};
use crate::engine::msh;
use crate::js::object;

fn new_change_stream<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let cursor = new_abstract(ctx.clone(), argument(&ctx, &args, 0))?;
    let options = argument(&ctx, &args, 4);
    cursor.set("_database", argument(&ctx, &args, 1))?;
    cursor.set("_collectionName", argument(&ctx, &args, 2))?;
    cursor.set("_pipeline", argument(&ctx, &args, 3))?;
    cursor.set("_options", if truthy(&options)? { options } else { Object::new(ctx.clone())?.into_value() })?;
    cursor.set("_description", argument(&ctx, &args, 5))?;
    Ok(cursor)
}

fn open(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = cursor.ctx();
    let opts: Object = cursor.get("_options")?;
    let stage = Object::new(ctx.clone())?;
    for key in [
        "fullDocument",
        "fullDocumentBeforeChange",
        "resumeAfter",
        "startAfter",
        "startAtOperationTime",
        "allChangesForCluster",
        "showExpandedEvents",
    ] {
        set_defined(&stage, key, opts.get(key)?)?;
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
    set_defined(&command, "collation", opts.get("collation")?)?;
    set_defined(&command, "comment", opts.get("comment")?)?;
    let mongo: Object = cursor.get("_mongo")?;
    let database: Object = cursor.get("_database")?;
    let options = Object::new(ctx.clone())?;
    set_defined(&options, "session", call(&database, "_sessionHandle", ())?)?;
    set_defined(&options, "readPreference", call(&mongo, "_readPreferenceForReads", ())?)?;
    set_defined(&options, "batchSize", size)?;
    set_defined(&options, "maxTimeMS", opts.get("maxAwaitTimeMS")?)?;
    options.set("tailable", true)?;
    options.set("awaitData", true)?;
    options.set("trackResumeToken", true)?;
    open_batch(&cursor, database, options, Some(command))
}

fn page(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = cursor.ctx();
    let internals = msh(ctx);
    let result: Object = internals.get::<_, Constructor>("CursorIterationResult")?.construct(())?;
    cursor.set("_currentIterationResult", result.clone())?;
    let docs: Array = result.get("documents")?;
    let mut index = 0;
    loop {
        let configured: Coerced<f64> = internals.get::<_, Function>("displayBatchSize")?.call(())?;
        if (index as f64).partial_cmp(&configured.0) != Some(std::cmp::Ordering::Less) {
            break;
        }
        let doc: Value = call(&cursor, "tryNext", ())?;
        if doc.is_null() {
            break;
        }
        docs.set(index, doc)?;
        index += 1;
    }
    result.set("cursorHasMore", true)?;
    Ok(result)
}

fn assert_open(This(cursor): This<Object<'_>>, method: String) -> Result<()> {
    if call::<bool>(&cursor, "_killed", ())? {
        return Err(thrown(cursor.ctx(), "MongoshRuntimeError", format!("Cannot call {method} on closed cursor")));
    }
    Ok(())
}

fn printable(This(cursor): This<Object<'_>>) -> Result<String> {
    let description: Coerced<String> = cursor.get("_description")?;
    Ok(format!("ChangeStreamCursor on {}", description.0))
}

fn set_batch_size<'js>(This(cursor): This<Object<'js>>, size: Value<'js>) -> Result<()> {
    cursor.get::<_, Object>("_options")?.set("batchSize", size)
}

fn maybe_warn(cursor: &Object<'_>, what: &str) -> Result<()> {
    if !cursor.get::<_, Coerced<bool>>("_blockWarningsDisabled")?.0 {
        block_warning(cursor.ctx(), &format!("If there are no documents in the batch, {what} will block."))?;
    }
    Ok(())
}

fn has_next(This(cursor): This<Object<'_>>) -> Result<bool> {
    call::<()>(&cursor, "_assertOpen", ("hasNext",))?;
    maybe_warn(&cursor, "hasNext")?;
    loop {
        let batch: Object = call(&cursor, "_cursor", ())?;
        call::<()>(&batch, "start", ())?;
        if call::<usize>(&batch, "buffered", ())? != 0 {
            return Ok(true);
        }
        if !call::<bool>(&batch, "fetch", ())? {
            return Ok(false);
        }
    }
}

fn next(This(cursor): This<Object<'_>>) -> Result<Value<'_>> {
    call::<()>(&cursor, "_assertOpen", ("next",))?;
    maybe_warn(&cursor, "next")?;
    loop {
        let doc = super::try_next(This(cursor.clone()))?;
        if !doc.is_null() {
            return Ok(doc);
        }
        let batch: Object = cursor.get("_batch")?;
        if batch.get::<_, Coerced<bool>>("closed")?.0 {
            return Ok(doc);
        }
    }
}

fn try_next(This(cursor): This<Object<'_>>) -> Result<Value<'_>> {
    if is_closed(This(cursor.clone()))? {
        return Err(thrown(cursor.ctx(), "MongoshRuntimeError", "Cannot call tryNext on closed cursor"));
    }
    super::try_next(This(cursor))
}

fn is_closed(This(cursor): This<Object<'_>>) -> Result<bool> {
    let Some(batch) = cursor.get::<_, Option<Object>>("_batch")? else { return Ok(false) };
    // The server can close its cursor in the batch that carries invalidate.
    // Keep that batch readable until the caller consumes its final event.
    Ok(batch.get::<_, bool>("killed")?
        || batch.get::<_, bool>("closed")? && call::<usize>(&batch, "buffered", ())? == 0)
}

fn close(This(cursor): This<Object<'_>>) -> Result<()> {
    let batch: Object = call(&cursor, "_cursor", ())?;
    // Explicitly closed change streams cannot be read, even with no live
    // server cursor.
    batch.set("killed", true)?;
    call(&batch, "close", ())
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
    let symbols: Object = msh(ctx).get("symbols")?;
    proto.prop(
        symbols.get::<_, Symbol>("asPrintable")?,
        Property::from(Function::new(ctx.clone(), printable)?).writable().configurable(),
    )?;

    crate::js::methods! { &proto;
        "_open"(0) => open;
        "_tailable"(0) => || true;
        "_it"(0) => page;
        "_assertOpen"(1) => assert_open;
        "_setBatchSize"(1) => set_batch_size;
        "_setMaxTimeMS"(0) => |ctx: Ctx<'js>| -> Result<()> {
            Err(thrown(&ctx, "MongoshInvalidInputError", "Cannot call maxTimeMS on a change stream cursor"))
        };
        "hasNext"(0) => has_next;
        "close"(0) => close;
        "next"(0) => next;
        "tryNext"(0) => try_next;
        "isClosed"(0) => is_closed;
        "isExhausted"(0) => |ctx: Ctx<'js>| -> Result<()> {
            Err(error_code(&ctx, "MongoshInvalidInputError", "isExhausted is not implemented for ChangeStreams because after closing a cursor, the remaining documents in the batch are no longer accessible. If you want to see if the cursor is closed use isClosed. If you want to see if there are documents left in the batch, use tryNext.", ""))
        };
        "toArray"(0) => |ctx: Ctx<'js>| -> Result<()> {
            Err(error_code(&ctx, "MongoshInvalidInputError", "Cannot call toArray on a change stream cursor; iterate it with tryNext() instead", ""))
        };
        "getResumeToken"(0) => resume_token;
    }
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
