//! Runtime globals shared by scripts and the REPL.

use rquickjs::{
    function::{Opt, Rest},
    object::Accessor,
    Coerced, Constructor, Ctx, Exception, Function, Object, Result, Value,
};

use crate::engine::msh;

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    let process = Object::new(ctx.clone())?;
    process.prop("exitCode", Accessor::from(get_exit_code).set(set_exit_code).enumerable().configurable())?;
    crate::js::method(&process, "exit", 1, |ctx: Ctx<'_>, Opt(code): Opt<Value<'_>>| -> Result<()> {
        let code = match code.filter(|code| !code.is_undefined()) {
            None => exit_code(&ctx)?,
            Some(code) if code.is_null() => 0,
            Some(code) => (parse_exit_code(&ctx, &code)? % 256.0) as i32,
        };
        crate::native::exit_process(code);
    })?;
    let queue = rquickjs::Array::new(ctx.clone())?;
    msh(ctx).set("nextTicks", queue.clone())?;
    crate::js::method(&process, "nextTick", 1, queue_next_tick)?;
    ctx.globals().set("process", process)?;
    let original: Function = ctx.globals().get("queueMicrotask")?;
    msh(ctx).prop("queueMicrotask", rquickjs::object::Property::from(original))?;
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
    let code = if value.is_null() || value.is_undefined() {
        Value::new_undefined(ctx.clone())
    } else {
        Value::new_float(ctx.clone(), parse_exit_code(&ctx, &value)?)
    };
    msh(&ctx).set("processExitCode", code)
}

fn get_exit_code(ctx: Ctx<'_>) -> Result<Value<'_>> {
    msh(&ctx).get("processExitCode")
}

pub(crate) fn exit_code(ctx: &Ctx<'_>) -> Result<i32> {
    let code: Option<f64> = msh(ctx).get("processExitCode")?;
    Ok((code.unwrap_or_default() % 256.0) as i32)
}

fn queue_microtask<'js>(ctx: Ctx<'js>, value: Value<'js>) -> Result<()> {
    let queue: Function = msh(&ctx).get("queueMicrotask")?;
    let callback = callback(&ctx, value)?;
    // QuickJS drops an exception thrown by a job.
    let job = move |ctx: Ctx<'js>| {
        if let Err(error) = callback.call::<_, Value>(()) {
            let thrown = crate::engine::thrown_value(&ctx, error);
            crate::scheduler::track_uncaught(&ctx, thrown);
        }
    };
    queue.call((Function::new(ctx, job)?,))
}

fn queue_next_tick<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    if !args.first().is_some_and(Value::is_function) {
        callback(&ctx, crate::js::argument(&ctx, &args, 0))?;
    }
    let queue: rquickjs::Array = msh(&ctx).get("nextTicks")?;
    let entry = rquickjs::Array::new(ctx)?;
    for (index, arg) in args.into_iter().enumerate() {
        entry.set(index, arg)?;
    }
    queue.set(queue.len(), entry)
}

pub(crate) fn callback<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Function<'js>> {
    if let Some(function) = value.as_function() {
        return Ok(function.clone());
    }

    let actual = if value.is_null() {
        "null".to_owned()
    } else if value.is_undefined() {
        "undefined".to_owned()
    } else if let Some(object) = value.as_object() {
        let ctor: Value = object.get("constructor")?;
        let name = ctor.as_object().map(|ctor| ctor.get::<_, Value>("name")).transpose()?;
        match name.and_then(Value::into_string) {
            Some(name) => format!("an instance of {}", name.to_string()?),
            None => "an object".to_owned(),
        }
    } else {
        let kind = crate::js::typeof_name(&value);
        let inspect: Function = msh(ctx).get("inspect")?;
        let mut rendered: String = inspect.call((value,))?;
        if kind == "string" && rendered.chars().count() > 28 {
            let quote = rendered.chars().next().unwrap_or('\'');
            rendered = rendered.chars().take(26).collect();
            rendered.push_str("...");
            rendered.push(quote);
        }
        format!("type {kind} ({rendered})")
    };
    let ctor: Constructor = ctx.globals().get("TypeError")?;
    let error: Object =
        ctor.construct((format!("The \"callback\" argument must be of type function. Received {actual}"),))?;
    error.set("code", "ERR_INVALID_ARG_TYPE")?;
    Err(ctx.throw(error.into_value()))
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
            crate::js::call_array(&callback, &entry, 1, None)?;
        }
        ran = true;
    }
    Ok(ran)
}
