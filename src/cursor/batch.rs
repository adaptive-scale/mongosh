//! Buffer one driver batch at a time for shell cursor iteration.

use std::time::Duration;

use mongodb::options::CursorType;
use rquickjs::{
    class::{JsClass, Readable, Trace, Tracer},
    function::{Rest, This},
    Array, CatchResultExt, Class, Constructor, Ctx, JsLifetime, Object, Result, Value,
};

use super::{argument, call, truthy, Lifecycle};
use crate::command::{self, Operation};
use crate::js::{nullish, object};
use crate::{bson_bindings, engine::msh, native};

#[derive(Clone)]
pub(super) enum Source<'js> {
    Find(Value<'js>),
    Aggregate { write_stage: bool, read_preference: Option<Value<'js>> },
    Command(Value<'js>),
    ChangeStream(Value<'js>),
}

#[derive(Clone)]
struct CursorCommand<'js> {
    owner: Object<'js>,
    database: Object<'js>,
    source: Source<'js>,
}

// The stored JS values belong to the batch's context and are all traced.
unsafe impl<'js> JsLifetime<'js> for CursorCommand<'js> {
    type Changed<'to> = CursorCommand<'to>;
}

impl<'js> Trace<'js> for CursorCommand<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.owner.trace(tracer);
        self.database.trace(tracer);
        match &self.source {
            Source::Find(value) | Source::Command(value) | Source::ChangeStream(value) => value.trace(tracer),
            Source::Aggregate { read_preference, .. } => read_preference.trace(tracer),
        }
    }
}

impl<'js> JsClass<'js> for CursorCommand<'js> {
    const NAME: &'static str = "CursorCommand";
    type Mutable = Readable;

    fn constructor(_: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

impl<'js> CursorCommand<'js> {
    fn prepare(self, mongo: &Object<'js>, name: Value<'js>) -> Result<command::Request<'js>> {
        let session = crate::database::command_session(&self.database)?;
        let (operation, document, read_preference) = match self.source {
            Source::Find(preference) => (Operation::CursorRead, call(&self.owner, "_command", ())?, Some(preference)),
            Source::Aggregate { write_stage, read_preference } => {
                let operation = if write_stage { Operation::WriteAggregation } else { Operation::CursorRead };
                (operation, call(&self.owner, "_command", ())?, read_preference)
            }
            Source::Command(document) => (Operation::Raw, document, None),
            Source::ChangeStream(document) => (Operation::ChangeStream, document, None),
        };
        command::prepare(mongo, name, document, command::Options { operation, session, read_preference })
    }
}

pub(super) fn new<'js>(
    owner: &Object<'js>,
    database: Object<'js>,
    options: Object<'js>,
    source: Source<'js>,
) -> Result<Object<'js>> {
    let ctx = owner.ctx();
    let ctor: Constructor = msh(ctx).get("BatchCursor")?;
    let name: Value = database.get("_name")?;
    let request = Class::instance(ctx.clone(), CursorCommand { owner: owner.clone(), database, source })?;
    ctor.construct((owner.get::<_, Value>("_mongo")?, name, request, options))
}

fn new_batch<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let options = argument(&ctx, &args, 3);
    let options = if truthy(&options)? { options } else { Object::new(ctx.clone())?.into_value() };
    let batch = object!(&ctx; "mongo" => argument(&ctx, &args, 0), "dbName" => argument(&ctx, &args, 1),
        "command" => argument(&ctx, &args, 2), "options" => options, "buffer" => Array::new(ctx.clone())?,
        "position" => 0, "resumeToken" => Value::new_undefined(ctx.clone()),
        "postBatchResumeToken" => Value::new_undefined(ctx.clone()));
    Lifecycle::install(&batch)?;
    Ok(batch)
}

fn buffered(This(batch): This<Object<'_>>) -> Result<usize> {
    let buffer: Array = batch.get("buffer")?;
    let position: usize = batch.get("position")?;
    Ok(buffer.len().saturating_sub(position))
}

fn take(This(batch): This<Object<'_>>) -> Result<Value<'_>> {
    let ctx = batch.ctx();
    let buffer: Array = batch.get("buffer")?;
    let position = batch.get::<_, usize>("position")?;
    let doc: Value = buffer.get(position)?;
    let last = position + 1 == buffer.len();
    let options: Object = batch.get("options")?;
    if options.get::<_, Option<bool>>("trackResumeToken")? == Some(true) {
        let post_batch: Value = batch.get("postBatchResumeToken")?;
        let token = if last && !post_batch.is_undefined() {
            post_batch
        } else if let Some(event) = doc.as_object() {
            event.get("_id")?
        } else {
            Value::new_undefined(ctx.clone())
        };
        if !token.is_undefined() {
            batch.set("resumeToken", token)?;
        }
    }
    if last {
        batch.set("buffer", Array::new(ctx.clone())?)?;
        batch.set("position", 0)?;
        batch.set("postBatchResumeToken", Value::new_undefined(ctx.clone()))?;
    } else {
        batch.set("position", position + 1)?;
    }
    Ok(doc)
}

fn zero_id<'js>(ctx: &Ctx<'js>, id: Value<'js>) -> Result<bool> {
    if id.is_undefined() || id.is_null() || id.as_number() == Some(0.0) {
        return Ok(true);
    }
    let ctor = bson_bindings::constructor(ctx, "Long")?;
    if call::<bool>(ctor.as_inner().as_inner(), "isLong", (id.clone(),))? {
        return call(&id.get()?, "isZero", ());
    }
    Ok(false)
}

fn accept<'js>(This(batch): This<Object<'js>>, reply: Value<'js>) -> Result<()> {
    let ctx = batch.ctx();
    let cursor = reply.as_object().map(|reply| reply.get::<_, Option<Object>>("cursor")).transpose()?.flatten();
    let Some(cursor) = cursor else { return call(&batch, "finish", ()) };
    let first: Value = cursor.get("firstBatch")?;
    let docs: Value = if truthy(&first)? {
        first
    } else {
        let next: Value = cursor.get("nextBatch")?;
        if truthy(&next)? {
            next
        } else {
            Array::new(ctx.clone())?.into_value()
        }
    };
    let docs: Array = crate::inspect::mark_server(docs, true)?.get()?;
    // A getMore is issued only after the previous batch is exhausted.
    let empty = docs.is_empty();
    batch.set("buffer", docs)?;
    batch.set("position", 0)?;
    let id: Value = cursor.get("id")?;
    let token: Value = cursor.get("postBatchResumeToken")?;
    if empty && !token.is_undefined() {
        batch.set("resumeToken", token.clone())?;
    }
    batch.set("postBatchResumeToken", token)?;
    if zero_id(ctx, id)? {
        call::<()>(&batch, "finish", ())?;
    }
    Ok(())
}

fn finish(This(batch): This<Object<'_>>) -> Result<()> {
    let state = Lifecycle::get(&batch)?;
    if !state.killed() {
        Lifecycle::Exhausted.set(&batch)?;
    }
    if let Some(handle) = state.handle() {
        native::cursor_close(handle);
    }
    Ok(())
}

fn start(This(batch): This<Object<'_>>) -> Result<()> {
    let ctx = batch.ctx();
    check_signal(&batch)?;
    if Lifecycle::get(&batch)?.started() {
        return Ok(());
    }
    let mongo: Object = batch.get("mongo")?;
    call::<()>(&mongo, "_assertOpen", ())?;
    Lifecycle::Opening.set(&batch)?;
    let opened = (|| {
        let request: Class<CursorCommand> = batch.get("command")?;
        let request = request.try_borrow()?.clone();
        let request = request.prepare(&mongo, batch.get("dbName")?)?;
        native::cursor_open(request, driver_options(&batch.get("options")?)?)
    })();
    let opening = matches!(Lifecycle::get(&batch)?, Lifecycle::Opening);
    match opened {
        Ok(opened) if opening => {
            Lifecycle::Live(opened.handle).set(&batch)?;
            let result: Result<()> =
                call(&batch, "accept", (opened.first_batch.unwrap_or_else(|| Value::new_null(ctx.clone())),));
            if result.is_err() {
                finish(This(batch))?;
            }
            result
        }
        Ok(opened) => {
            // A timer callback can close the cursor while it is opening.
            native::cursor_close(opened.handle);
            Ok(())
        }
        Err(error) => {
            if opening {
                Lifecycle::Failed.set(&batch)?;
            }
            Err(error)
        }
    }
}

fn driver_options<'js>(options: &Object<'js>) -> Result<native::CursorOptions<'js>> {
    let tailable = options.get::<_, Value>("tailable")?.as_bool() == Some(true);
    let await_data = options.get::<_, Value>("awaitData")?.as_bool() == Some(true);
    let cursor_type = tailable.then_some(if await_data { CursorType::TailableAwait } else { CursorType::Tailable });
    let batch_size = options.get::<_, Value>("batchSize")?.as_number().filter(|n| *n > 0.0).map(|n| n as u32);
    let max_time =
        options.get::<_, Value>("maxTimeMS")?.as_number().filter(|n| *n > 0.0).map(|n| Duration::from_millis(n as u64));
    let comment: Value = options.get("comment")?;
    Ok(native::CursorOptions {
        cursor_type,
        batch_size,
        max_time,
        comment: (!nullish(&comment)).then_some(comment),
        signal: Some(options.get("signal")?),
    })
}

fn check_signal(batch: &Object<'_>) -> Result<()> {
    let options: Object = batch.get("options")?;
    let signal: Value = options.get("signal")?;
    if let Some(signal) = signal.as_object() {
        if signal.get::<_, Value>("aborted")?.as_bool() == Some(true) {
            let reason: Value = signal.get("reason")?;
            let _ = close(This(batch.clone())).catch(batch.ctx());
            return Err(batch.ctx().throw(reason));
        }
    }
    Ok(())
}

fn fetch(This(batch): This<Object<'_>>) -> Result<bool> {
    let ctx = batch.ctx();
    let Some(handle) = Lifecycle::get(&batch)?.handle() else { return Ok(false) };
    if buffered(This(batch.clone()))? != 0 {
        return Ok(true);
    }
    let options: Object = batch.get("options")?;
    let result = native::cursor_more(ctx, handle, options.get("signal")?);
    if Lifecycle::get(&batch)?.closed() {
        // A callback closed the cursor while the driver owned the handle.
        native::cursor_close(handle);
        return result.map(|_| false);
    }
    let reply = match result {
        Ok(Some(reply)) => reply,
        result => {
            finish(This(batch))?;
            return result.map(|_| false);
        }
    };
    call::<()>(&batch, "accept", (reply,))?;
    Ok(true)
}

fn next(This(batch): This<Object<'_>>) -> Result<Value<'_>> {
    call::<()>(&batch, "start", ())?;
    loop {
        if call::<usize>(&batch, "buffered", ())? != 0 {
            return call(&batch, "take", ());
        }
        if !call::<bool>(&batch, "fetch", ())? {
            return Ok(Value::new_null(batch.ctx().clone()));
        }
    }
}

fn try_next(This(batch): This<Object<'_>>) -> Result<Value<'_>> {
    call::<()>(&batch, "start", ())?;
    if call::<usize>(&batch, "buffered", ())? != 0
        || call::<bool>(&batch, "fetch", ())? && call::<usize>(&batch, "buffered", ())? != 0
    {
        return call(&batch, "take", ());
    }
    Ok(Value::new_null(batch.ctx().clone()))
}

fn has_next(This(batch): This<Object<'_>>) -> Result<bool> {
    call::<()>(&batch, "start", ())?;
    loop {
        if call::<usize>(&batch, "buffered", ())? != 0 {
            return Ok(true);
        }
        if !call::<bool>(&batch, "fetch", ())? {
            return Ok(false);
        }
    }
}

fn close(This(batch): This<Object<'_>>) -> Result<()> {
    close_cursor(&batch, false)
}

pub(super) fn close_cursor(batch: &Object<'_>, discard_buffer: bool) -> Result<()> {
    let state = Lifecycle::get(batch)?;
    // Server exhaustion leaves the final batch readable. An explicit stream
    // close invalidates it, even after the server has released the cursor.
    let handle = state.handle();
    let next =
        if discard_buffer || handle.is_some() || state.killed() { Lifecycle::Killed } else { Lifecycle::Exhausted };
    next.set(batch)?;
    if let Some(handle) = handle {
        native::cursor_kill(batch.ctx(), handle)?;
    }
    Ok(())
}

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    let prototype = Object::new(ctx.clone())?;

    crate::js::methods! { &prototype;
        "accept"(1) => accept;
        "buffered"(0) => buffered;
        "take"(0) => take;
        "finish"(0) => finish;
        "start"(0) => start;
        "fetch"(0) => fetch;
        "next"(0) => next;
        "tryNext"(0) => try_next;
        "hasNext"(0) => has_next;
        "close"(0) => close;
    }
    let ctor =
        Constructor::new_prototype(ctx, prototype, new_batch)?.into_inner().with_name("BatchCursor")?.with_length(4)?;
    msh(ctx).set("BatchCursor", ctor)
}

#[cfg(test)]
mod tests {
    use crate::engine::{eval_user, Engine};

    #[test]
    fn change_stream_tokens_advance_with_consumed_events() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r#"
                const batch = new __msh.BatchCursor(null, 'test', null, {trackResumeToken: true});
                batch.accept({cursor: {id: 1, nextBatch: [], postBatchResumeToken: 'empty'}});
                const initial = batch.resumeToken;
                batch.accept({cursor: {id: 1, nextBatch: [{_id: 'first'}, {_id: 'last'}], postBatchResumeToken: 'end'}});
                const before = batch.resumeToken;
                batch.take();
                const afterFirst = batch.resumeToken;
                batch.take();
                const afterLast = batch.resumeToken;
                batch.accept({cursor: {id: 1, nextBatch: [{_id: 'single'}]}});
                batch.take();
                [initial, before, afterFirst, afterLast, batch.resumeToken].join(',');
                "#,
                "<change stream token test>",
            )
            .unwrap();
            assert_eq!(result.get::<String>().unwrap(), "empty,empty,first,end,single");
        });
    }
}
