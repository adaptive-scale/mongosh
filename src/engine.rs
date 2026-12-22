//! The QuickJS runtime, Rust shell bindings, and evaluation of user scripts.

#[cfg(test)]
use crate::classes::ShellClass;
use rquickjs::{
    context::EvalOptions, qjs, CatchResultExt, Class, Context, Ctx, Exception, Object, Promise, Runtime, Value,
};
use source::SourceFrame;

use crate::{
    bson_bindings, cursor, database, ejson, errors, help, lexer, mongo, native, replica_set, scheduler, session,
    sharding, shell, shell_core, timers,
};

pub(crate) mod source;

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
                ("warnings", crate::warnings::register),
                ("classes", crate::classes::register),
                ("connection state", crate::active::register),
                ("settings", shell::config::register_state),
                ("locale formatting", crate::locale::register),
                ("value formatting", crate::inspect::register),
                ("BSON", bson_bindings::register),
                ("errors", errors::register),
                ("help", help::register),
                ("EJSON", ejson::register),
                ("sessions", session::register),
                ("Mongo", mongo::register),
                ("cursors", cursor::register),
                ("collections", crate::collection::register),
                ("Database", database::register),
                ("replica set helpers", replica_set::register),
                ("sharding helpers", sharding::register),
                ("shell commands", shell::register),
                ("job queue", scheduler::register),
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

    #[cfg(test)]
    pub(crate) fn collect_garbage(&self) {
        self._runtime.run_gc();
    }

    /// Give a test's scripts an `internals` global with the shell's own classes.
    #[cfg(test)]
    pub(crate) fn expose_internals(&self) {
        self.context
            .with(|ctx| {
                let internals = crate::js::object!(ctx; "bson" => bson_bindings::library(&ctx), "inspect" => crate::inspect::function(&ctx));
                for class in
                    [ShellClass::BatchCursor, ShellClass::Collection, ShellClass::ReplicaSet, ShellClass::Session]
                {
                    internals.set(class.name(), class.constructor(&ctx))?;
                }
                ctx.globals().set("internals", internals)
            })
            .unwrap();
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

impl<'a> Input<'a> {
    fn text_and_name(&self) -> (&'a str, &'a str) {
        match self {
            Self::Eval(source) => (source, "@(shell eval)"),
            Self::Repl(source, _) => (source, "REPL"),
            Self::File { source, filename } => (source, filename),
        }
    }

    fn is_file(&self) -> bool {
        matches!(self, Self::File { .. })
    }
}

pub(crate) fn evaluate<'js>(ctx: &Ctx<'js>, input: Input<'_>) -> Result<Value<'js>, Value<'js>> {
    let (text, filename) = input.text_and_name();
    let frame = SourceFrame::install(ctx, filename, text, input.is_file()).map_err(|error| thrown_value(ctx, error))?;
    let result = evaluate_source(ctx, input, &frame);
    if let Err(thrown) = &result {
        if let Some(error) = thrown.as_object() {
            source::record_error(ctx, error, frame);
        }
    }
    result
}

fn evaluate_source<'js>(
    ctx: &Ctx<'js>,
    input: Input<'_>,
    frame: &Class<'js, SourceFrame>,
) -> Result<Value<'js>, Value<'js>> {
    let (source, filename) = input.text_and_name();
    if !input.is_file() || shell::is_file_shell_command(source) {
        if let Some(value) = shell::run_direct_command(ctx, source).map_err(|error| thrown_value(ctx, error))? {
            if input.is_file() {
                shell::output::print_result(ctx, value.clone())?;
            }
            return Ok(value);
        }
    }

    let repl = matches!(input, Input::Repl(..));
    let scan = match input {
        Input::Repl(_, scan) => scan,
        _ => None,
    };
    let prepared = lexer::prepare(source, repl, scan).map_err(|message| {
        if let Ok(mut frame) = frame.try_borrow_mut() {
            frame.syntax_error = true;
        }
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
    let promise = eval_script(ctx, &prepared.code, filename).map_err(|error| {
        if let Ok(mut frame) = frame.try_borrow_mut() {
            frame.syntax_error = true;
        }
        thrown_value(ctx, error)
    })?;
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
