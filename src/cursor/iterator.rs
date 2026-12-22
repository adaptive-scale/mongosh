//! JavaScript iterator and async iterator protocols for shell cursors.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Coerced, Ctx, Function, Object, Result, Symbol, Value,
};

use super::{argument, call};
use crate::{
    engine,
    js::{install, js_state, state, Builtin},
};

fn result<'js>(ctx: &Ctx<'js>, value: Value<'js>, done: bool) -> Result<Object<'js>> {
    let result = Object::new(ctx.clone())?;
    result.set("value", value)?;
    result.set("done", done)?;
    Ok(result)
}

/// Return the next document, or None once the iterator has finished.
pub(super) fn advance<'js>(iterator: &Object<'js>) -> Result<Option<Value<'js>>> {
    if iterator.get::<_, Coerced<bool>>("finished")?.0 {
        return Ok(None);
    }
    let cursor: Object = iterator.get("cursor")?;
    let delegated = match iterator.get::<_, Option<bool>>("delegated")? {
        Some(delegated) => delegated,
        None => {
            let delegated = cursor.get::<_, Value>("_transform")?.is_null();
            iterator.set("delegated", delegated)?;
            delegated
        }
    };
    let next = call::<Value>(&cursor, "_iterate", (delegated,)).map(|doc| (!doc.is_null()).then_some(doc));
    if !matches!(next, Ok(Some(_))) {
        iterator.set("finished", true)?;
    }
    next
}

/// Finish early. Without a transform, mongosh iterates the driver cursor
/// itself, which closes when its iterator stops.
pub(super) fn stop(iterator: &Object<'_>) -> Result<()> {
    let delegated = iterator.get::<_, Option<bool>>("delegated")? == Some(true);
    if delegated && !iterator.get::<_, Coerced<bool>>("finished")?.0 {
        let cursor: Object = iterator.get("cursor")?;
        let batch: Object = call(&cursor, "_cursor", ())?;
        if !super::Lifecycle::get(&batch)?.closed() {
            call::<()>(&batch, "close", ())?;
        }
    }
    iterator.set("finished", true)
}

fn next(This(iterator): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = iterator.ctx();
    match advance(&iterator)? {
        Some(doc) => result(ctx, doc, false),
        None => result(ctx, Value::new_undefined(ctx.clone()), true),
    }
}

fn return_<'js>(This(iterator): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = iterator.ctx();
    // mongosh's synchronous for-of adapter advances the underlying iterator
    // after the loop body, even when the body breaks.
    if iterator.get::<_, Option<bool>>("delegated")?.is_some() && iterator.get::<_, bool>("prefetchOnReturn")? {
        advance(&iterator)?;
    }
    stop(&iterator)?;
    result(ctx, argument(ctx, &args, 0), true)
}

fn throw<'js>(This(iterator): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    iterator.set("finished", true)?;
    Err(iterator.ctx().throw(argument(iterator.ctx(), &args, 0)))
}

/// Turns the value of a settled cursor promise into an iterator result.
struct AsyncCompletions<'js> {
    done: Function<'js>,
    value: Function<'js>,
}

js_state!(AsyncCompletions);

pub(super) fn register_completions<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let completion =
        |done| Function::new(ctx.clone(), move |ctx: Ctx<'js>, value: Value<'js>| result(&ctx, value, done));
    install(ctx, AsyncCompletions { done: completion(true)?, value: completion(false)? })
}

fn async_completion<'js>(ctx: &Ctx<'js>, done: bool) -> Function<'js> {
    let completions = state::<AsyncCompletions>(ctx);
    if done {
        completions.done.clone()
    } else {
        completions.value.clone()
    }
}

fn to_async<'js>(ctx: &Ctx<'js>, outcome: Result<Object<'js>>) -> Result<Value<'js>> {
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            let value = engine::thrown_value(ctx, error);
            let (promise, _, reject) = ctx.promise()?;
            reject.call::<_, ()>((value,))?;
            return Ok(promise.into_value());
        }
    };
    let value: Value = outcome.get("value")?;
    let done: bool = outcome.get("done")?;
    let promise: Object = Builtin::Promise.get(ctx)?;
    let resolved: Object = call(&promise, "resolve", (value,))?;
    call(&resolved, "then", (async_completion(ctx, done),))
}

pub(super) fn make<'js>(ctx: &Ctx<'js>, cursor: Object<'js>, asynchronous: bool) -> Result<Object<'js>> {
    let iterator = Object::new(ctx.clone())?;
    iterator.prop("cursor", Property::from(cursor))?;
    iterator.prop("finished", Property::from(false).writable())?;
    iterator.prop("delegated", Property::from(Value::new_undefined(ctx.clone())).writable())?;
    iterator.prop("prefetchOnReturn", Property::from(!asynchronous))?;
    macro_rules! def {
        ($name:literal, $func:expr) => {
            iterator.prop(
                $name,
                Property::from(Function::new(ctx.clone(), $func)?.with_name($name)?).writable().configurable(),
            )?;
        };
    }
    let symbol: Object = Builtin::Symbol.get(ctx)?;
    if asynchronous {
        def!("next", |This(iterator): This<Object<'js>>| to_async(iterator.ctx(), next(This(iterator.clone()))));
        def!("return", |This(iterator): This<Object<'js>>, args| to_async(
            iterator.ctx(),
            return_(This(iterator.clone()), args)
        ));
        def!("throw", |This(iterator): This<Object<'js>>, args| to_async(
            iterator.ctx(),
            throw(This(iterator.clone()), args)
        ));
        iterator.prop(
            symbol.get::<_, Symbol>("asyncIterator")?,
            Property::from(Function::new(ctx.clone(), |This(value): This<Object<'js>>| value)?)
                .writable()
                .configurable(),
        )?;
    } else {
        def!("next", next);
        def!("return", return_);
        def!("throw", throw);
        iterator.prop(
            symbol.get::<_, Symbol>("iterator")?,
            Property::from(Function::new(ctx.clone(), |This(value): This<Object<'js>>| value)?)
                .writable()
                .configurable(),
        )?;
    }
    let tag = if asynchronous { "AsyncGenerator" } else { "Generator" };
    iterator.prop(symbol.get::<_, Symbol>("toStringTag")?, Property::from(tag).configurable())?;
    Ok(iterator)
}

pub fn register<'js>(ctx: &Ctx<'js>, proto: &Object<'js>) -> Result<()> {
    let symbols: Object = Builtin::Symbol.get(ctx)?;
    for (name, asynchronous) in [("iterator", false), ("asyncIterator", true)] {
        let binding = Function::new(ctx.clone(), move |This(cursor): This<Object<'js>>| {
            make(cursor.ctx(), cursor.clone(), asynchronous)
        })?;
        proto.prop(symbols.get::<_, Symbol>(name)?, Property::from(binding).writable().configurable())?;
    }
    Ok(())
}
