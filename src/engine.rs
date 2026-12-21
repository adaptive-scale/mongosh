//! The QuickJS runtime, Rust shell bindings, and evaluation of user scripts.

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    context::EvalOptions,
    qjs, CatchResultExt, Class, Constructor, Context, Ctx, Exception, JsLifetime, Object, Promise, Runtime, Value,
};

use crate::{
    bson_bindings, cursor, database, ejson, errors, help, lexer, mongo, native, replica_set, session, sharding, shell,
    shell_core, timers,
};

/// JS call depth is bounded by this much native stack. The engine runs on a
/// thread created with more room than this (see `main`).
pub const JS_STACK_SIZE: usize = 48 * 1024 * 1024;

pub struct Engine {
    // Field order matters: the context must be dropped before its runtime.
    context: Context,
    _runtime: Runtime,
}

#[derive(Default)]
struct PendingRejections<'js>(Vec<(Value<'js>, Value<'js>)>);

// Each promise and its reason belong to the owning JS context and are traced.
unsafe impl<'js> JsLifetime<'js> for PendingRejections<'js> {
    type Changed<'to> = PendingRejections<'to>;
}

impl<'js> Trace<'js> for PendingRejections<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        for (promise, reason) in &self.0 {
            promise.trace(tracer);
            reason.trace(tracer);
        }
    }
}

impl<'js> JsClass<'js> for PendingRejections<'js> {
    const NAME: &'static str = "PendingRejections";
    type Mutable = Writable;

    fn constructor(_: &Ctx<'js>) -> rquickjs::Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

fn track_rejection<'js>(ctx: Ctx<'js>, promise: Value<'js>, reason: Value<'js>, handled: bool) {
    let state = ctx
        .globals()
        .get::<_, Object>("__msh")
        .and_then(|internals| internals.get::<_, Option<Class<'js, PendingRejections<'js>>>>("scriptRejections"));
    if let Ok(Some(state)) = state {
        if let Ok(mut state) = state.try_borrow_mut() {
            if handled {
                state.0.retain(|(pending, _)| pending != &promise);
            } else {
                state.0.push((promise, reason));
            }
        }
    }
}

pub(crate) struct ScriptTaskError<'js> {
    pub thrown: Value<'js>,
    pub unhandled_rejection: bool,
}

pub(crate) fn begin_script(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    let state = Class::instance(ctx.clone(), PendingRejections::default())?;
    msh(ctx).set("scriptRejections", state)
}

pub(crate) fn finish_script<'js>(ctx: &Ctx<'js>) -> Result<(), ScriptTaskError<'js>> {
    let finish = || -> rquickjs::Result<Option<Value<'js>>> {
        let state: Class<'js, PendingRejections<'js>> = msh(ctx).get("scriptRejections")?;
        loop {
            while ctx.execute_pending_job() {}
            if let Some((_, reason)) = state.try_borrow()?.0.first() {
                return Ok(Some(reason.clone()));
            }
            if !timers::has_referenced(ctx)? {
                return Ok(None);
            }
            if let Some(delay) = timers::tick(ctx)? {
                if !delay.is_zero() {
                    native::sleep_for(ctx, delay)?;
                }
            }
        }
    };
    let result = finish().map_err(|error| thrown_value(ctx, error));
    msh(ctx)
        .remove("scriptRejections")
        .map_err(|error| ScriptTaskError { thrown: thrown_value(ctx, error), unhandled_rejection: false })?;
    match result {
        Ok(None) => Ok(()),
        Ok(Some(thrown)) => Err(ScriptTaskError { thrown, unhandled_rejection: true }),
        Err(thrown) => Err(ScriptTaskError { thrown, unhandled_rejection: false }),
    }
}

impl Engine {
    pub fn new() -> Result<Engine, String> {
        let runtime = Runtime::new().map_err(|e| e.to_string())?;
        runtime.set_max_stack_size(JS_STACK_SIZE);
        runtime.set_interrupt_handler(Some(Box::new(native::interrupt_requested)));
        runtime.set_host_promise_rejection_tracker(Some(Box::new(track_rejection)));
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;

        context.with(|ctx| -> Result<(), String> {
            // Bindings that depend on other classes or intrinsics are installed
            // after their dependencies.
            type Register = for<'js> fn(&Ctx<'js>) -> rquickjs::Result<()>;
            let bindings: &[(&str, Register)] = &[
                ("shell", shell_core::register),
                ("locale formatting", crate::locale::register),
                ("value formatting", crate::inspect::register),
                ("BSON", bson_bindings::register),
                ("EJSON", ejson::register),
                ("errors", errors::register),
                ("help", help::register),
                ("sessions", session::register),
                ("Mongo", mongo::register),
                ("cursors", cursor::register),
                ("collections", crate::collection::register),
                ("Database", database::register),
                ("replica set helpers", replica_set::register),
                ("sharding helpers", sharding::register),
                ("shell commands", shell::register),
                ("timers", timers::register),
                ("runtime globals", crate::runtime_globals::register),
            ];
            for (name, register) in bindings {
                register(&ctx).catch(&ctx).map_err(|e| format!("failed to initialize {name}: {e}"))?;
            }
            Ok(())
        })?;

        Ok(Engine { context, _runtime: runtime })
    }

    pub fn context(&self) -> &Context {
        &self.context
    }
}

/// Take the pending exception off the context as a JS value.
pub(crate) fn thrown_value<'js>(ctx: &Ctx<'js>, err: rquickjs::Error) -> Value<'js> {
    if err.is_exception() {
        return ctx.catch();
    }
    match Exception::from_message(ctx.clone(), &err.to_string()) {
        Ok(exception) => exception.into_object().into_value(),
        Err(_) => Value::new_undefined(ctx.clone()),
    }
}

pub fn msh<'js>(ctx: &Ctx<'js>) -> Object<'js> {
    ctx.globals().get("__msh").expect("shell internals are installed at startup")
}

fn eval_script<'js>(ctx: &Ctx<'js>, code: String, filename: &str) -> rquickjs::Result<Promise<'js>> {
    if code.as_bytes().contains(&0) {
        // The high-level binding requires a CString. QuickJS accepts a byte
        // length and can lex literal NULs without rewriting the source.
        let filename = std::ffi::CString::new(filename)?;
        let mut bytes = code.into_bytes();
        let len = bytes.len();
        bytes.push(0);
        let flags = qjs::JS_EVAL_TYPE_GLOBAL | qjs::JS_EVAL_FLAG_ASYNC | qjs::JS_EVAL_FLAG_BACKTRACE_BARRIER;
        // The buffers stay alive through evaluation. The source has a trailing
        // terminator and the returned value belongs to this context.
        let raw = unsafe {
            qjs::JS_Eval(ctx.as_raw().as_ptr(), bytes.as_ptr().cast(), len as _, filename.as_ptr(), flags as _)
        };
        if unsafe { qjs::JS_IsException(raw) } {
            return Err(rquickjs::Error::Exception);
        }
        let value = unsafe { Value::from_raw(ctx.clone(), raw) };
        return value.get();
    }

    let mut options = EvalOptions::default();
    options.global = true;
    options.strict = false;
    options.promise = true;
    options.backtrace_barrier = true;
    options.filename = Some(filename.to_string());
    ctx.eval_with_options(code, options)
}

/// Evaluate user code in the global scope and return its completion value.
///
/// The code runs as an async script so top-level `await` works; the job queue
/// and any pending timers are driven until the script settles. `Err` carries
/// the thrown value.
pub fn eval_user<'js>(ctx: &Ctx<'js>, source: &str, filename: &str) -> Result<Value<'js>, Value<'js>> {
    let diagnostic = lexer::duplicate_top_level_binding(source)
        .map(|(name, offset)| errors::format::duplicate_binding_message(source, &name, offset))
        .or_else(|| lexer::strict_syntax_diagnostic(source, filename == "REPL"))
        .or_else(|| lexer::shell_command_syntax_diagnostic(source));
    if let Some(message) = diagnostic {
        Exception::throw_syntax(ctx, "");
        let error = ctx.catch();
        if let Some(obj) = error.as_object() {
            obj.set("message", message).map_err(|err| thrown_value(ctx, err))?;
            obj.set("stack", "").map_err(|err| thrown_value(ctx, err))?;
        }
        return Err(error);
    }
    let promise = eval_script(ctx, lexer::rewrite_toplevel(source), filename).map_err(|e| thrown_value(ctx, e))?;
    let completion: Object = settle(ctx, &promise)?;
    let value: Value = completion.get("value").map_err(|e| thrown_value(ctx, e))?;

    // Like mongosh, a promise (or any thenable) that ends a line is awaited
    // and its result becomes the value of the line.
    let awaited = shell_core::thenable_to_promise(ctx, value.clone()).map_err(|e| thrown_value(ctx, e))?;
    match awaited.as_promise() {
        Some(pending) => settle(ctx, pending),
        None => Ok(value),
    }
}

/// Drive the job queue and pending timers until `promise` settles.
pub(crate) fn settle<'js, T: rquickjs::FromJs<'js>>(ctx: &Ctx<'js>, promise: &Promise<'js>) -> Result<T, Value<'js>> {
    loop {
        if let Some(result) = promise.result::<T>() {
            return result.map_err(|error| {
                let thrown = thrown_value(ctx, error);
                // Reading the result in Rust handles this rejection for the
                // caller. It never goes through Promise.prototype.then.
                track_rejection(ctx.clone(), promise.clone().into_value(), thrown.clone(), true);
                thrown
            });
        }
        if native::interrupt_requested() {
            let error = errors::interrupted(ctx.clone()).map_err(|e| thrown_value(ctx, e))?;
            return Err(error.into_value());
        }
        if ctx.execute_pending_job() {
            continue;
        }
        let Some(delay) = timers::tick(ctx).map_err(|e| thrown_value(ctx, e))? else {
            let message = "Promise never settled: no pending timers or operations remain";
            return Err(match Exception::from_message(ctx.clone(), message) {
                Ok(exception) => exception.into_object().into_value(),
                Err(_) => Value::new_undefined(ctx.clone()),
            });
        };
        if !delay.is_zero() {
            native::sleep_for(ctx, delay).map_err(|error| thrown_value(ctx, error))?;
        }
    }
}

/// Evaluate one piece of shell input: either a direct command such as
/// `use db` / `show dbs` / `it`, or JavaScript.
pub fn eval_input<'js>(ctx: &Ctx<'js>, source: &str, filename: &str) -> Result<Value<'js>, Value<'js>> {
    if let Some(value) = shell::run_direct_command(ctx, source).map_err(|e| thrown_value(ctx, e))? {
        return Ok(value);
    }
    eval_user(ctx, source, filename)
}

#[cfg(test)]
mod tests {
    use super::{eval_input, eval_user, Engine};

    #[test]
    fn strict_scripts_keep_strict_runtime_semantics() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let source = r#""use strict";
                let caught = false;
                try { strictUndeclared = 1; } catch (error) { caught = error.name === "ReferenceError"; }
                caught && (function () { return this; })() === undefined
            "#;
            assert_eq!(eval_input(&ctx, source, "@(shell eval)").unwrap().as_bool(), Some(true));
            assert_eq!(eval_input(&ctx, source, "REPL").unwrap().as_bool(), Some(true));
            assert_eq!(eval_user(&ctx, source, "strict.js").unwrap().as_bool(), Some(true));
        });
    }
}
