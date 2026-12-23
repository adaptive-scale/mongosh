//! Runtime globals shared by scripts and the REPL.

use std::cell::Cell;

use rquickjs::{function::Opt, object::Accessor, Coerced, Ctx, Exception, Function, Object, Result, Value};

use crate::js::{install, js_state, number::to_i32, state};

struct ProcessState<'js> {
    exit_code: Cell<Option<f64>>,
    queue_microtask: Function<'js>,
}

js_state!(ProcessState);

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    let process = Object::new(ctx.clone())?;
    process.prop("exitCode", Accessor::from(get_exit_code).set(set_exit_code).enumerable().configurable())?;
    crate::js::method(&process, "exit", 1, |ctx: Ctx<'_>, Opt(code): Opt<Value<'_>>| -> Result<()> {
        let code = match code.filter(|code| !code.is_undefined()) {
            None => exit_code(&ctx),
            Some(code) if code.is_null() => 0,
            Some(code) => to_i32(parse_exit_code(&ctx, &code)? % 256.0),
        };
        crate::process::exit_process(code);
    })?;
    install(ctx, ProcessState { exit_code: Cell::default(), queue_microtask: ctx.globals().get("queueMicrotask")? })?;
    crate::js::method(&process, "nextTick", 1, crate::scheduler::next_tick)?;
    ctx.globals().set("process", process)?;
    crate::js::method(&ctx.globals(), "queueMicrotask", 1, queue_microtask)?;
    ctx.eval::<(), _>(include_str!("runtime_globals.js"))
}

fn parse_exit_code(ctx: &Ctx<'_>, code: &Value<'_>) -> Result<f64> {
    if !code.is_number() && !code.is_string() {
        return Err(Exception::throw_type(ctx, "The \"code\" argument must be of type number"));
    }
    let code = code.get::<Coerced<f64>>()?.0;
    if !code.is_finite() || code.fract() != 0.0 {
        return Err(Exception::throw_range(ctx, "The argument 'code' must be an integer"));
    }
    Ok(code)
}

fn set_exit_code<'js>(ctx: Ctx<'js>, value: Value<'js>) -> Result<()> {
    let code = if crate::js::nullish(&value) { None } else { Some(parse_exit_code(&ctx, &value)?) };
    state::<ProcessState>(&ctx).exit_code.set(code);
    Ok(())
}

fn get_exit_code(ctx: Ctx<'_>) -> Option<f64> {
    state::<ProcessState>(&ctx).exit_code.get()
}

pub(crate) fn exit_code(ctx: &Ctx<'_>) -> i32 {
    to_i32(state::<ProcessState>(ctx).exit_code.get().unwrap_or_default() % 256.0)
}

fn queue_microtask<'js>(ctx: Ctx<'js>, value: Value<'js>) -> Result<()> {
    let queue = state::<ProcessState>(&ctx).queue_microtask.clone();
    let callback = crate::scheduler::timers::callback(&ctx, value)?;
    // QuickJS drops an exception thrown by a job.
    let job = move |ctx: Ctx<'js>| {
        if let Err(error) = callback.call::<_, Value>(()) {
            let thrown = crate::js::thrown_value(&ctx, error);
            crate::scheduler::track_uncaught(&ctx, thrown);
        }
    };
    queue.call((Function::new(ctx, job)?,))
}
