//! Cursor state, iteration, and sort option normalization.

use rquickjs::{
    function::{FuncArg, IntoJsFunc, Rest, This},
    object::Property,
    Array, Atom, CatchResultExt, Coerced, Constructor, Ctx, Error, Exception, Function, Object, Result, Value,
};

use crate::js::{argument, call, callback_value, object, set_defined, truthy};
use crate::{engine::msh, errors, help};

mod aggregation;
mod batch;
mod change_stream;
mod documentation;
mod find;
mod iterator;
mod lifecycle;
mod request;

use batch::new as open_batch;
use lifecycle::Lifecycle;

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

/// Parse array pipelines with options and the variadic stage form.
pub(crate) fn aggregation_arguments<'js>(ctx: &Ctx<'js>, args: Vec<Value<'js>>) -> Result<(Array<'js>, Object<'js>)> {
    if let Some(pipeline) = args.first().and_then(Value::as_array) {
        let input = argument(ctx, &args, 1);
        if input.as_object().is_none() && truthy(&input)? {
            let value = input.get::<Coerced<String>>()?.0;
            return Err(rquickjs::Exception::throw_type(
                ctx,
                &format!("Cannot use 'in' operator to search for 'background' in {value}"),
            ));
        }
        let options = crate::js::assign(ctx, (Object::new(ctx.clone())?, input))?;
        return Ok((pipeline.clone(), options));
    }
    let pipeline = Array::new(ctx.clone())?;
    for (index, stage) in args.into_iter().enumerate() {
        pipeline.set(index, stage)?;
    }
    Ok((pipeline, Object::new(ctx.clone())?))
}

pub(crate) fn finish_aggregation<'js>(cursor: Object<'js>, options: &Object<'js>) -> Result<Value<'js>> {
    // Any explain option counts here, even an undefined one.
    if options.contains_key("explain")? {
        return call(&cursor, "explain", (options.get::<_, Value>("explain")?,));
    }
    if call::<bool>(&cursor, "_hasWriteStage", ())? {
        call::<Value>(&cursor, "hasNext", ())?;
    }
    msh(cursor.ctx()).set("currentCursor", cursor.clone())?;
    Ok(cursor.into_value())
}

pub(crate) use change_stream::{WatchArguments, WatchTarget};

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
    sort_document(argument(&ctx, &args, 0), args.get(1).cloned())
}

pub(crate) fn sort_document<'js>(sort: Value<'js>, direction: Option<Value<'js>>) -> Result<Value<'js>> {
    let ctx = sort.ctx().clone();
    if sort.is_undefined() || sort.is_null() {
        return Ok(Value::new_undefined(ctx));
    }
    let out = Object::new(ctx.clone())?;
    if sort.is_string() {
        let direction =
            direction.filter(|value| !value.is_undefined()).unwrap_or_else(|| Value::new_int(ctx.clone(), 1));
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

fn cursor_state(cursor: Object<'_>, flag: fn(Lifecycle) -> bool) -> Result<bool> {
    if let Some(batch) = cursor.get::<_, Option<Object>>("_batch")? {
        Ok(flag(Lifecycle::get(&batch)?))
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
    let transform: Value = cursor.get("_transform")?;
    if !transform.is_null() {
        let transform = transform
            .into_function()
            .ok_or_else(|| Exception::throw_type(&ctx, "this._transform is not a function"))?;
        let transformed = callback_value(transform.call((This(cursor), doc))?)?;
        if let Some(promise) = transformed.as_promise() {
            crate::scheduler::settle(&ctx, promise).map_err(|error| ctx.throw(error))
        } else {
            Ok(transformed)
        }
    } else {
        Ok(doc)
    }
}

fn new_page<'js>(cursor: &Object<'js>) -> Result<Object<'js>> {
    let output: Object = msh(cursor.ctx()).get::<_, Constructor>("CursorIterationResult")?.construct(())?;
    cursor.set("_currentIterationResult", output.clone())?;
    Ok(output)
}

fn append_page<'js>(
    cursor: &Object<'js>,
    docs: &Array<'js>,
    mut within_limit: impl FnMut(usize) -> Result<bool>,
) -> Result<bool> {
    let mut index = 0;
    while within_limit(index)? {
        let doc: Value = call(cursor, "tryNext", ())?;
        if doc.is_null() {
            return Ok(false);
        }
        docs.set(index, doc)?;
        index += 1;
    }
    Ok(true)
}

fn page(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let output = new_page(&cursor)?;
    let size: Coerced<f64> = msh(cursor.ctx()).get::<_, Function>("displayBatchSize")?.call(())?;
    let docs: Array = output.get("documents")?;
    if !call::<bool>(&cursor, "_killed", ())? && !append_page(&cursor, &docs, |index| Ok((index as f64) < size.0))? {
        output.set("cursorHasMore", false)?;
    }
    let exhausted: bool = call(&cursor, "isExhausted", ())?;
    output.set("cursorHasMore", !exhausted)?;
    Ok(output)
}

fn format_nested(This(cursor): This<Object<'_>>) -> Result<String> {
    let kind = cursor.get::<_, Coerced<String>>(crate::js::ShellSymbol::ApiType.get(cursor.ctx())?)?.0;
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
    let ctx = cursor.ctx();
    let callback = argument(ctx, &args, 0).into_function();
    let documents = iterator::make(ctx, cursor.clone(), true)?;
    let visit = |doc: Value<'js>| -> Result<bool> {
        let callback = callback.as_ref().ok_or_else(|| rquickjs::Exception::throw_type(ctx, "e is not a function"))?;
        let result = callback_value(callback.call((doc,))?)?;
        let result = match result.as_promise() {
            Some(promise) => crate::scheduler::settle::<Value>(ctx, promise).map_err(|error| ctx.throw(error))?,
            None => result,
        };
        Ok(result.as_bool() != Some(false))
    };
    while let Some(doc) = iterator::advance(&documents)? {
        match visit(doc) {
            Ok(true) => {}
            Ok(false) => {
                iterator::stop(&documents)?;
                break;
            }
            Err(error) => {
                // Closing must not replace the exception of the callback.
                let thrown = crate::engine::thrown_value(ctx, error);
                let _ = iterator::stop(&documents).catch(ctx);
                return Err(ctx.throw(thrown));
            }
        }
    }
    Ok(Value::new_undefined(ctx.clone()))
}

/// Return the next document for an iterator, or null at the end.
fn iterate(This(cursor): This<Object<'_>>, delegated: bool) -> Result<Value<'_>> {
    if delegated && call::<bool>(&cursor, "_killed", ())? {
        return Ok(Value::new_null(cursor.ctx().clone()));
    }
    loop {
        let doc: Value = call(&cursor, "tryNext", ())?;
        if !doc.is_null() || call::<bool>(&cursor, "isExhausted", ())? || !call::<bool>(&cursor, "_tailable", ())? {
            return Ok(doc);
        }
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
        Ok(Lifecycle::get(&batch)?.closed() && call::<usize>(&batch, "buffered", ())? == 0)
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
    let previous: Value = chain.get("previous")?;
    let next: Value = chain.get("next")?;
    let transformed = call_transform(&chain, previous, doc)?;
    call_transform(&chain, next, transformed)
}

fn call_transform<'js>(chain: &Function<'js>, callback: Value<'js>, doc: Value<'js>) -> Result<Value<'js>> {
    let callback =
        callback.into_function().ok_or_else(|| Exception::throw_type(chain.ctx(), "transform is not a function"))?;
    callback.call((doc,))
}

fn map<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = cursor.ctx();
    let next = argument(ctx, &args, 0);
    let previous: Value = cursor.get("_transform")?;
    if !previous.is_null() {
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

fn initial_max_time(cursor: &Object<'_>, options: &Object<'_>) -> Result<()> {
    let time: Value = options.get("maxTimeMS")?;
    if time.is_number() {
        crate::js::hidden(cursor, "_hasInitialMaxTime", true)?;
    } else if let Some(time) = crate::shell::config::max_time(cursor.ctx())? {
        options.set("maxTimeMS", time)?;
        crate::js::hidden(cursor, "_hasInitialMaxTime", true)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum ReadMode {
    Wait,
    Poll,
}

fn read_mapped<'js>(cursor: &Object<'js>, mode: ReadMode) -> Result<Value<'js>> {
    call::<()>(cursor, "_assertNotKilled", ())?;
    let method = match mode {
        ReadMode::Wait => {
            call::<()>(cursor, "_warnIfBlocking", ())?;
            "next"
        }
        ReadMode::Poll => "tryNext",
    };
    let doc: Value = call(&call(cursor, "_cursor", ())?, method, ())?;
    if doc.is_null() {
        assert_not_killed(This(cursor.clone()))?;
        Ok(doc)
    } else {
        call(cursor, "_apply", (doc,))
    }
}

fn next(This(cursor): This<Object<'_>>) -> Result<Value<'_>> {
    read_mapped(&cursor, ReadMode::Wait)
}

fn try_next(This(cursor): This<Object<'_>>) -> Result<Value<'_>> {
    read_mapped(&cursor, ReadMode::Poll)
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
            let doc = batch::next(This(batch.clone()))?;
            if doc.is_null() {
                if !cursor.get::<_, Value>("_transform")?.is_null() {
                    call::<()>(&cursor, "_assertNotKilled", ())?;
                }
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

    let proto = Object::new(ctx.clone())?;
    let display = Function::new(ctx.clone(), |This(cursor): This<Object<'js>>| {
        if let Some(page) = cursor.get::<_, Option<Object>>("_displayedPage")? {
            return Ok::<_, Error>(page);
        }
        let page: Object = call(&cursor, "_it", ())?;
        crate::js::hidden(&cursor, "_displayedPage", page.clone())?;
        Ok(page)
    })?;
    proto.prop(crate::js::ShellSymbol::Printable.get(ctx)?, Property::from(display).writable().configurable())?;
    proto.prop(
        crate::js::ShellSymbol::Inspect.get(ctx)?,
        Property::from(Function::new(ctx.clone(), format_nested)?).writable().configurable(),
    )?;

    crate::js::methods! { &proto;
        "_cursor"(0) => batch_cursor;
        "_started"(0) => |This(cursor)| cursor_state(cursor, Lifecycle::started);
        "_assertNotStarted"(0) => assert_not_started;
        "_killed"(0) => |This(cursor)| cursor_state(cursor, Lifecycle::killed);
        "_assertNotKilled"(0) => assert_not_killed;
        "_warnIfBlocking"(0) => warn_if_blocking;
        "_apply"(1) => apply;
        "_iterate"(1) => iterate;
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
