//! Runtime globals shared by scripts and the REPL.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
};

use rquickjs::{
    function::{Opt, Rest},
    object::Accessor,
    Coerced, Constructor, Ctx, Exception, Function, Object, Result, Value,
};

use crate::js::{install, js_state, state, Builtin};

struct ProcessState<'js> {
    next_ticks: RefCell<VecDeque<(Function<'js>, Vec<Value<'js>>)>>,
    exit_code: Cell<Option<f64>>,
    queue_microtask: Function<'js>,
}

js_state!(ProcessState);

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    let process = Object::new(ctx.clone())?;
    process.prop("exitCode", Accessor::from(get_exit_code).set(set_exit_code).enumerable().configurable())?;
    crate::js::method(&process, "exit", 1, |ctx: Ctx<'_>, Opt(code): Opt<Value<'_>>| -> Result<()> {
        let code = match code.filter(|code| !code.is_undefined()) {
            None => exit_code(&ctx),
            Some(code) if code.is_null() => 0,
            Some(code) => (parse_exit_code(&ctx, &code)? % 256.0) as i32,
        };
        crate::native::exit_process(code);
    })?;
    install(
        ctx,
        ProcessState {
            next_ticks: RefCell::default(),
            exit_code: Cell::default(),
            queue_microtask: ctx.globals().get("queueMicrotask")?,
        },
    )?;
    crate::js::method(&process, "nextTick", 1, queue_next_tick)?;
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
    (state::<ProcessState>(ctx).exit_code.get().unwrap_or_default() % 256.0) as i32
}

fn queue_microtask<'js>(ctx: Ctx<'js>, value: Value<'js>) -> Result<()> {
    let queue = state::<ProcessState>(&ctx).queue_microtask.clone();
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
    let callback = callback(&ctx, crate::js::argument(&ctx, &args, 0))?;
    let args = args.into_iter().skip(1).collect();
    state::<ProcessState>(&ctx).next_ticks.borrow_mut().push_back((callback, args));
    Ok(())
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
        let inspect: Function = crate::inspect::function(ctx);
        let mut rendered: String = inspect.call((value,))?;
        if kind == "string" && rendered.chars().count() > 28 {
            let quote = rendered.chars().next().unwrap_or('\'');
            rendered = rendered.chars().take(26).collect();
            rendered.push_str("...");
            rendered.push(quote);
        }
        format!("type {kind} ({rendered})")
    };
    let ctor: Constructor = Builtin::TypeError.get(ctx)?;
    let error: Object =
        ctor.construct((format!("The \"callback\" argument must be of type function. Received {actual}"),))?;
    error.set("code", "ERR_INVALID_ARG_TYPE")?;
    Err(ctx.throw(error.into_value()))
}

pub(crate) fn has_next_ticks(ctx: &Ctx<'_>) -> bool {
    !state::<ProcessState>(ctx).next_ticks.borrow().is_empty()
}

pub(crate) fn run_next_ticks(ctx: &Ctx<'_>) -> Result<bool> {
    let mut ran = false;
    while has_next_ticks(ctx) {
        // An exception drops the other callbacks of the same round.
        let round = state::<ProcessState>(ctx).next_ticks.take();
        for (callback, args) in round {
            callback.call::<_, Value>((Rest(args),))?;
        }
        ran = true;
    }
    Ok(ran)
}
