//! Buffer one driver batch at a time for shell cursor iteration.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Function, Object, Result, Value,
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
        "started" => false, "closed" => false, "killed" => false, "resumeToken" => Value::new_undefined(ctx.clone())))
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
    if position + 1 == buffer.len() {
        batch.set("buffer", Array::new(ctx.clone())?)?;
        batch.set("position", 0)?;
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
    let mark: Function = msh(ctx).get("fromServer")?;
    let docs: Array = mark.call((docs,))?;
    if call::<usize>(&batch, "buffered", ())? != 0 {
        let buffer: Object = batch.get("buffer")?;
        let rest: Object = call(&buffer, "slice", (batch.get::<_, Value>("position")?,))?;
        let joined: Array = call(&rest, "concat", (docs,))?;
        batch.set("buffer", joined)?;
    } else {
        batch.set("buffer", docs)?;
    }
    batch.set("position", 0)?;
    let id: Value = cursor.get("id")?;
    batch.set("id", id.clone())?;
    let token: Value = cursor.get("postBatchResumeToken")?;
    if !token.is_undefined() {
        batch.set("resumeToken", token)?;
    }
    if zero_id(ctx, id)? {
        call::<()>(&batch, "finish", ())?;
    }
    Ok(())
}

fn finish(This(batch): This<Object<'_>>) -> Result<()> {
    let ctx = batch.ctx();
    batch.set("closed", true)?;
    let handle: Value = batch.get("handle")?;
    if !handle.is_null() {
        native::cursor_close(ctx.clone(), Rest(vec![handle]))?;
        batch.set("handle", Value::new_null(ctx.clone()))?;
    }
    Ok(())
}

fn start(This(batch): This<Object<'_>>) -> Result<()> {
    let ctx = batch.ctx();
    if batch.get::<_, Coerced<bool>>("started")?.0 {
        return Ok(());
    }
    let mongo: Object = batch.get("mongo")?;
    call::<()>(&mongo, "_assertOpen", ())?;
    batch.set("started", true)?;
    let command: Value = call(&batch, "buildCommand", ())?;
    let opened = native::cursor_open(
        ctx.clone(),
        Rest(vec![mongo.get("_clientId")?, batch.get("dbName")?, command, batch.get("options")?]),
    )?;
    let opened: Object = opened.get()?;
    batch.set("handle", opened.get::<_, Value>("handle")?)?;
    call(&batch, "accept", (opened.get::<_, Value>("reply")?,))
}

fn fetch(This(batch): This<Object<'_>>) -> Result<bool> {
    let ctx = batch.ctx();
    let handle: Value = batch.get("handle")?;
    if batch.get::<_, Coerced<bool>>("closed")?.0 || handle.is_null() {
        return Ok(false);
    }
    let reply = native::cursor_more(ctx.clone(), Rest(vec![handle]))?;
    if reply.is_null() {
        batch.set("handle", Value::new_null(ctx.clone()))?;
        batch.set("closed", true)?;
        return Ok(false);
    }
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
    batch.set("killed", true)?;
    call(&batch, "finish", ())
}

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    let prototype = Object::new(ctx.clone())?;
    macro_rules! def {
        ($($name:literal($length:literal) => $func:expr;)+) => {
            $(prototype.prop($name, Property::from(Function::new(ctx.clone(), $func)?.with_name($name)?.with_length($length)?)
                .writable().configurable())?;)+
        };
    }
    def! {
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
