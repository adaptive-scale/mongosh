//! Cursor state, iteration, and sort option normalization.

use rquickjs::{
    function::{FuncArg, IntoJsFunc, Rest, This},
    object::Property,
    Array, Atom, Coerced, Constructor, Ctx, Error, Function, Object, Result, Symbol, Value,
};

use crate::js::{argument, call, callback_value, object, truthy};
use crate::{engine::msh, errors, help};

mod aggregation;
mod batch;
mod change_stream;
mod find;
mod iterator;

fn thrown(ctx: &Ctx<'_>, class: &str, message: impl Into<String>) -> Error {
    let message = message.into();
    if class == "MongoshInvalidInputError" {
        errors::invalid(ctx, message)
    } else {
        errors::raise(ctx, class, (message,))
    }
}

fn error_code(ctx: &Ctx<'_>, class: &str, message: &str, code: &str) -> Error {
    errors::raise(ctx, class, (message, code))
}

fn set_defined<'js>(object: &Object<'js>, key: &str, value: Value<'js>) -> Result<()> {
    if !value.is_undefined() {
        object.set(key, value)?;
    }
    Ok(())
}

fn build_batch_command(FuncArg(builder): FuncArg<Function<'_>>) -> Result<Value<'_>> {
    if let Some(command) = builder.get::<_, Option<Object>>("command")? {
        Ok(command.into_value())
    } else {
        let owner: Object = builder.get("owner")?;
        let command = call::<Object>(&owner, "_command", ())?;
        let database: Object = builder.get("database")?;
        let in_transaction = call(&database, "_inTransaction", ())?;
        if let Some(concern) = crate::mongo::default_read_concern(&owner.get("_mongo")?, &command, in_transaction)? {
            command.set("readConcern", concern)?;
        }
        Ok(command.into_value())
    }
}

fn open_batch<'js>(
    cursor: &Object<'js>,
    database: Object<'js>,
    options: Object<'js>,
    command: Option<Object<'js>>,
) -> Result<Object<'js>> {
    let ctx = cursor.ctx();
    let builder = Function::new(ctx.clone(), build_batch_command)?;
    builder.prop("owner", Property::from(cursor.clone()))?;
    let name: Value = database.get("_name")?;
    builder.prop("database", Property::from(database))?;
    builder.prop("command", Property::from(command))?;
    let ctor: Constructor = msh(ctx).get("BatchCursor")?;
    ctor.construct((cursor.get::<_, Value>("_mongo")?, name, builder, options))
}

fn subclass<'js>(ctx: &Ctx<'js>) -> Result<(Object<'js>, Object<'js>)> {
    let parent: Object = msh(ctx).get("AbstractCursor")?;
    let proto: Object = parent.get("prototype")?;
    Ok((parent, Object::new_proto(ctx.clone(), Some(&proto))?))
}

fn describe_cursor<'js, F, P>(
    parent: Object<'js>,
    proto: Object<'js>,
    name: &str,
    help: &str,
    length: usize,
    constructor: F,
    methods: Object<'js>,
) -> Result<()>
where
    F: IntoJsFunc<'js, P> + 'js,
{
    let ctx = parent.ctx();
    let ctor = crate::js::constructor(proto, name, length, constructor)?;
    ctor.set_prototype(Some(&parent))?;
    let internals = msh(ctx);
    let docs: Object = internals.get("docs")?;
    let spec = object!(ctx; "type" => name, "help" => help, "prefix" => name,
        "docs" => format!("{}/js-cursor", docs.get::<_, String>("manual")?), "methods" => methods);
    help::describe_class(ctx.clone(), ctor.clone().into_inner(), spec)?;
    internals.set(name, ctor)
}

fn json_string<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<String> {
    Ok(call::<Coerced<String>>(&ctx.globals().get("JSON")?, "stringify", (value,))?.0)
}

fn sort_order<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Value<'js>> {
    let text = value.get::<Coerced<String>>()?.0.to_lowercase();
    if let Some(object) = value.as_object().filter(|_| !value.is_function()) {
        if object.contains_key("$meta")? {
            return Ok(value);
        }
    }
    let order = match text.as_str() {
        "ascending" | "asc" | "1" => 1,
        "descending" | "desc" | "-1" => -1,
        _ => {
            return Err(thrown(
                ctx,
                "MongoInvalidArgumentError",
                format!("Invalid sort direction: {}", json_string(ctx, value)?),
            ))
        }
    };
    Ok(Value::new_int(ctx.clone(), order))
}

pub fn format_sort<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let sort = argument(&ctx, &args, 0);
    if sort.is_undefined() || sort.is_null() {
        return Ok(Value::new_undefined(ctx));
    }
    let out = Object::new(ctx.clone())?;
    if sort.is_string() {
        let direction = argument(&ctx, &args, 1);
        let direction = if direction.is_undefined() { Value::new_int(ctx.clone(), 1) } else { direction };
        let key = Atom::from_value(ctx.clone(), &sort)?;
        out.prop(key, Property::from(sort_order(&ctx, direction)?).writable().enumerable().configurable())?;
        return Ok(out.into_value());
    }
    let Some(object) = sort.as_object().filter(|_| !sort.is_function()) else {
        return Err(thrown(
            &ctx,
            "MongoInvalidArgumentError",
            format!("Invalid sort format: {} Sort must be a valid object", json_string(&ctx, sort)?),
        ));
    };
    if let Some(array) = sort.as_array() {
        if array.is_empty() {
            return Ok(Value::new_undefined(ctx));
        }
        let first: Value = array.get(0)?;
        if first.is_array() {
            for entry in array.iter::<Array>() {
                let entry = entry?;
                let key = entry.get::<Coerced<String>>(0)?.0;
                let direction = sort_order(&ctx, entry.get(1)?)?;
                out.set(key, direction)?;
            }
        } else {
            let second: Value = array.get(1)?;
            let shorthand = array.len() == 2
                && !second.is_object()
                && !second.is_null()
                && matches!(
                    second.get::<Coerced<String>>()?.0.to_lowercase().as_str(),
                    "1" | "-1" | "asc" | "desc" | "ascending" | "descending"
                );
            if shorthand {
                out.set(first.get::<Coerced<String>>()?.0, sort_order(&ctx, second)?)?;
            } else {
                for key in array.iter::<Coerced<String>>() {
                    out.set(key?.0, 1)?;
                }
            }
        }
    } else if object.is_instance_of(ctx.globals().get::<_, Object>("Map")?) {
        let entries: Value = call(object, "entries", ())?;
        let pairs: Array = call(&ctx.globals().get("Array")?, "from", (entries,))?;
        if pairs.is_empty() {
            return Ok(Value::new_undefined(ctx));
        }
        for pair in pairs.iter::<Array>() {
            let pair = pair?;
            out.set(pair.get::<Coerced<String>>(0)?.0, sort_order(&ctx, pair.get(1)?)?)?;
        }
    } else {
        let mut empty = true;
        for entry in object.props::<Atom, Value>() {
            let (key, direction) = entry?;
            out.set(key, sort_order(&ctx, direction)?)?;
            empty = false;
        }
        if empty {
            return Ok(Value::new_undefined(ctx));
        }
    }
    Ok(out.into_value())
}

fn assert_number(value: &Value<'_>, operation: &str) -> Result<()> {
    if value.is_number() {
        return Ok(());
    }
    Err(thrown(value.ctx(), "MongoInvalidArgumentError", format!("Operation \"{operation}\" requires an integer")))
}

fn server_container<'js>(value: Array<'js>) -> Result<Array<'js>> {
    crate::inspect::mark_server(value.into_value(), false)?.get()
}

fn iteration_result(ctx: Ctx<'_>) -> Result<Object<'_>> {
    Ok(object!(&ctx; "cursorHasMore" => true, "documents" => server_container(Array::new(ctx.clone())?)?))
}

fn new_abstract<'js>(ctx: Ctx<'js>, mongo: Value<'js>) -> Result<Object<'js>> {
    let null = Value::new_null(ctx.clone());
    Ok(object!(&ctx; "_mongo" => mongo, "_batch" => null.clone(), "_transform" => null.clone(),
        "_blockWarningsDisabled" => false, "_currentIterationResult" => null))
}

fn batch_cursor(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    if let Some(batch) = cursor.get::<_, Option<Object>>("_batch")? {
        return Ok(batch);
    }
    let batch: Object = call(&cursor, "_open", ())?;
    cursor.set("_batch", batch.clone())?;
    Ok(batch)
}

fn cursor_state(cursor: Object<'_>, name: &str) -> Result<bool> {
    if let Some(batch) = cursor.get::<_, Option<Object>>("_batch")? {
        Ok(batch.get::<_, Coerced<bool>>(name)?.0)
    } else {
        Ok(false)
    }
}

fn assert_not_started(This(cursor): This<Object<'_>>) -> Result<()> {
    if call::<bool>(&cursor, "_started", ())? {
        Err(thrown(cursor.ctx(), "MongoCursorInUseError", "Cursor is already initialized"))
    } else {
        Ok(())
    }
}

fn assert_not_killed(This(cursor): This<Object<'_>>) -> Result<()> {
    if call::<bool>(&cursor, "_killed", ())? {
        Err(thrown(cursor.ctx(), "MongoCursorExhaustedError", "Cursor is exhausted"))
    } else {
        Ok(())
    }
}

fn block_warning(ctx: &Ctx<'_>, what: &str) -> Result<()> {
    let warn: Function = msh(ctx).get("warnOnce")?;
    warn.call((format!(
        "Warning: {what} Use tryNext if you want to check if there are any documents without waiting, or cursor.disableBlockWarnings() if you want to disable this warning."
    ),))
}

fn warn_if_blocking(This(cursor): This<Object<'_>>) -> Result<()> {
    if call::<bool>(&cursor, "_tailable", ())? && !cursor.get::<_, Coerced<bool>>("_blockWarningsDisabled")?.0 {
        block_warning(cursor.ctx(), "If this is a tailable cursor with awaitData, and there are no documents in the batch, this method will will block.")?;
    }
    Ok(())
}

fn apply<'js>(This(cursor): This<Object<'js>>, doc: Value<'js>) -> Result<Value<'js>> {
    let ctx = cursor.ctx().clone();
    if let Some(transform) = cursor.get::<_, Option<Function>>("_transform")? {
        let transformed = callback_value(transform.call((This(cursor), doc))?)?;
        if let Some(promise) = transformed.as_promise() {
            crate::engine::settle(&ctx, promise).map_err(|error| ctx.throw(error))
        } else {
            Ok(transformed)
        }
    } else {
        Ok(doc)
    }
}

fn page(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = cursor.ctx();
    let internals = msh(ctx);
    let constructor: Constructor = internals.get("CursorIterationResult")?;
    let output: Object = constructor.construct(())?;
    cursor.set("_currentIterationResult", output.clone())?;
    let size: Coerced<f64> = internals.get::<_, Function>("displayBatchSize")?.call(())?;
    let docs: Array = output.get("documents")?;
    if !call::<bool>(&cursor, "_killed", ())? {
        let mut index = 0;
        while (index as f64) < size.0 {
            let doc: Value = call(&cursor, "tryNext", ())?;
            if doc.is_null() {
                output.set("cursorHasMore", false)?;
                break;
            }
            docs.set(index, doc)?;
            index += 1;
        }
    }
    let exhausted: bool = call(&cursor, "isExhausted", ())?;
    output.set("cursorHasMore", !exhausted)?;
    Ok(output)
}

fn format_nested(This(cursor): This<Object<'_>>) -> Result<String> {
    let symbols: Object = msh(cursor.ctx()).get("symbols")?;
    let kind = cursor.get::<_, Coerced<String>>(symbols.get::<_, Symbol>("shellApiType")?)?.0;
    Ok(format!("[{kind}]"))
}

fn batch_size<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let size = argument(cursor.ctx(), &args, 0);
    assert_number(&size, "batchSize")?;
    call::<Value>(&cursor, "_setBatchSize", (size,))?;
    Ok(cursor)
}

fn close(This(cursor): This<Object<'_>>) -> Result<()> {
    call(&call(&cursor, "_cursor", ())?, "close", ())
}

fn for_each<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let value = argument(cursor.ctx(), &args, 0);
    let Some(callback) = value.into_function() else {
        return Err(thrown(
            cursor.ctx(),
            "MongoshInvalidInputError",
            "Missing required argument at position 0 (Cursor.forEach)",
        ));
    };
    iterate_callback(&cursor, &callback)
}

fn iterate_callback<'js>(cursor: &Object<'js>, callback: &Function<'js>) -> Result<Value<'js>> {
    let ctx = cursor.ctx();
    loop {
        let doc: Value = call(cursor, "tryNext", ())?;
        if doc.is_null() {
            if call::<bool>(cursor, "isExhausted", ())? || !call::<bool>(cursor, "_tailable", ())? {
                break;
            }
            continue;
        }
        let result = callback_value(callback.call((doc,))?)?;
        if result.as_bool() == Some(false) {
            break;
        }
        if let Some(promise) = result.into_promise() {
            let continuation = Function::new(ctx.clone(), resume_callback)?;
            continuation.prop("cursor", Property::from(cursor.clone()))?;
            continuation.prop("callback", Property::from(callback.clone()))?;
            return promise.then()?.call((This(promise), continuation));
        }
    }
    Ok(Value::new_undefined(ctx.clone()))
}

fn resume_callback<'js>(FuncArg(continuation): FuncArg<Function<'js>>, result: Value<'js>) -> Result<Value<'js>> {
    if result.as_bool() == Some(false) {
        Ok(Value::new_undefined(result.ctx().clone()))
    } else {
        iterate_callback(&continuation.get("cursor")?, &continuation.get("callback")?)
    }
}

fn has_next(This(cursor): This<Object<'_>>) -> Result<bool> {
    if call::<bool>(&cursor, "_killed", ())? {
        return Ok(false);
    }
    call::<()>(&cursor, "_warnIfBlocking", ())?;
    call(&call(&cursor, "_cursor", ())?, "hasNext", ())
}

fn is_closed(This(cursor): This<Object<'_>>) -> Result<bool> {
    if let Some(batch) = cursor.get::<_, Option<Object>>("_batch")? {
        Ok(batch.get::<_, Coerced<bool>>("closed")?.0 && call::<usize>(&batch, "buffered", ())? == 0)
    } else {
        Ok(false)
    }
}

fn is_exhausted(This(cursor): This<Object<'_>>) -> Result<bool> {
    Ok(call::<bool>(&cursor, "isClosed", ())? && call::<usize>(&cursor, "objsLeftInBatch", ())? == 0)
}

fn itcount(This(cursor): This<Object<'_>>) -> Result<usize> {
    let mut count = 0;
    while !call::<Value>(&cursor, "tryNext", ())?.is_null() {
        count += 1;
    }
    Ok(count)
}

fn chained_transform<'js>(FuncArg(chain): FuncArg<Function<'js>>, doc: Value<'js>) -> Result<Value<'js>> {
    let previous: Function = chain.get("previous")?;
    let next: Function = chain.get("next")?;
    let transformed: Value = previous.call((doc,))?;
    next.call((transformed,))
}

fn map<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = cursor.ctx();
    let Some(next) = argument(ctx, &args, 0).into_function() else {
        return Err(thrown(ctx, "MongoshInvalidInputError", "Missing required argument at position 0 (Cursor.map)"));
    };
    if let Some(previous) = cursor.get::<_, Option<Function>>("_transform")? {
        let chain = Function::new(ctx.clone(), chained_transform)?;
        chain.prop("previous", Property::from(previous))?;
        chain.prop("next", Property::from(next))?;
        cursor.set("_transform", chain)?;
    } else {
        cursor.set("_transform", next)?;
    }
    Ok(cursor)
}

fn max_time<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ms = argument(cursor.ctx(), &args, 0);
    if !ms.is_number() {
        return Err(thrown(cursor.ctx(), "MongoInvalidArgumentError", "Argument for maxTimeMS must be a number"));
    }
    call::<()>(&cursor, "_assertNotStarted", ())?;
    call::<Value>(&cursor, "_setMaxTimeMS", (ms,))?;
    Ok(cursor)
}

pub(crate) fn read_command_option(key: &str, value: &Value<'_>) -> bool {
    match key {
        "maxTimeMS" => value.is_number(),
        "collation" => value.is_object() && !value.is_function(),
        _ => true,
    }
}

fn next(This(cursor): This<Object<'_>>) -> Result<Value<'_>> {
    call::<()>(&cursor, "_assertNotKilled", ())?;
    call::<()>(&cursor, "_warnIfBlocking", ())?;
    let doc: Value = call(&call(&cursor, "_cursor", ())?, "next", ())?;
    if doc.is_null() {
        Ok(doc)
    } else {
        call(&cursor, "_apply", (doc,))
    }
}

fn try_next(This(cursor): This<Object<'_>>) -> Result<Value<'_>> {
    call::<()>(&cursor, "_assertNotKilled", ())?;
    let doc: Value = call(&call(&cursor, "_cursor", ())?, "tryNext", ())?;
    if doc.is_null() {
        Ok(doc)
    } else {
        call(&cursor, "_apply", (doc,))
    }
}

fn to_array(This(cursor): This<Object<'_>>) -> Result<Array<'_>> {
    let ctx = cursor.ctx();
    let out = Array::new(ctx.clone())?;
    if call::<bool>(&cursor, "_killed", ())? {
        if !cursor.get::<_, Value>("_transform")?.is_null() {
            // Mapped cursors use the shell iterator, which reads via tryNext.
            call::<()>(&cursor, "_assertNotKilled", ())?;
        }
    } else {
        let batch: Object = call(&cursor, "_cursor", ())?;
        loop {
            let doc: Value = call(&batch, "next", ())?;
            if doc.is_null() {
                break;
            }
            out.set(out.len(), call::<Value>(&cursor, "_apply", (doc,))?)?;
        }
    }
    server_container(out)
}

fn remaining(This(cursor): This<Object<'_>>) -> Result<usize> {
    if let Some(batch) = cursor.get::<_, Option<Object>>("_batch")? {
        call(&batch, "buffered", ())
    } else {
        Ok(0)
    }
}

fn register_abstract<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    let symbols: Object = internals.get("symbols")?;
    let proto = Object::new(ctx.clone())?;
    let display = Function::new(ctx.clone(), |This(cursor): This<Object<'js>>| call::<Value>(&cursor, "_it", ()))?;
    proto.prop(symbols.get::<_, Symbol>("asPrintable")?, Property::from(display).writable().configurable())?;
    proto.prop(
        symbols.get::<_, Symbol>("inspectCustom")?,
        Property::from(Function::new(ctx.clone(), format_nested)?).writable().configurable(),
    )?;

    crate::js::methods! { &proto;
        "_cursor"(0) => batch_cursor;
        "_started"(0) => |This(cursor)| cursor_state(cursor, "started");
        "_assertNotStarted"(0) => assert_not_started;
        "_killed"(0) => |This(cursor)| cursor_state(cursor, "killed");
        "_assertNotKilled"(0) => assert_not_killed;
        "_warnIfBlocking"(0) => warn_if_blocking;
        "_apply"(1) => apply;
        "_it"(0) => page;
        "batchSize"(1) => batch_size;
        "close"(0) => close;
        "forEach"(1) => for_each;
        "hasNext"(0) => has_next;
        "isClosed"(0) => is_closed;
        "isExhausted"(0) => is_exhausted;
        "itcount"(0) => itcount;
        "map"(1) => map;
        "maxTimeMS"(1) => max_time;
        "next"(0) => next;
        "tryNext"(0) => try_next;
        "toArray"(0) => to_array;
        "objsLeftInBatch"(0) => remaining;
        "pretty"(0) => |This(cursor): This<Object<'js>>| cursor;
        "disableBlockWarnings"(0) => |This(cursor): This<Object<'js>>| {
            cursor.set("_blockWarningsDisabled", true)?;
            Ok::<_, Error>(cursor)
        };
        "toJSON"(0) => |ctx: Ctx<'js>| -> Result<()> {
            Err(thrown(&ctx, "MongoshInvalidInputError", "Cannot serialize a cursor to JSON. Did you mean to call .toArray() first?"))
        };
        "_tailable"(0) => || false;
    }
    iterator::register(ctx, &proto)?;
    let ctor = Constructor::new_prototype(ctx, proto, new_abstract)?
        .into_inner()
        .with_name("AbstractCursor")?
        .with_length(1)?;
    internals.set("AbstractCursor", ctor)
}

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    let internals = msh(ctx);
    batch::register(ctx)?;
    let ctor = Constructor::new_prototype(ctx, Object::new(ctx.clone())?, iteration_result)?
        .into_inner()
        .with_name("CursorIterationResult")?;
    let desc = object!(ctx; "type" => "CursorIterationResult", "help" => "CursorIterationResult", "methods" => Object::new(ctx.clone())?);
    help::describe_class(ctx.clone(), ctor.clone().into_inner(), desc)?;
    internals.set("CursorIterationResult", ctor)?;
    internals.set("formatSort", Function::new(ctx.clone(), format_sort)?.with_length(2)?)?;
    register_abstract(ctx)?;
    find::register(ctx)?;
    aggregation::register(ctx)?;
    change_stream::register(ctx)
}
