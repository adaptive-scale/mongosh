//! Buffer one driver batch at a time for shell cursor iteration.

use rquickjs::{
    function::{Rest, This},
    Array, CatchResultExt, Class, Constructor, Ctx, Object, Result, Value,
};

use super::{
    argument, call,
    request::{driver_options, CursorCommand, Source},
    truthy, Lifecycle,
};
use crate::{bson_bindings, classes::ShellClass, command::Execution, js::object, native};

pub(super) fn new<'js>(
    owner: &Object<'js>,
    database: Object<'js>,
    options: Object<'js>,
    source: Source<'js>,
) -> Result<Object<'js>> {
    let ctx = owner.ctx();
    let ctor = ShellClass::BatchCursor.constructor(ctx);
    let name: Value = database.get("_name")?;
    let request = Class::instance(ctx.clone(), CursorCommand::new(owner, database, source)?)?;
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
    if let Err(error) = accept_reply(&batch, reply).catch(batch.ctx()) {
        let _ = finish(This(batch.clone())).catch(batch.ctx());
        return Err(error.throw(batch.ctx()));
    }
    if let Lifecycle::Fetching(handle) = Lifecycle::get(&batch)? {
        Lifecycle::Live(handle).set(&batch)?;
    }
    Ok(())
}

fn accept_reply<'js>(batch: &Object<'js>, reply: Value<'js>) -> Result<()> {
    let ctx = batch.ctx();
    let state = Lifecycle::get(batch)?;
    let cursor = reply.as_object().map(|reply| reply.get::<_, Option<Object>>("cursor")).transpose()?.flatten();
    let Some(cursor) = cursor else {
        return if Lifecycle::get(batch)? == state { finish(This(batch.clone())) } else { Ok(()) };
    };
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
    let id: Value = cursor.get("id")?;
    let token: Value = cursor.get("postBatchResumeToken")?;
    let exhausted = zero_id(ctx, id)?;
    // Reply processing can call JavaScript that closes the cursor.
    if Lifecycle::get(batch)? != state || finish_if_client_closed(batch)? {
        return Ok(());
    }
    // A getMore is issued only after the previous batch is exhausted.
    let empty = docs.is_empty();
    batch.set("buffer", docs)?;
    batch.set("position", 0)?;
    if empty && !token.is_undefined() {
        batch.set("resumeToken", token.clone())?;
    }
    batch.set("postBatchResumeToken", token)?;
    if exhausted {
        finish(This(batch.clone()))?;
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

fn finish_if_client_closed(batch: &Object<'_>) -> Result<bool> {
    let Some(handle) = Lifecycle::get(batch)?.handle() else { return Ok(false) };
    if native::cursor_client_is_open(handle) {
        return Ok(false);
    }
    batch.set("buffer", Array::new(batch.ctx().clone())?)?;
    batch.set("position", 0)?;
    Lifecycle::Killed.set(batch)?;
    Ok(true)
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
        // The lazy request holds the cursor that owns this batch. Release it
        // once opening begins so an abandoned cursor needs no cycle collection.
        batch.remove("command")?;
        if let Some(reply) = request.explain_batch()? {
            return Ok((None, reply));
        }
        let options: Object = batch.get("options")?;
        let request = request.prepare(&mongo, batch.get("dbName")?, Execution::for_cursor(options.as_value())?)?;
        let opened = native::cursor_open(request, driver_options(&options)?)?;
        Ok((Some(opened.handle), opened.first_batch.unwrap_or_else(|| Value::new_null(ctx.clone()))))
    })();
    let opening = matches!(Lifecycle::get(&batch)?, Lifecycle::Opening);
    match opened {
        Ok((handle, reply)) if opening => {
            if let Some(handle) = handle {
                Lifecycle::Fetching(handle.id()).set(&batch)?;
                handle.publish();
            }
            accept(This(batch), reply)
        }
        // A callback closed the cursor while it was opening. Dropping the
        // unpublished handle releases the driver cursor.
        Ok(_) => Ok(()),
        Err(error) => {
            if opening {
                Lifecycle::Failed.set(&batch)?;
            }
            Err(error)
        }
    }
}

fn check_signal(batch: &Object<'_>) -> Result<()> {
    let options: Object = batch.get("options")?;
    let signal: Value = options.get("signal")?;
    if let Some(signal) = signal.as_object() {
        if let Some(reason) = crate::scheduler::abort_reason(signal)? {
            let _ = close(This(batch.clone())).catch(batch.ctx());
            return Err(batch.ctx().throw(reason));
        }
    }
    Ok(())
}

fn fetch(This(batch): This<Object<'_>>) -> Result<bool> {
    let ctx = batch.ctx();
    let Lifecycle::Live(handle) = Lifecycle::get(&batch)? else { return Ok(false) };
    if buffered(This(batch.clone()))? != 0 {
        return Ok(true);
    }
    let options: Object = batch.get("options")?;
    let signal = options.get("signal")?;
    // Resolving the signal can call back into the cursor.
    if !matches!(Lifecycle::get(&batch)?, Lifecycle::Live(current) if current == handle) {
        return Ok(false);
    }
    Lifecycle::Fetching(handle).set(&batch)?;
    let result = native::cursor_more(ctx, handle, signal);
    if !matches!(Lifecycle::get(&batch)?, Lifecycle::Fetching(_)) {
        // A callback closed the cursor while the driver owned the handle.
        return result.map(|_| false);
    }
    let reply = match result {
        Ok(Some(reply)) => reply,
        Ok(None) => {
            finish(This(batch))?;
            return Ok(false);
        }
        Err(error) => {
            Lifecycle::Killed.set(&batch)?;
            native::cursor_close(handle);
            return Err(error);
        }
    };
    accept(This(batch), reply)?;
    Ok(true)
}

#[derive(PartialEq, Eq)]
pub(super) enum Availability {
    Buffered,
    EmptyBatch,
    End,
}

pub(super) fn read_step(batch: &Object<'_>) -> Result<Availability> {
    if finish_if_client_closed(batch)? {
        return Ok(Availability::End);
    }
    if buffered(This(batch.clone()))? != 0 {
        return Ok(Availability::Buffered);
    }
    if !fetch(This(batch.clone()))? {
        return Ok(Availability::End);
    }
    if buffered(This(batch.clone()))? != 0 {
        Ok(Availability::Buffered)
    } else {
        Ok(Availability::EmptyBatch)
    }
}

fn wait_for_item(batch: &Object<'_>) -> Result<bool> {
    start(This(batch.clone()))?;
    loop {
        match read_step(batch)? {
            Availability::Buffered => return Ok(true),
            Availability::End => return Ok(false),
            Availability::EmptyBatch => {}
        }
    }
}

pub(super) fn next(This(batch): This<Object<'_>>) -> Result<Value<'_>> {
    if wait_for_item(&batch)? {
        take(This(batch))
    } else {
        Ok(Value::new_null(batch.ctx().clone()))
    }
}

fn try_next(This(batch): This<Object<'_>>) -> Result<Value<'_>> {
    start(This(batch.clone()))?;
    if read_step(&batch)? == Availability::Buffered {
        take(This(batch))
    } else {
        Ok(Value::new_null(batch.ctx().clone()))
    }
}

fn has_next(This(batch): This<Object<'_>>) -> Result<bool> {
    wait_for_item(&batch)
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
    ShellClass::BatchCursor.define(ctx, ctor)
}

#[cfg(test)]
mod tests {
    use crate::engine::{eval_user, Engine};

    #[test]
    fn closing_during_signal_lookup_keeps_the_cursor_killed() {
        let engine = Engine::new().unwrap();
        engine.expose_internals();
        engine.context().with(|ctx| {
            let batch: rquickjs::Object = ctx
                .eval(
                    r#"(() => {
                        const options = {};
                        const batch = new internals.BatchCursor(null, 'test', null, options);
                        Object.defineProperty(options, 'signal', { get() { batch.close(); } });
                        return batch;
                    })()"#,
                )
                .unwrap();
            let handle = crate::native::CursorId::unregistered();
            super::Lifecycle::Live(handle).set(&batch).unwrap();
            assert!(!super::fetch(rquickjs::function::This(batch.clone())).unwrap());
            assert!(super::Lifecycle::get(&batch).unwrap().killed());
        });
    }

    #[test]
    fn closing_during_reply_processing_discards_the_in_flight_batch() {
        let engine = Engine::new().unwrap();
        engine.expose_internals();
        engine.context().with(|ctx| {
            let batch: rquickjs::Object = ctx.eval("new internals.BatchCursor(null, 'test', null, {})").unwrap();
            let handle = crate::native::CursorId::unregistered();
            super::Lifecycle::Fetching(handle).set(&batch).unwrap();
            ctx.globals().set("batch", batch.clone()).unwrap();
            ctx.eval::<(), _>(
                r#"
                Long.prototype.isZero = function () { batch.close(); return false; };
                batch.accept({cursor: {id: Long(1), nextBatch: [{ _id: 1 }]}});
                "#,
            )
            .unwrap();
            assert!(super::Lifecycle::get(&batch).unwrap().killed());
            assert_eq!(super::buffered(rquickjs::function::This(batch)).unwrap(), 0);
        });
    }

    #[test]
    fn change_stream_tokens_advance_with_consumed_events() {
        let engine = Engine::new().unwrap();
        engine.expose_internals();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r#"
                const batch = new internals.BatchCursor(null, 'test', null, {trackResumeToken: true});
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
