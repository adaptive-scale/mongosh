//! The QuickJS runtime, Rust shell bindings, and evaluation of user scripts.

use rquickjs::{
    context::EvalOptions, qjs, CatchResultExt, Class, Context, Ctx, Exception, Object, Promise, Runtime, Value,
};

use crate::{
    bson_bindings, cursor, database, ejson, errors, help, lexer, mongo, native, replica_set, scheduler, session,
    sharding, shell, shell_core, timers,
};

mod source;
pub(crate) use source::SourceFrame;

// Leave space for the interpreter to unwind and for Rust bindings that
// re-enter JavaScript on the same thread.
const JS_STACK_SIZE: usize = if cfg!(test) { 512 * 1024 } else { 24 * 1024 * 1024 };

pub struct Engine {
    // Field order matters: the context must be dropped before its runtime.
    context: Context,
    _runtime: Runtime,
}

impl Engine {
    pub fn new() -> Result<Engine, String> {
        let runtime = Runtime::new().map_err(|e| e.to_string())?;
        runtime.set_interrupt_handler(Some(Box::new(native::interrupt_requested)));
        runtime.set_host_promise_rejection_tracker(Some(Box::new(scheduler::track_rejection)));
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;

        context.with(|ctx| -> Result<(), String> {
            // rquickjs disables its stack check for limits above 16 MiB. The
            // shell owns this thread's 64 MiB stack, so it can safely give
            // QuickJS enough room to parse deeply nested JSON as well.
            unsafe {
                qjs::JS_SetMaxStackSize(qjs::JS_GetRuntime(ctx.as_raw().as_ptr()), JS_STACK_SIZE as _);
            }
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

fn eval_script<'js>(ctx: &Ctx<'js>, code: &str, filename: &str) -> rquickjs::Result<Promise<'js>> {
    if code.as_bytes().contains(&0) {
        // The high-level binding requires a CString. QuickJS accepts a byte
        // length and can lex literal NULs without rewriting the source.
        let filename = std::ffi::CString::new(filename)?;
        let mut bytes = code.as_bytes().to_vec();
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

pub(crate) enum Input<'a> {
    Eval(&'a str),
    Repl(&'a str, Option<lexer::Scan>),
    File { source: &'a str, filename: &'a str },
}

pub(crate) fn evaluate<'js>(ctx: &Ctx<'js>, input: Input<'_>) -> Result<Value<'js>, Value<'js>> {
    let file = matches!(input, Input::File { .. });
    let (source, filename, direct_commands, repl, scan) = match input {
        Input::Eval(source) => (source, "@(shell eval)", true, false, None),
        Input::Repl(source, scan) => (source, "REPL", true, true, scan),
        Input::File { source, filename } => (source, filename, false, false, None),
    };
    let internals = msh(ctx);
    let frame =
        Class::instance(ctx.clone(), SourceFrame::new(filename, source)).map_err(|error| thrown_value(ctx, error))?;
    internals.set("lastSource", frame.clone()).map_err(|error| thrown_value(ctx, error))?;
    if file {
        internals
            .get::<_, rquickjs::Function>("rememberFileSource")
            .and_then(|remember| remember.call::<_, ()>((filename, frame.clone())))
            .map_err(|error| thrown_value(ctx, error))?;
    }
    let result = evaluate_source(ctx, source, filename, direct_commands, repl, scan, &frame);
    if let Err(thrown) = &result {
        if let Some(error) = thrown.as_object() {
            if let Err(rquickjs::Error::Exception) = msh(ctx)
                .get::<_, rquickjs::Function>("rememberErrorSource")
                .and_then(|remember| remember.call::<_, ()>((error.clone(), frame)))
            {
                let _ = ctx.catch();
            }
        }
    }
    result
}

fn evaluate_source<'js>(
    ctx: &Ctx<'js>,
    source: &str,
    filename: &str,
    direct_commands: bool,
    repl: bool,
    scan: Option<lexer::Scan>,
    frame: &Class<'js, SourceFrame>,
) -> Result<Value<'js>, Value<'js>> {
    if direct_commands {
        if let Some(value) = shell::run_direct_command(ctx, source).map_err(|error| thrown_value(ctx, error))? {
            return Ok(value);
        }
    }

    let prepared = lexer::prepare(source, repl, scan).map_err(|message| {
        Exception::throw_syntax(ctx, "");
        let error = ctx.catch();
        if let Some(object) = error.as_object() {
            if let Err(error) = object.set("message", message).and_then(|()| object.set("stack", "")) {
                return thrown_value(ctx, error);
            }
        }
        error
    })?;
    frame.try_borrow_mut().map_err(|error| thrown_value(ctx, error))?.map = prepared.map;
    let promise = eval_script(ctx, &prepared.code, filename).map_err(|error| thrown_value(ctx, error))?;
    let completion: Object = scheduler::settle(ctx, &promise)?;
    let value: Value = completion.get("value").map_err(|error| thrown_value(ctx, error))?;

    // A promise or thenable at the end of the input supplies its result.
    let awaited = crate::js::completion_value(value.clone()).map_err(|e| thrown_value(ctx, e))?;
    match awaited.as_promise() {
        Some(pending) => scheduler::settle(ctx, pending),
        None => Ok(value),
    }
}

#[cfg(test)]
pub(crate) fn eval_user<'js>(ctx: &Ctx<'js>, source: &str, filename: &str) -> Result<Value<'js>, Value<'js>> {
    evaluate(ctx, Input::File { source, filename })
}

#[cfg(test)]
mod tests {
    use super::{eval_user, evaluate, Engine, Input};

    #[test]
    fn strict_scripts_keep_strict_runtime_semantics() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let source = r#""use strict";
                let caught = false;
                try { strictUndeclared = 1; } catch (error) { caught = error.name === "ReferenceError"; }
                caught && (function () { return this; })() === undefined
            "#;
            assert_eq!(evaluate(&ctx, Input::Eval(source)).unwrap().as_bool(), Some(true));
            assert_eq!(evaluate(&ctx, Input::Repl(source, None)).unwrap().as_bool(), Some(true));
            assert_eq!(eval_user(&ctx, source, "strict.js").unwrap().as_bool(), Some(true));
        });
    }
}
