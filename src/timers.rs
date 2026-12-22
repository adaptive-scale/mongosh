//! Timers for QuickJS scripts waiting on the shell's job queue.

use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    function::{Args, Opt, Rest, This},
    object::Property,
    Array, Class, Coerced, Constructor, Ctx, Function, JsLifetime, Object, Result, Value,
};

#[derive(Clone)]
struct Timer<'js> {
    revision: u64,
    immediate: bool,
    interval: Option<Duration>,
    referenced: bool,
    callback: Function<'js>,
    arguments: Array<'js>,
    receiver: Object<'js>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ScheduleKey {
    deadline: Instant,
    id: u64,
}

struct DueTimer {
    key: ScheduleKey,
    revision: u64,
}

#[derive(Default)]
struct Timers<'js> {
    next_id: u64,
    revision: u64,
    // Use the deadline index to find due work and the ID index for handle operations.
    pending: BTreeMap<ScheduleKey, Timer<'js>>,
    by_id: HashMap<u64, Instant>,
    referenced: usize,
}

impl<'js> Timers<'js> {
    fn insert(&mut self, id: u64, deadline: Instant, mut timer: Timer<'js>) {
        if let Some(previous) = self.by_id.insert(id, deadline) {
            let replaced =
                self.pending.remove(&ScheduleKey { deadline: previous, id }).expect("scheduled timer is indexed");
            self.referenced -= usize::from(replaced.referenced);
        }
        self.revision += 1;
        timer.revision = self.revision;
        self.referenced += usize::from(timer.referenced);
        self.pending.insert(ScheduleKey { deadline, id }, timer);
    }

    fn remove(&mut self, key: ScheduleKey) -> Option<Timer<'js>> {
        let timer = self.pending.remove(&key)?;
        self.by_id.remove(&key.id);
        self.referenced -= usize::from(timer.referenced);
        Some(timer)
    }

    fn set_referenced(&mut self, id: u64, handle: &Object<'js>, referenced: bool) {
        let Some(key) = self.key_for(id) else { return };
        if let Some(timer) = self.pending.get_mut(&key).filter(|timer| &timer.receiver == handle) {
            self.referenced -= usize::from(timer.referenced);
            self.referenced += usize::from(referenced);
            timer.referenced = referenced;
        }
    }

    /// Return whether the ID is in the queue. A handle of the other kind is ignored.
    fn cancel_pending(&mut self, id: u64, immediate: bool) -> Result<bool> {
        let Some(key) = self.key_for(id) else { return Ok(false) };
        let timer = self.pending.get(&key).expect("scheduled timer is indexed");
        if timer.immediate == immediate {
            // A frozen handle may reject the update. Keep its scheduled work
            // and reference count intact when cancelling fails.
            timer.receiver.set("_timerCancelled", true)?;
            self.remove(key);
        }
        Ok(true)
    }

    fn key_for(&self, id: u64) -> Option<ScheduleKey> {
        Some(ScheduleKey { deadline: *self.by_id.get(&id)?, id })
    }

    fn due_by(&self, deadline: Instant) -> Vec<DueTimer> {
        self.pending
            .range(..=ScheduleKey { deadline, id: u64::MAX })
            .map(|(&key, timer)| DueTimer { key, revision: timer.revision })
            .collect()
    }

    fn take_due(&mut self, due: DueTimer, now: Instant) -> Option<Timer<'js>> {
        // A previous callback may have cancelled or refreshed a timer from
        // this tick's snapshot.
        let current = self.pending.get(&due.key)?;
        if current.revision != due.revision {
            return None;
        }
        let timer = self.remove(due.key)?;
        if let Some(interval) = timer.interval {
            // Publish the next occurrence before invoking the callback so
            // clearInterval can cancel it, including from the callback.
            self.insert(due.key.id, now + interval, timer.clone());
        }
        Some(timer)
    }

    fn next_deadline(&self, cutoff: Option<Instant>) -> Option<Instant> {
        self.pending
            .first_key_value()
            .map(|(key, _)| key.deadline)
            .filter(|deadline| cutoff.is_none_or(|cutoff| *deadline <= cutoff))
    }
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
    Ok(queue(ctx)?.try_borrow()?.referenced != 0)
}

#[derive(Clone, Copy)]
enum TimerKind {
    Timeout,
    Interval,
    Immediate,
}

fn schedule<'js>(ctx: Ctx<'js>, args: Rest<Value<'js>>, kind: TimerKind) -> Result<Object<'js>> {
    let mut args = args.0.into_iter();
    let value = args.next().unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let callback = crate::runtime_globals::callback(&ctx, value)?;
    let immediate = matches!(kind, TimerKind::Immediate);
    let milliseconds = if immediate {
        0.0
    } else if let Some(value) = args.next() {
        value.get::<Coerced<f64>>()?.0
    } else {
        0.0
    };
    let delay = timer_delay(milliseconds);
    let interval = matches!(kind, TimerKind::Interval).then(|| delay.max(Duration::from_millis(1)));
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
    queue.try_borrow_mut()?.insert(
        id,
        deadline,
        Timer { revision: 0, immediate, interval, referenced: true, callback, arguments, receiver: receiver.clone() },
    );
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
            let known = queue.try_borrow_mut()?.cancel_pending(id, immediate)?;
            if !known {
                if let Some(handle) = value.as_object() {
                    handle.set("_timerCancelled", true)?;
                }
            }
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
    let deadline = Instant::now() + delay;
    let timer = Timer {
        revision: 0,
        immediate: receiver.get("_timerImmediate")?,
        interval: (every > 0.0).then(|| timer_delay(every)),
        referenced: receiver.get("_timerReferenced")?,
        callback: receiver.get("_timerCallback")?,
        arguments: receiver.get("_timerArgs")?,
        receiver: receiver.clone(),
    };
    let id = receiver.get::<_, f64>("_timerId")? as u64;
    queue(receiver.ctx())?.try_borrow_mut()?.insert(id, deadline, timer);
    Ok(receiver)
}

/// Run the timers due at the start of this tick. The scheduler checks pending
/// jobs after each callback and can stop the turn before the next timer.
pub(crate) fn tick_until(
    ctx: &Ctx<'_>,
    cutoff: Option<Instant>,
    mut after_callback: impl FnMut() -> Result<bool>,
) -> Result<Option<Duration>> {
    if crate::runtime_globals::run_next_ticks(ctx)? {
        return Ok(Some(Duration::ZERO));
    }
    let queue = queue(ctx)?;
    let now = Instant::now();
    let due_by = cutoff.map_or(now, |cutoff| now.min(cutoff));
    let due = queue.try_borrow()?.due_by(due_by);
    let ran = !due.is_empty();
    for due in due {
        let timer = queue.try_borrow_mut()?.take_due(due, now);
        let Some(timer) = timer else { continue };
        let mut call = Args::new(ctx.clone(), timer.arguments.len());
        call.this(timer.receiver)?;
        for index in 0..timer.arguments.len() {
            call.push_arg(timer.arguments.get::<Value>(index)?)?;
        }
        timer.callback.call_arg::<()>(call)?;
        if !after_callback()? {
            break;
        }
    }
    if ran {
        return Ok(Some(Duration::ZERO));
    }
    let deadline = queue.try_borrow()?.next_deadline(cutoff);
    Ok(deadline.map(|deadline| deadline.saturating_duration_since(Instant::now())))
}

pub(crate) fn idle_delay(ctx: &Ctx<'_>) -> Result<Option<Duration>> {
    let deadline = queue(ctx)?.try_borrow()?.next_deadline(None);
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
                if let Some(id) = handle.get::<_, Value>("_timerId")?.as_number() {
                    queue(handle.ctx())?.try_borrow_mut()?.set_referenced(id as u64, &handle, referenced);
                }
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
    for (name, length, kind) in [
        ("setTimeout", 2, TimerKind::Timeout),
        ("setInterval", 2, TimerKind::Interval),
        ("setImmediate", 1, TimerKind::Immediate),
    ] {
        let func = Function::new(ctx.clone(), move |ctx, args| schedule(ctx, args, kind))?;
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
    fn refresh_moves_a_ready_callback_out_of_the_current_tick() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r#"
                const order = [];
                setTimeout(() => { order.push('refresh'); later.refresh(); }, 0);
                const later = setTimeout(() => order.push('later'), 5);
                const start = Date.now();
                while (Date.now() - start < 10) {}
                sleep(0);
                const before = order.join(',');
                sleep(20);
                before + '/' + order.join(',');
                "#,
                "<timer refresh test>",
            )
            .unwrap();
            assert_eq!(result.get::<String>().unwrap(), "refresh/refresh,later");
        });
    }

    #[test]
    fn timer_references_follow_refresh_and_cancellation() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            for (source, expected) in [
                ("var timer = setTimeout(() => {}, 60000); timer.unref()", false),
                ("timer.refresh()", false),
                ("timer.ref()", true),
                ("clearImmediate(timer)", true),
                ("clearTimeout(+timer)", false),
                ("timer.refresh()", false),
            ] {
                ctx.eval::<rquickjs::Value, _>(source).unwrap();
                assert_eq!(super::has_referenced(&ctx).unwrap(), expected, "{source}");
            }
            let rejected: bool = ctx
                .eval(
                    "const frozen = Object.freeze(setTimeout(() => {}, 60000)); \
                 try { clearTimeout(frozen); false; } catch { true; }",
                )
                .unwrap();
            assert!(rejected);
            assert!(super::has_referenced(&ctx).unwrap());
        });
    }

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
    fn timer_jobs_finish_before_the_next_callback() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r#"
                await new Promise(resolve => {
                    const calls = [];
                    setImmediate(() => {
                        process.nextTick(() => calls.push('next tick'));
                        Promise.resolve().then(() => {
                            calls.push('promise');
                            clearImmediate(cancelled);
                        });
                    });
                    const cancelled = setImmediate(() => calls.push('cancelled'));
                    setImmediate(() => resolve(calls.join(',')));
                })
                "#,
                "<timer checkpoint test>",
            )
            .unwrap();
            assert_eq!(result.get::<String>().unwrap(), "next tick,promise");
        });
    }

    #[test]
    fn unreachable_abort_signals_release_their_timers_and_listeners() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            ctx.eval::<(), _>(
                r#"
                const source = new AbortController();
                let timeouts = Array.from({length: 24}, () => AbortSignal.timeout(60000));
                let combined = Array.from({length: 24}, () => AbortSignal.any([source.signal]));
                const observers = [...timeouts, ...combined].map(signal => new WeakRef(signal));
                const live = AbortSignal.any([AbortSignal.timeout(50)]);
                "#,
            )
            .unwrap();
            assert_eq!(super::queue(&ctx).unwrap().try_borrow().unwrap().pending.len(), 25);
            ctx.eval::<(), _>("timeouts = combined = null;").unwrap();
        });
        engine.collect_garbage();
        engine.context().with(|ctx| {
            crate::scheduler::drain_jobs(&ctx);
            assert_eq!(super::queue(&ctx).unwrap().try_borrow().unwrap().pending.len(), 1);
            assert!(ctx.eval::<bool, _>("observers.every(ref => ref.deref() === undefined)").unwrap());
            assert!(ctx.eval::<bool, _>("sleep(70); live.aborted && live.reason.name === 'TimeoutError'").unwrap());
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
