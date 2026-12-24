//! Evaluation of user scripts and shell input.

use rquickjs::{
    context::EvalOptions, qjs, CatchResultExt, Class, Ctx, Exception, Object, Promise, ThrowResultExt, Value,
};

use super::{
    commands::{is_file_shell_command, run_direct_command},
    output,
};
use crate::{
    js::thrown_value,
    lexer, scheduler,
    source::{self, SourceFrame},
};

fn eval_script<'js>(ctx: &Ctx<'js>, code: &str, filename: &str) -> rquickjs::Result<Promise<'js>> {
    if code.as_bytes().contains(&0) {
        // The high-level binding requires a CString. QuickJS accepts a byte
        // length and can lex literal NULs without rewriting the source.
        let filename = std::ffi::CString::new(filename)?;
        let mut bytes = code.as_bytes().to_vec();
        let len = bytes.len();
        bytes.push(0);
        let flags = qjs::JS_EVAL_TYPE_GLOBAL | qjs::JS_EVAL_FLAG_ASYNC | qjs::JS_EVAL_FLAG_BACKTRACE_BARRIER;
        // SAFETY: the buffers stay alive through evaluation. The source has a trailing
        // terminator and the returned value belongs to this context.
        let value = unsafe {
            let context = ctx.as_raw().as_ptr();
            let flags = flags.cast_signed();
            let result = qjs::JS_Eval(context, bytes.as_ptr().cast(), len as _, filename.as_ptr(), flags);
            Value::from_raw(ctx.clone(), result)
        };
        if value.is_exception() {
            return Err(rquickjs::Error::Exception);
        }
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
    if !input.is_file() || is_file_shell_command(source) {
        if let Some(value) = run_direct_command(ctx, source).map_err(|error| thrown_value(ctx, error))? {
            if input.is_file() {
                output::print_result(ctx, value.clone())?;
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

pub(crate) fn evaluate_file(ctx: &Ctx<'_>, code: &str, filename: &str) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    let previous_filename: Value = globals.get("__filename")?;
    let previous_dirname: Value = globals.get("__dirname")?;
    let previous_source = source::current(ctx);
    let dirname = match filename.rfind(['/', '\\']) {
        None => ".",
        Some(0) => "/",
        Some(slash) => &filename[..slash],
    };

    globals.set("__filename", filename)?;
    if let Err(error) = globals.set("__dirname", dirname).catch(ctx) {
        let _ = globals.set("__filename", previous_filename).catch(ctx);
        return Err(error.throw(ctx));
    }

    let result = evaluate(ctx, Input::File { source: code, filename });
    source::restore(ctx, previous_source);
    // Restore both bindings while keeping each exception alive independently.
    let restore_filename = globals.set("__filename", previous_filename).catch(ctx);
    let restore_dirname = globals.set("__dirname", previous_dirname).catch(ctx);
    match result {
        Ok(_) => restore_filename.and(restore_dirname).throw(ctx),
        Err(thrown) => Err(ctx.throw(thrown)),
    }
}

#[cfg(test)]
pub(crate) fn eval_user<'js>(ctx: &Ctx<'js>, source: &str, filename: &str) -> Result<Value<'js>, Value<'js>> {
    evaluate(ctx, Input::File { source, filename })
}

#[cfg(test)]
mod tests {
    use super::{eval_user, evaluate, evaluate_file, Input};
    use crate::engine::Engine;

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

    #[test]
    fn failing_to_set_directory_restores_parent_filename() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            ctx.eval::<(), _>(
                r#"
                globalThis.__filename = "parent.js";
                Object.defineProperty(globalThis, "__dirname", {
                    configurable: true,
                    set() { throw "setter failed"; }
                });
            "#,
            )
            .unwrap();
            assert!(evaluate_file(&ctx, "throw 'unexpected evaluation';", "nested/new.js").is_err());
            assert_eq!(ctx.catch().get::<String>().unwrap(), "setter failed");
            assert_eq!(ctx.globals().get::<_, String>("__filename").unwrap(), "parent.js");
        });
    }

    #[test]
    fn failed_restore_preserves_the_script_exception_and_restores_remaining_bindings() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            ctx.eval::<(), _>(
                r#"
                globalThis.directories = [];
                Object.defineProperty(globalThis, "__dirname", {
                    configurable: true,
                    get() { return "parent"; },
                    set(value) { directories.push(value); }
                });
            "#,
            )
            .unwrap();
            let script = r#"
                Object.defineProperty(globalThis, "__filename", {
                    set() { throw "restore failed"; }
                });
                throw "script failed";
            "#;
            assert!(evaluate_file(&ctx, script, "nested/new.js").is_err());
            assert_eq!(ctx.catch().get::<String>().unwrap(), "script failed");
            assert_eq!(ctx.eval::<String, _>("directories.join(',')").unwrap(), "nested,parent");
        });
    }

    #[test]
    fn completion_assimilates_thenables() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(&ctx, "({ then(resolve) { setImmediate(resolve, 42); } })", "<test>").unwrap();
            assert_eq!(result.as_int(), Some(42));
            let result = eval_user(&ctx, "({ get then() { throw 42; }, ordinary: true })", "<test>").unwrap();
            assert!(result.as_object().unwrap().get::<_, bool>("ordinary").unwrap());
        });
    }
}
