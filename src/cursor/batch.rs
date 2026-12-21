//! Buffer one driver batch at a time for shell cursor iteration.

use rquickjs::{
    function::{Rest, This},
    Array, CatchResultExt, Coerced, Constructor, Ctx, Object, Result, Value,
};

use super::{argument, call, truthy};
use crate::js::object;
use crate::{bson_bindings, engine::msh, native};

fn new_batch<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let options = argument(&ctx, &args, 3);
    let options = if truthy(&options)? { options } else { Object::new(ctx.clone())?.into_value() };
    Ok(object!(&ctx; "mongo" => argument(&ctx, &args, 0), "dbName" => argument(&ctx, &args, 1),
        "buildCommand" => argument(&ctx, &args, 2), "options" => options, "buffer" => Array::new(ctx.clone())?,
        "position" => 0, "handle" => Value::new_null(ctx.clone()), "id" => Value::new_null(ctx.clone()),
        "started" => false, "closed" => false, "killed" => false,
        "resumeToken" => Value::new_undefined(ctx.clone()), "postBatchResumeToken" => Value::new_undefined(ctx.clone())))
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
    batch.set("id", id.clone())?;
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
    let ctx = batch.ctx();
    batch.set("closed", true)?;
    if let Some(handle) = batch.get::<_, Option<native::CursorId>>("handle")? {
        native::cursor_close(handle);
        batch.set("handle", Value::new_null(ctx.clone()))?;
    }
    Ok(())
}

fn start(This(batch): This<Object<'_>>) -> Result<()> {
    let ctx = batch.ctx();
    check_signal(&batch)?;
    if batch.get::<_, Coerced<bool>>("started")?.0 {
        return Ok(());
    }
    let mongo: Object = batch.get("mongo")?;
    call::<()>(&mongo, "_assertOpen", ())?;
    batch.set("started", true)?;
    let command: Value = call(&batch, "buildCommand", ())?;
    let database: Value = batch.get("dbName")?;
    let database = database
        .as_string()
        .ok_or_else(|| rquickjs::Exception::throw_type(ctx, "database name must be a string"))?
        .to_string()?;
    let opened = native::cursor_open(ctx, mongo.get("_clientId")?, &database, &command, &batch.get("options")?)?;
    batch.set("handle", opened.handle)?;
    call(&batch, "accept", (opened.first_batch.unwrap_or_else(|| Value::new_null(ctx.clone())),))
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
    if batch.get::<_, Coerced<bool>>("closed")?.0 {
        return Ok(false);
    }
    if buffered(This(batch.clone()))? != 0 {
        return Ok(true);
    }
    let Some(handle) = batch.get::<_, Option<native::CursorId>>("handle")? else { return Ok(false) };
    let options: Object = batch.get("options")?;
    let reply = match native::cursor_more(ctx, handle, options.get("signal")?) {
        Ok(Some(reply)) => reply,
        result => {
            call::<()>(&batch, "finish", ())?;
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
    batch.set("started", true)?;
    // A final batch can still contain unread documents even though the
    // server cursor is gone. Only killing a live cursor blocks those reads.
    if !batch.get::<_, Coerced<bool>>("closed")?.0 && !zero_id(batch.ctx(), batch.get("id")?)? {
        batch.set("killed", true)?;
        batch.set("closed", true)?;
        if let Some(handle) = batch.get::<_, Option<native::CursorId>>("handle")? {
            batch.set("handle", Value::new_null(batch.ctx().clone()))?;
            native::cursor_kill(batch.ctx(), handle)?;
        }
    }
    call(&batch, "finish", ())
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
