//! Timers for QuickJS scripts waiting on the shell's job queue.

use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    function::{Args, Rest},
    object::Property,
    Array, Class, Coerced, Constructor, Ctx, Exception, Function, JsLifetime, Object, Result, Value,
};

struct Timer<'js> {
    at: f64,
    every: f64,
    callback: Function<'js>,
    arguments: Array<'js>,
    receiver: Object<'js>,
}

#[derive(Default)]
struct Timers<'js> {
    next_id: u64,
    pending: BTreeMap<u64, Timer<'js>>,
}

// Each JS reference is traced, and the queue stays within the owning context.
unsafe impl<'js> JsLifetime<'js> for Timers<'js> {
    type Changed<'to> = Timers<'to>;
}

impl<'js> Trace<'js> for Timers<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        for timer in self.pending.values() {
            timer.callback.trace(tracer);
            timer.arguments.trace(tracer);
            timer.receiver.trace(tracer);
        }
    }
}

impl<'js> JsClass<'js> for Timers<'js> {
    const NAME: &'static str = "ShellTimers";
    type Mutable = Writable;

    fn constructor(_: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

fn queue<'js>(ctx: &Ctx<'js>) -> Result<Class<'js, Timers<'js>>> {
    crate::engine::msh(ctx).get("timers")
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as f64
}

fn schedule<'js>(ctx: Ctx<'js>, args: Rest<Value<'js>>, immediate: bool, repeat: bool) -> Result<f64> {
    let mut args = args.0.into_iter();
    let Some(callback) = args.next().and_then(Value::into_function) else {
        return Err(Exception::throw_type(&ctx, "The \"callback\" argument must be of type function"));
    };
    let delay = if immediate {
        0.0
    } else if let Some(value) = args.next() {
        value.get::<Coerced<f64>>()?.0.max(0.0)
    } else {
        0.0
    };
    let every = if repeat { delay.max(1.0) } else { 0.0 };
    let at = now_ms() + delay;
    let arguments = Array::new(ctx.clone())?;
    for (index, value) in args.enumerate() {
        arguments.set(index, value)?;
    }
    let queue = queue(&ctx)?;
    let id = {
        let mut timers = queue.try_borrow_mut()?;
        timers.next_id += 1;
        timers.next_id
    };
    let receiver = Object::new(ctx)?;
    receiver.set("id", id as f64)?;
    receiver.set("fn", callback.clone())?;
    receiver.set("at", at)?;
    receiver.set("every", every)?;
    receiver.set("args", arguments.clone())?;
    queue.try_borrow_mut()?.pending.insert(id, Timer { at, every, callback, arguments, receiver });
    Ok(id as f64)
}

fn cancel<'js>(ctx: Ctx<'js>, id: rquickjs::function::Opt<Value<'js>>) -> Result<()> {
    if let Some(number) = id.0.as_ref().and_then(Value::as_number) {
        let id = number as u64;
        if id as f64 == number {
            queue(&ctx)?.try_borrow_mut()?.pending.remove(&id);
        }
    }
    Ok(())
}

/// Run the timers due at the start of this tick. Timers scheduled by a
/// callback wait for the next tick, and a callback can cancel a later timer.
pub fn tick(ctx: &Ctx<'_>) -> Result<Option<f64>> {
    let queue = queue(ctx)?;
    let now = now_ms();
    let mut due: Vec<_> = queue
        .try_borrow()?
        .pending
        .iter()
        .filter_map(|(&id, timer)| (timer.at <= now).then_some((id, timer.at)))
        .collect();
    due.sort_by(|(_, left), (_, right)| left.total_cmp(right));
    let ran = !due.is_empty();
    for (id, _) in due {
        let (callback, arguments, receiver, at) = {
            let mut queue = queue.try_borrow_mut()?;
            let Some(timer) = queue.pending.get_mut(&id) else { continue };
            if timer.at > now {
                continue;
            }
            if timer.every == 0.0 {
                let timer = queue.pending.remove(&id).expect("timer is present");
                (timer.callback, timer.arguments, timer.receiver, None)
            } else {
                timer.at = now + timer.every;
                (timer.callback.clone(), timer.arguments.clone(), timer.receiver.clone(), Some(timer.at))
            }
        };
        if let Some(at) = at {
            receiver.set("at", at)?;
        }
        let mut call = Args::new(ctx.clone(), arguments.len());
        call.this(receiver)?;
        for index in 0..arguments.len() {
            call.push_arg(arguments.get::<Value>(index)?)?;
        }
        callback.call_arg::<()>(call)?;
    }
    if ran {
        return Ok(Some(0.0));
    }
    let wait = queue.try_borrow()?.pending.values().map(|timer| (timer.at - now).max(1.0)).reduce(f64::min);
    Ok(wait)
}

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    let global = ctx.globals();
    crate::engine::msh(ctx).prop("timers", Property::from(Class::instance(ctx.clone(), Timers::default())?))?;
    global.set("setTimeout", Function::new(ctx.clone(), |ctx, args| schedule(ctx, args, false, false))?)?;
    global.set("setInterval", Function::new(ctx.clone(), |ctx, args| schedule(ctx, args, false, true))?)?;
    global.set("setImmediate", Function::new(ctx.clone(), |ctx, args| schedule(ctx, args, true, false))?)?;
    let cancel = Function::new(ctx.clone(), cancel)?;
    global.set("clearTimeout", cancel.clone())?;
    global.set("clearInterval", cancel.clone())?;
    global.set("clearImmediate", cancel)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::engine::{eval_user, Engine};

    #[test]
    fn callbacks_can_cancel_and_schedule_timers() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r#"
                await new Promise(resolve => {
                    const calls = [];
                    const interval = setInterval(() => calls.push('interval'), 1000);
                    setImmediate(value => {
                        calls.push(value);
                        clearInterval(interval);
                        clearTimeout(cancelled);
                        setImmediate(() => resolve(calls.join(',')));
                    }, 'first');
                    const cancelled = setTimeout(() => calls.push('cancelled'), 0);
                })
                "#,
                "<test>",
            )
            .unwrap();
            assert_eq!(result.get::<String>().unwrap(), "first");
        });
    }

    #[test]
    fn interval_can_cancel_itself() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r#"
                await new Promise(resolve => {
                    let calls = 0;
                    const interval = setInterval(() => {
                        if (++calls === 2) {
                            clearInterval(interval);
                            setTimeout(() => resolve(calls), 5);
                        }
                    }, 1);
                })
                "#,
                "<test>",
            )
            .unwrap();
            assert_eq!(result.as_int(), Some(2));
        });
    }
}
