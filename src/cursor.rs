//! Cursor state, iteration, and sort option normalization.

use batch::{open_batch, Batch};
use lifecycle::Lifecycle;
use rquickjs::{
    function::{FuncArg, Rest, This},
    object::Property,
    Array, Atom, CatchResultExt, Coerced, Ctx, Error, Exception, Function, Object, Result, Value,
};

use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    errors::{self, ErrorClass},
    js::{
        argument, array, assign, call, callback_value, define, hidden, json_string, object, set_defined, thrown_value,
        truthy, Builtin, ShellSymbol,
    },
};

mod aggregation;
mod batch;
mod change_stream;
mod documentation;
mod find;
mod iterator;
mod lifecycle;
mod request;

/// Parse array pipelines with options and the variadic stage form.
pub(crate) fn aggregation_arguments<'js>(ctx: &Ctx<'js>, args: Vec<Value<'js>>) -> Result<(Array<'js>, Object<'js>)> {
    if let Some(pipeline) = args.first().and_then(Value::as_array) {
        let input = argument(ctx, &args, 1);
        if input.as_object().is_none() && truthy(&input)? {
            let value = input.get::<Coerced<String>>()?.0;
            return Err(Exception::throw_type(
                ctx,
                &format!("Cannot use 'in' operator to search for 'background' in {value}"),
            ));
        }
        let options = assign(ctx, (Object::new(ctx.clone())?, input))?;
        return Ok((pipeline.clone(), options));
    }
    Ok((array(ctx, args)?, Object::new(ctx.clone())?))
}

pub(crate) fn finish_aggregation<'js>(cursor: Object<'js>, options: &Object<'js>) -> Result<Value<'js>> {
    // Any explain option counts here, even an undefined one.
    if options.contains_key("explain")? {
        return call(&cursor, "explain", (options.get::<_, Value>("explain")?,));
    }
    if call::<bool>(&cursor, "_hasWriteStage", ())? {
        call::<Value>(&cursor, "hasNext", ())?;
    }
    crate::active::set_cursor(&cursor);
    Ok(cursor.into_value())
}

pub(crate) use change_stream::{WatchArguments, WatchTarget};

fn cursor_class<'js>(ctx: &Ctx<'js>, class: ShellClass, title: &'static str) -> Result<ClassBuilder<'js>> {
    Ok(ClassBuilder::extending(ctx, class, ShellClass::AbstractCursor, title)?.manual("js-cursor"))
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
        _ => return Err(errors::argument(ctx, format!("Invalid sort direction: {}", json_string(ctx, value)?))),
    };
    Ok(Value::new_int(ctx.clone(), order))
}

pub(crate) fn format_sort<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    sort_document(argument(&ctx, &args, 0), args.get(1).cloned())
}

pub(crate) fn sort_document<'js>(sort: Value<'js>, direction: Option<Value<'js>>) -> Result<Value<'js>> {
    let ctx = sort.ctx().clone();
    if sort.is_undefined() || sort.is_null() {
        return Ok(Value::new_undefined(ctx));
    }
    let single = |key: &Value<'js>, direction: Value<'js>| -> Result<Vec<(Atom<'js>, Value<'js>)>> {
        Ok(vec![(Atom::from_value(ctx.clone(), key)?, direction)])
    };
    let ascending = || Value::new_int(ctx.clone(), 1);
    let fields = if sort.is_string() {
        single(&sort, direction.filter(|value| !value.is_undefined()).unwrap_or_else(ascending))?
    } else if let Some(array) = sort.as_array() {
        let first: Value = array.get(0)?;
        let second: Value = array.get(1)?;
        if first.is_array() {
            sort_pairs(array)?
        } else if array.len() == 2 && is_direction(&second)? {
            single(&first, second)?
        } else {
            array
                .iter::<Value>()
                .map(|key| Ok((Atom::from_value(ctx.clone(), &key?)?, ascending())))
                .collect::<Result<_>>()?
        }
    } else if let Some(object) = sort.as_object().filter(|_| !sort.is_function()) {
        if object.is_instance_of(Builtin::Map.get::<Object>(&ctx)?) {
            let entries: Value = call(object, "entries", ())?;
            sort_pairs(&call(&Builtin::Array.get(&ctx)?, "from", (entries,))?)?
        } else {
            object.props::<Atom, Value>().collect::<Result<_>>()?
        }
    } else {
        return Err(errors::argument(
            &ctx,
            format!("Invalid sort format: {} Sort must be a valid object", json_string(&ctx, sort)?),
        ));
    };
    if fields.is_empty() {
        return Ok(Value::new_undefined(ctx));
    }
    let out = Object::new(ctx.clone())?;
    for (key, direction) in fields {
        let order = sort_order(&ctx, direction)?;
        define(&out, key, order)?;
    }
    Ok(out.into_value())
}

/// The fields of a sort that is written as pairs of a name and a direction.
fn sort_pairs<'js>(pairs: &Array<'js>) -> Result<Vec<(Atom<'js>, Value<'js>)>> {
    let pair = |pair: Result<Array<'js>>| {
        let pair = pair?;
        Ok((Atom::from_value(pair.ctx().clone(), &pair.get(0)?)?, pair.get(1)?))
    };
    pairs.iter::<Array>().map(pair).collect()
}

/// Whether the second item of a list is the direction of the first one.
fn is_direction(value: &Value<'_>) -> Result<bool> {
    if value.is_object() || value.is_null() {
        return Ok(false);
    }
    let text = value.get::<Coerced<String>>()?.0.to_lowercase();
    Ok(matches!(text.as_str(), "1" | "-1" | "asc" | "desc" | "ascending" | "descending"))
}

fn assert_number(value: &Value<'_>, operation: &str) -> Result<()> {
    if value.is_number() {
        return Ok(());
    }
    Err(errors::argument(value.ctx(), format!("Operation \"{operation}\" requires an integer")))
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

/// The driver side of a cursor, once something has been read from it.
fn opened_batch<'js>(cursor: &Object<'js>) -> Result<Option<Batch<'js>>> {
    cursor.get("_batch")
}

fn batch_cursor(This(cursor): This<Object<'_>>) -> Result<Batch<'_>> {
    if let Some(batch) = opened_batch(&cursor)? {
        return Ok(batch);
    }
    let batch: Batch = call(&cursor, "_open", ())?;
    cursor.set("_batch", batch.clone())?;
    Ok(batch)
}

fn cursor_state(cursor: Object<'_>, flag: fn(Lifecycle) -> bool) -> Result<bool> {
    Ok(opened_batch(&cursor)?.is_some_and(|batch| flag(batch.borrow().state())))
}

fn assert_not_started(This(cursor): This<Object<'_>>) -> Result<()> {
    if call::<bool>(&cursor, "_started", ())? {
        Err(errors::thrown(cursor.ctx(), ErrorClass::MongoCursorInUseError, "Cursor is already initialized"))
    } else {
        Ok(())
    }
}

fn assert_not_killed(This(cursor): This<Object<'_>>) -> Result<()> {
    if call::<bool>(&cursor, "_killed", ())? {
        Err(errors::thrown(cursor.ctx(), ErrorClass::MongoCursorExhaustedError, "Cursor is exhausted"))
    } else {
        Ok(())
    }
}

fn block_warning(ctx: &Ctx<'_>, what: &str) {
    crate::warnings::once(ctx, format!(
        "Warning: {what} Use tryNext if you want to check if there are any documents without waiting, or cursor.disableBlockWarnings() if you want to disable this warning."
    ));
}

fn warn_if_blocking(This(cursor): This<Object<'_>>) -> Result<()> {
    if call::<bool>(&cursor, "_tailable", ())? && !cursor.get::<_, Coerced<bool>>("_blockWarningsDisabled")?.0 {
        block_warning(cursor.ctx(), "If this is a tailable cursor with awaitData, and there are no documents in the batch, this method will will block.");
    }
    Ok(())
}

fn apply<'js>(This(cursor): This<Object<'js>>, doc: Value<'js>) -> Result<Value<'js>> {
    let ctx = cursor.ctx().clone();
    let transform: Value = cursor.get("_transform")?;
    if transform.is_null() {
        Ok(doc)
    } else {
        let transform = transform
            .into_function()
            .ok_or_else(|| Exception::throw_type(&ctx, "this._transform is not a function"))?;
        let transformed = callback_value(transform.call((This(cursor), doc))?)?;
        if let Some(promise) = transformed.as_promise() {
            crate::scheduler::settle(&ctx, promise).map_err(|error| ctx.throw(error))
        } else {
            Ok(transformed)
        }
    }
}

fn new_page<'js>(cursor: &Object<'js>) -> Result<Object<'js>> {
    let output: Object = ShellClass::CursorIterationResult.construct(cursor.ctx(), ())?;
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
    let size: Coerced<f64> = crate::settings::display_batch_size(cursor.ctx().clone())?.get()?;
    let docs: Array = output.get("documents")?;
    if !call::<bool>(&cursor, "_killed", ())? && !append_page(&cursor, &docs, |index| Ok((index as f64) < size.0))? {
        output.set("cursorHasMore", false)?;
    }
    let exhausted: bool = call(&cursor, "isExhausted", ())?;
    output.set("cursorHasMore", !exhausted)?;
    Ok(output)
}

fn format_nested(This(cursor): This<Object<'_>>) -> Result<String> {
    let kind = cursor.get::<_, Coerced<String>>(ShellSymbol::ApiType.get(cursor.ctx()))?.0;
    Ok(format!("[{kind}]"))
}

fn batch_size<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let size = argument(cursor.ctx(), &args, 0);
    assert_number(&size, "batchSize")?;
    call::<Value>(&cursor, "_setBatchSize", (size,))?;
    Ok(cursor)
}

fn close(This(cursor): This<Object<'_>>) -> Result<()> {
    batch_cursor(This(cursor))?.borrow().close()
}

fn for_each<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = cursor.ctx();
    let callback = argument(ctx, &args, 0).into_function();
    let documents = iterator::make(ctx, cursor.clone(), true)?;
    let visit = |doc: Value<'js>| -> Result<bool> {
        let callback = callback.as_ref().ok_or_else(|| Exception::throw_type(ctx, "e is not a function"))?;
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
                let thrown = thrown_value(ctx, error);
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
    batch_cursor(This(cursor))?.borrow().has_next()
}

fn is_closed(This(cursor): This<Object<'_>>) -> Result<bool> {
    Ok(opened_batch(&cursor)?.is_some_and(|batch| batch.borrow().finished()))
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
    if previous.is_null() {
        cursor.set("_transform", next)?;
    } else {
        let chain = Function::new(ctx.clone(), chained_transform)?;
        chain.prop("previous", Property::from(previous))?;
        chain.prop("next", Property::from(next))?;
        cursor.set("_transform", chain)?;
    }
    Ok(cursor)
}

fn max_time<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ms = argument(cursor.ctx(), &args, 0);
    if !ms.is_number() {
        return Err(errors::argument(cursor.ctx(), "Argument for maxTimeMS must be a number"));
    }
    call::<()>(&cursor, "_assertNotStarted", ())?;
    call::<Value>(&cursor, "_setMaxTimeMS", (ms,))?;
    Ok(cursor)
}

fn initial_max_time(cursor: &Object<'_>, options: &Object<'_>) -> Result<()> {
    let time: Value = options.get("maxTimeMS")?;
    if time.is_number() {
        hidden(cursor, "_hasInitialMaxTime", true)?;
    } else if let Some(time) = crate::settings::max_time(cursor.ctx())? {
        options.set("maxTimeMS", time)?;
        hidden(cursor, "_hasInitialMaxTime", true)?;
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
    if let ReadMode::Wait = mode {
        call::<()>(cursor, "_warnIfBlocking", ())?;
    }
    let batch = batch_cursor(This(cursor.clone()))?;
    let doc = match mode {
        ReadMode::Wait => batch.borrow().next()?,
        ReadMode::Poll => batch.borrow().try_next()?,
    };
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
        let batch = batch_cursor(This(cursor.clone()))?;
        loop {
            let doc = batch.borrow().next()?;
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
    Ok(opened_batch(&cursor)?.map_or(0, |batch| batch.borrow().buffered()))
}

fn register_abstract<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let proto = Object::new(ctx.clone())?;
    let display = Function::new(ctx.clone(), |This(cursor): This<Object<'js>>| {
        if let Some(page) = cursor.get::<_, Option<Object>>("_displayedPage")? {
            return Ok::<_, Error>(page);
        }
        let page: Object = call(&cursor, "_it", ())?;
        hidden(&cursor, "_displayedPage", page.clone())?;
        Ok(page)
    })?;
    proto.prop(ShellSymbol::Printable.get(ctx), Property::from(display).writable().configurable())?;
    proto.prop(
        ShellSymbol::Inspect.get(ctx),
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
            Err(errors::invalid(&ctx, "Cannot serialize a cursor to JSON. Did you mean to call .toArray() first?"))
        };
        "_tailable"(0) => || false;
    }
    iterator::register(ctx, &proto)?;
    let ctor = crate::js::constructor(proto, ShellClass::AbstractCursor.name(), 1, new_abstract)?;
    ShellClass::AbstractCursor.define(ctx, ctor)
}

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    iterator::register_completions(ctx)?;
    ClassBuilder::new(ctx, ShellClass::CursorIterationResult, "CursorIterationResult")?.finish(0, iteration_result)?;
    register_abstract(ctx)?;
    find::register(ctx)?;
    aggregation::register(ctx)?;
    change_stream::register(ctx)
}
