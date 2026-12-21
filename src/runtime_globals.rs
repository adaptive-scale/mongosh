//! Runtime globals shared by scripts and the REPL.

use rquickjs::{
    function::{Opt, Rest},
    Ctx, Exception, Function, Object, Result, Value,
};

use crate::engine::msh;

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    let process = Object::new(ctx.clone())?;
    crate::js::method(&process, "exit", 1, |ctx: Ctx<'_>, Opt(code): Opt<Value<'_>>| -> Result<()> {
        let code = match code.filter(|code| !code.is_undefined() && !code.is_null()) {
            None => 0,
            Some(code) if code.is_number() || code.is_string() => {
                let rquickjs::Coerced(code) = code.get::<rquickjs::Coerced<f64>>()?;
                if !code.is_finite() || code.fract() != 0.0 {
                    return Err(Exception::throw_range(&ctx, "The argument 'code' must be an integer"));
                }
                (code % 256.0) as i32
            }
            Some(_) => return Err(Exception::throw_type(&ctx, "The \"code\" argument must be of type number")),
        };
        crate::native::exit_process(code);
    })?;
    let queue = rquickjs::Array::new(ctx.clone())?;
    msh(ctx).set("nextTicks", queue.clone())?;
    crate::js::method(&process, "nextTick", 1, queue_next_tick)?;
    ctx.globals().set("process", process)?;
    ctx.eval::<(), _>(include_str!("runtime_globals.js"))
}

fn queue_next_tick<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    if !args.first().is_some_and(Value::is_function) {
        return Err(Exception::throw_type(&ctx, "The \"callback\" argument must be of type function"));
    }
    let queue: rquickjs::Array = msh(&ctx).get("nextTicks")?;
    let entry = rquickjs::Array::new(ctx)?;
    for (index, arg) in args.into_iter().enumerate() {
        entry.set(index, arg)?;
    }
    queue.set(queue.len(), entry)
}

pub(crate) fn has_next_ticks(ctx: &Ctx<'_>) -> Result<bool> {
    Ok(!msh(ctx).get::<_, rquickjs::Array>("nextTicks")?.is_empty())
}

pub(crate) fn run_next_ticks(ctx: &Ctx<'_>) -> Result<bool> {
    let mut ran = false;
    while has_next_ticks(ctx)? {
        let internals = msh(ctx);
        let queue: rquickjs::Array = internals.get("nextTicks")?;
        internals.set("nextTicks", rquickjs::Array::new(ctx.clone())?)?;
        for entry in queue.iter::<rquickjs::Array>() {
            let entry = entry?;
            let callback: Function = entry.get(0)?;
            let mut args = rquickjs::function::Args::new(ctx.clone(), entry.len() - 1);
            for index in 1..entry.len() {
                args.push_arg(entry.get::<Value>(index)?)?;
            }
            callback.call_arg::<()>(args)?;
        }
        ran = true;
    }
    Ok(ran)
}
