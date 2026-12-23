//! Runtime globals shared by scripts and the REPL.

use std::cell::Cell;

use rquickjs::{object::Accessor, Coerced, Ctx, Function, Object, Result, Value};

use crate::js::{install, js_state, number::to_i32, state, thrown_value};

struct ProcessState<'js> {
    exit_code: Cell<Option<f64>>,
    queue_microtask: Function<'js>,
}

js_state!(ProcessState);

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    let process = Object::new(ctx.clone())?;
    process.prop("exitCode", Accessor::from(get_exit_code).set(set_exit_code).enumerable().configurable())?;
    install(ctx, ProcessState { exit_code: Cell::default(), queue_microtask: ctx.globals().get("queueMicrotask")? })?;
    crate::js::method(&process, "nextTick", 1, crate::scheduler::next_tick)?;
    ctx.globals().set("process", process)?;
    crate::js::method(&ctx.globals(), "queueMicrotask", 1, queue_microtask)?;
    ctx.eval::<(), _>(include_str!("runtime_globals.js"))
}

/// `js/process.js` checks the value before it gets here.
fn set_exit_code(ctx: Ctx<'_>, code: Option<Coerced<f64>>) {
    state::<ProcessState>(&ctx).exit_code.set(code.map(|code| code.0));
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
            let thrown = thrown_value(&ctx, error);
            crate::scheduler::track_uncaught(&ctx, thrown);
        }
    };
    queue.call((Function::new(ctx, job)?,))
}
