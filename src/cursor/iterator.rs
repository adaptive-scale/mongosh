//! JavaScript iterator and async iterator protocols for shell cursors.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Coerced, Ctx, Function, Object, Result, Symbol, Value,
};

use super::{argument, call};
use crate::engine;

fn result<'js>(ctx: &Ctx<'js>, value: Value<'js>, done: bool) -> Result<Object<'js>> {
    let result = Object::new(ctx.clone())?;
    result.set("value", value)?;
    result.set("done", done)?;
    Ok(result)
}

fn next(This(iterator): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = iterator.ctx();
    if iterator.get::<_, Coerced<bool>>("finished")?.0 {
        return result(ctx, Value::new_undefined(ctx.clone()), true);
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
    if delegated && call::<bool>(&cursor, "_killed", ())? {
        iterator.set("finished", true)?;
        return result(ctx, Value::new_undefined(ctx.clone()), true);
    }
    let next = (|| loop {
        let doc: Value = call(&cursor, "tryNext", ())?;
        if !doc.is_null() {
            return result(ctx, doc, false);
        }
        if call::<bool>(&cursor, "isExhausted", ())? || !call::<bool>(&cursor, "_tailable", ())? {
            iterator.set("finished", true)?;
            return result(ctx, Value::new_undefined(ctx.clone()), true);
        }
    })();
    if next.is_err() {
        iterator.set("finished", true)?;
    }
    next
}

fn return_<'js>(This(iterator): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = iterator.ctx();
    if !iterator.get::<_, Coerced<bool>>("finished")?.0 {
        if let Some(delegated) = iterator.get::<_, Option<bool>>("delegated")? {
            // mongosh's synchronous for-of adapter advances the underlying
            // iterator after the loop body, even when the body breaks.
            if iterator.get::<_, bool>("prefetchOnReturn")? {
                next(This(iterator.clone()))?;
            }
            if delegated {
                let cursor: Object = iterator.get("cursor")?;
                let batch: Object = call(&cursor, "_cursor", ())?;
                if !super::Lifecycle::get(&batch)?.closed() {
                    call::<()>(&batch, "close", ())?;
                }
            }
        }
    }
    iterator.set("finished", true)?;
    result(ctx, argument(ctx, &args, 0), true)
}

fn throw<'js>(This(iterator): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    iterator.set("finished", true)?;
    Err(iterator.ctx().throw(argument(iterator.ctx(), &args, 0)))
}

fn async_completion<'js>(ctx: &Ctx<'js>, done: bool) -> Result<Function<'js>> {
    let internals = engine::msh(ctx);
    let key = if done { "asyncCursorDone" } else { "asyncCursorYield" };
    if let Some(function) = internals.get::<_, Option<Function>>(key)? {
        return Ok(function);
    }
    let function = Function::new(ctx.clone(), move |ctx: Ctx<'js>, value: Value<'js>| result(&ctx, value, done))?;
    internals.prop(key, Property::from(function.clone()))?;
    Ok(function)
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
    let promise: Object = ctx.globals().get("Promise")?;
    let resolved: Object = call(&promise, "resolve", (value,))?;
    call(&resolved, "then", (async_completion(ctx, done)?,))
}

fn make<'js>(ctx: &Ctx<'js>, cursor: Object<'js>, asynchronous: bool) -> Result<Object<'js>> {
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
    let symbol: Object = ctx.globals().get("Symbol")?;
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
    let symbols: Object = ctx.globals().get("Symbol")?;
    for (name, asynchronous) in [("iterator", false), ("asyncIterator", true)] {
        let binding = Function::new(ctx.clone(), move |This(cursor): This<Object<'js>>| {
            make(cursor.ctx(), cursor.clone(), asynchronous)
        })?;
        proto.prop(symbols.get::<_, Symbol>(name)?, Property::from(binding).writable().configurable())?;
    }
    Ok(())
}
