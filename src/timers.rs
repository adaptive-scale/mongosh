//! Timers for QuickJS scripts waiting on the shell's job queue.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    function::{Args, Opt, Rest, This},
    object::Property,
    Array, Class, Coerced, Constructor, Ctx, Exception, Function, JsLifetime, Object, Result, Value,
};

#[derive(Clone)]
struct Timer<'js> {
    deadline: Instant,
    interval: Option<Duration>,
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

pub(crate) fn has_referenced(ctx: &Ctx<'_>) -> Result<bool> {
    if crate::runtime_globals::has_next_ticks(ctx)? {
        return Ok(true);
    }
    for timer in queue(ctx)?.try_borrow()?.pending.values() {
        if timer.receiver.get::<_, bool>("_timerReferenced")? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn schedule<'js>(ctx: Ctx<'js>, args: Rest<Value<'js>>, immediate: bool, repeat: bool) -> Result<Object<'js>> {
    let mut args = args.0.into_iter();
    let Some(callback) = args.next().and_then(Value::into_function) else {
        return Err(Exception::throw_type(&ctx, "The \"callback\" argument must be of type function"));
    };
    let milliseconds = if immediate {
        0.0
    } else if let Some(value) = args.next() {
        value.get::<Coerced<f64>>()?.0
    } else {
        0.0
    };
    let delay = timer_delay(milliseconds);
    let interval = repeat.then(|| delay.max(Duration::from_millis(1)));
    let deadline = Instant::now() + delay;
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
    let proto: Object =
        crate::engine::msh(&ctx).get(if immediate { "immediatePrototype" } else { "timeoutPrototype" })?;
    let receiver = Object::new_proto(ctx, Some(&proto))?;
    receiver.prop("_timerId", Property::from(id as f64))?;
    receiver.prop("_timerImmediate", Property::from(immediate))?;
    receiver.prop("_timerDelay", Property::from(milliseconds_from(delay)))?;
    receiver.prop("_timerEvery", Property::from(interval.map_or(0.0, milliseconds_from)))?;
    receiver.prop("_timerArgs", Property::from(arguments.clone()))?;
    receiver.prop("_timerCallback", Property::from(callback.clone()))?;
    receiver.prop("_timerReferenced", Property::from(true).writable())?;
    receiver.prop("_timerCancelled", Property::from(false).writable())?;
    queue
        .try_borrow_mut()?
        .pending
        .insert(id, Timer { deadline, interval, callback, arguments, receiver: receiver.clone() });
    Ok(receiver)
}

fn milliseconds_from(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn timer_delay(milliseconds: f64) -> Duration {
    if milliseconds > f64::from(i32::MAX) {
        // Timers outside the signed 32-bit delay range fire soon rather
        // than overflowing a deadline or leaving the shell waiting forever.
        Duration::from_millis(1)
    } else {
        Duration::from_secs_f64(milliseconds.max(0.0) / 1000.0)
    }
}

fn cancel<'js>(ctx: Ctx<'js>, id: Opt<Value<'js>>, immediate: bool) -> Result<()> {
    let Some(value) = id.0 else { return Ok(()) };
    let number = if let Some(handle) = value.as_object() {
        if handle.get::<_, Value>("_timerImmediate")?.as_bool() != Some(immediate) {
            return Ok(());
        }
        handle.get::<_, Value>("_timerId")?.as_number()
    } else if immediate {
        None
    } else if value.is_string() {
        Some(value.get::<Coerced<f64>>()?.0)
    } else {
        value.as_number()
    };
    if let Some(number) = number {
        let id = number as u64;
        if id as f64 == number {
            let queue = queue(&ctx)?;
            let mut queue = queue.try_borrow_mut()?;
            if let Some(timer) = queue.pending.get(&id) {
                if timer.receiver.get::<_, bool>("_timerImmediate")? != immediate {
                    return Ok(());
                }
                timer.receiver.set("_timerCancelled", true)?;
            } else if let Some(handle) = value.as_object() {
                handle.set("_timerCancelled", true)?;
            }
            queue.pending.remove(&id);
        }
    }
    Ok(())
}

fn refresh(This(receiver): This<Object<'_>>) -> Result<Object<'_>> {
    if receiver.get::<_, bool>("_timerCancelled")? {
        return Ok(receiver);
    }
    let delay = timer_delay(receiver.get("_timerDelay")?);
    let every: f64 = receiver.get("_timerEvery")?;
    let timer = Timer {
        deadline: Instant::now() + delay,
        interval: (every > 0.0).then(|| timer_delay(every)),
        callback: receiver.get("_timerCallback")?,
        arguments: receiver.get("_timerArgs")?,
        receiver: receiver.clone(),
    };
    let id = receiver.get::<_, f64>("_timerId")? as u64;
    queue(receiver.ctx())?.try_borrow_mut()?.pending.insert(id, timer);
    Ok(receiver)
}

/// Run the timers due at the start of this tick. Timers scheduled by a
/// callback wait for the next tick, and a callback can cancel a later timer.
pub fn tick(ctx: &Ctx<'_>) -> Result<Option<Duration>> {
    tick_until(ctx, None)
}

pub(crate) fn tick_until(ctx: &Ctx<'_>, cutoff: Option<Instant>) -> Result<Option<Duration>> {
    if crate::runtime_globals::run_next_ticks(ctx)? {
        return Ok(Some(Duration::ZERO));
    }
    let queue = queue(ctx)?;
    let now = Instant::now();
    let due_by = cutoff.map_or(now, |cutoff| now.min(cutoff));
    let mut due: Vec<_> = queue
        .try_borrow()?
        .pending
        .iter()
        .filter_map(|(&id, timer)| (timer.deadline <= due_by).then_some((timer.deadline, id)))
        .collect();
    due.sort_unstable();
    let ran = !due.is_empty();
    for (_, id) in due {
        let timer = {
            let mut queue = queue.try_borrow_mut()?;
            let Some(mut timer) = queue.pending.remove(&id) else { continue };
            if let Some(interval) = timer.interval {
                // Publish the next occurrence before invoking the callback so
                // clearInterval can cancel it, including from the callback.
                timer.deadline = now + interval;
                queue.pending.insert(id, timer.clone());
            }
            timer
        };
        let mut call = Args::new(ctx.clone(), timer.arguments.len());
        call.this(timer.receiver)?;
        for index in 0..timer.arguments.len() {
            call.push_arg(timer.arguments.get::<Value>(index)?)?;
        }
        timer.callback.call_arg::<()>(call)?;
    }
    if ran {
        return Ok(Some(Duration::ZERO));
    }
    let deadline = queue
        .try_borrow()?
        .pending
        .values()
        .map(|timer| timer.deadline)
        .filter(|deadline| cutoff.is_none_or(|cutoff| *deadline <= cutoff))
        .min();
    Ok(deadline.map(|deadline| deadline.saturating_duration_since(Instant::now())))
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let global = ctx.globals();
    let internals = crate::engine::msh(ctx);
    internals.prop("timers", Property::from(Class::instance(ctx.clone(), Timers::default())?))?;
    for (name, internal, immediate) in
        [("Timeout", "timeoutPrototype", false), ("Immediate", "immediatePrototype", true)]
    {
        let proto = Object::new(ctx.clone())?;
        let ctor = Function::new(ctx.clone(), || ())?.with_name(name)?;
        proto.prop("constructor", Property::from(ctor).configurable())?;
        for (method, referenced) in [("ref", true), ("unref", false)] {
            crate::js::method(&proto, method, 0, move |This(handle): This<Object<'js>>| {
                handle.set("_timerReferenced", referenced)?;
                Ok::<_, rquickjs::Error>(handle)
            })?;
        }
        crate::js::method(&proto, "hasRef", 0, |This(handle): This<Object<'js>>| {
            handle.get::<_, bool>("_timerReferenced")
        })?;
        if !immediate {
            crate::js::method(&proto, "refresh", 0, refresh)?;
            let symbols: Object = global.get("Symbol")?;
            let primitive: rquickjs::Symbol = symbols.get("toPrimitive")?;
            proto.prop(
                primitive,
                Property::from(Function::new(ctx.clone(), |This(handle): This<Object<'js>>| {
                    handle.get::<_, f64>("_timerId")
                })?),
            )?;
        }
        internals.set(internal, proto)?;
    }
    for (name, length, immediate, repeat) in
        [("setTimeout", 2, false, false), ("setInterval", 2, false, true), ("setImmediate", 1, true, false)]
    {
        let func = Function::new(ctx.clone(), move |ctx, args| schedule(ctx, args, immediate, repeat))?;
        global.set(name, func.with_name(name)?.with_length(length)?)?;
    }
    for (name, immediate) in [("clearTimeout", false), ("clearInterval", false), ("clearImmediate", true)] {
        let func = Function::new(ctx.clone(), move |ctx, value| cancel(ctx, value, immediate))?;
        global.set(name, func.with_name(name)?.with_length(1)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::engine::{eval_user, Engine};

    #[test]
    fn oversized_timer_delays_can_settle_and_oversized_sleep_is_a_range_error() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                "const result = await new Promise(resolve => setTimeout(resolve, Infinity, 'timer')); try { sleep(Infinity) } catch (error) { result + ':' + error.name }",
                "<test>",
            )
            .unwrap();
            assert_eq!(result.get::<String>().unwrap(), "timer:RangeError");
        });
    }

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
