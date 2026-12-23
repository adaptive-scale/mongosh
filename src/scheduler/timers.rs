//! Timers for QuickJS scripts waiting on the shell's job queue.

use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    function::{Opt, Rest, This},
    object::Property,
    Array, Class, Coerced, Constructor, Ctx, Function, JsLifetime, Object, Result, Value,
};

use crate::js::{continuation, install, js_state, number::to_u64, Builtin};

#[derive(Clone)]
struct Timer<'js> {
    revision: u64,
    immediate: bool,
    interval: Option<Duration>,
    referenced: bool,
    callback: Function<'js>,
    arguments: Array<'js>,
    receiver: Object<'js>,
    continuation: Value<'js>,
}

impl Timer<'_> {
    /// Intervals never end by themselves, so a script does not wait for them.
    fn keeps_script_alive(&self) -> bool {
        self.referenced && self.interval.is_none()
    }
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
    // Intervals whose callback is running. A callback that sleeps or waits runs
    // other timers, but must not start itself again.
    running: HashMap<u64, Timer<'js>>,
    keeping_alive: usize,
}

impl<'js> Timers<'js> {
    fn insert(&mut self, id: u64, deadline: Instant, mut timer: Timer<'js>) {
        self.running.remove(&id);
        if let Some(previous) = self.by_id.insert(id, deadline) {
            let replaced =
                self.pending.remove(&ScheduleKey { deadline: previous, id }).expect("scheduled timer is indexed");
            self.keeping_alive -= usize::from(replaced.keeps_script_alive());
        }
        self.revision += 1;
        timer.revision = self.revision;
        self.keeping_alive += usize::from(timer.keeps_script_alive());
        self.pending.insert(ScheduleKey { deadline, id }, timer);
    }

    fn remove(&mut self, key: ScheduleKey) -> Option<Timer<'js>> {
        let timer = self.pending.remove(&key)?;
        self.by_id.remove(&key.id);
        self.keeping_alive -= usize::from(timer.keeps_script_alive());
        Some(timer)
    }

    fn set_referenced(&mut self, id: u64, handle: &Object<'js>, referenced: bool) {
        let Some(timer) = self.find_mut(id).filter(|timer| &timer.receiver == handle) else { return };
        let before = timer.keeps_script_alive();
        timer.referenced = referenced;
        let after = timer.keeps_script_alive();
        self.keeping_alive -= usize::from(before);
        self.keeping_alive += usize::from(after);
    }

    /// Return whether the ID is still scheduled. A handle of the other kind is ignored.
    fn cancel_pending(&mut self, id: u64, immediate: bool) -> Result<bool> {
        let Some(timer) = self.find_mut(id) else { return Ok(false) };
        if timer.immediate == immediate {
            // A frozen handle may reject the update. Keep its scheduled work
            // and reference count intact when cancelling fails.
            timer.receiver.set("_timerCancelled", true)?;
            match self.key_for(id) {
                Some(key) => self.remove(key),
                None => self.running.remove(&id),
            };
        }
        Ok(true)
    }

    fn find_mut(&mut self, id: u64) -> Option<&mut Timer<'js>> {
        match self.key_for(id) {
            Some(key) => self.pending.get_mut(&key),
            None => self.running.get_mut(&id),
        }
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

    fn take_due(&mut self, due: DueTimer) -> Option<Timer<'js>> {
        // A previous callback may have cancelled or refreshed a timer from
        // this tick's snapshot.
        let current = self.pending.get(&due.key)?;
        if current.revision != due.revision {
            return None;
        }
        let timer = self.remove(due.key)?;
        if timer.interval.is_some() {
            self.running.insert(due.key.id, timer.clone());
        }
        Some(timer)
    }

    /// Schedule the next run of an interval, unless its callback cancelled or refreshed it.
    fn finish_run(&mut self, id: u64) {
        let Some(timer) = self.running.remove(&id) else { return };
        let interval = timer.interval.expect("only intervals run again");
        self.insert(id, Instant::now() + interval, timer);
    }

    fn next_delay(&self, cutoff: Option<Instant>) -> Option<Duration> {
        self.pending
            .first_key_value()
            .map(|(key, _)| key.deadline)
            .filter(|deadline| cutoff.is_none_or(|cutoff| *deadline <= cutoff))
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
    }
}

// SAFETY: each JS reference is traced, and the queue stays within the owning context.
unsafe impl<'js> JsLifetime<'js> for Timers<'js> {
    type Changed<'to> = Timers<'to>;
}

impl<'js> Trace<'js> for Timers<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        for timer in self.pending.values().chain(self.running.values()) {
            timer.callback.trace(tracer);
            timer.arguments.trace(tracer);
            timer.receiver.trace(tracer);
            timer.continuation.trace(tracer);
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

struct TimerState<'js> {
    queue: Class<'js, Timers<'js>>,
    timeout_prototype: Object<'js>,
    immediate_prototype: Object<'js>,
}

js_state!(TimerState);

fn queue<'js>(ctx: &Ctx<'js>) -> Class<'js, Timers<'js>> {
    crate::js::state::<TimerState>(ctx).queue.clone()
}

pub(crate) fn keep_script_alive(ctx: &Ctx<'_>) -> Result<bool> {
    Ok(queue(ctx).try_borrow()?.keeping_alive != 0)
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
    let callback = callback(&ctx, value)?;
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
    let queue = queue(&ctx);
    let id = {
        let mut timers = queue.try_borrow_mut()?;
        timers.next_id += 1;
        timers.next_id
    };
    let proto = {
        let state = crate::js::state::<TimerState>(&ctx);
        if immediate {
            state.immediate_prototype.clone()
        } else {
            state.timeout_prototype.clone()
        }
    };
    let receiver = Object::new_proto(ctx, Some(&proto))?;
    receiver.prop("_timerId", Property::from(id as f64))?;
    receiver.prop("_timerImmediate", Property::from(immediate))?;
    receiver.prop("_timerDelay", Property::from(milliseconds_from(delay)))?;
    receiver.prop("_timerEvery", Property::from(interval.map_or(0.0, milliseconds_from)))?;
    receiver.prop("_timerArgs", Property::from(arguments.clone()))?;
    receiver.prop("_timerCallback", Property::from(callback.clone()))?;
    let continuation = continuation::get(receiver.ctx());
    receiver.prop("_timerContinuation", Property::from(continuation.clone()))?;
    receiver.prop("_timerReferenced", Property::from(true).writable())?;
    receiver.prop("_timerCancelled", Property::from(false).writable())?;
    queue.try_borrow_mut()?.insert(
        id,
        deadline,
        Timer {
            revision: 0,
            immediate,
            interval,
            referenced: true,
            callback,
            arguments,
            receiver: receiver.clone(),
            continuation,
        },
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
        let id = to_u64(number);
        if id as f64 == number {
            let queue = queue(&ctx);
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
        continuation: receiver.get("_timerContinuation")?,
    };
    let id = to_u64(receiver.get("_timerId")?);
    queue(receiver.ctx()).try_borrow_mut()?.insert(id, deadline, timer);
    Ok(receiver)
}

/// Run the timers due at the start of this tick. The scheduler checks pending
/// jobs after each callback and can stop the turn before the next timer.
pub(crate) fn run_due(
    ctx: &Ctx<'_>,
    cutoff: Option<Instant>,
    mut after_callback: impl FnMut() -> Result<bool>,
) -> Result<Option<Duration>> {
    let queue = queue(ctx);
    let now = Instant::now();
    let due_by = cutoff.map_or(now, |cutoff| now.min(cutoff));
    let due = queue.try_borrow()?.due_by(due_by);
    let ran = !due.is_empty();
    for due in due {
        let id = due.key.id;
        let timer = queue.try_borrow_mut()?.take_due(due);
        let Some(timer) = timer else { continue };
        let call = || crate::js::call_array(&timer.callback, &timer.arguments, 0, Some(timer.receiver));
        let result = continuation::run_with(ctx, &timer.continuation, call);
        queue.try_borrow_mut()?.finish_run(id);
        result?;
        if !after_callback()? {
            break;
        }
    }
    if ran {
        return Ok(Some(Duration::ZERO));
    }
    let delay = queue.try_borrow()?.next_delay(cutoff);
    Ok(delay)
}

pub(super) fn idle_delay(ctx: &Ctx<'_>) -> Result<Option<Duration>> {
    Ok(queue(ctx).try_borrow()?.next_delay(None))
}

pub(crate) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let global = ctx.globals();
    let timeout_prototype = Object::new(ctx.clone())?;
    let immediate_prototype = Object::new(ctx.clone())?;
    for (name, proto, immediate) in [("Timeout", &timeout_prototype, false), ("Immediate", &immediate_prototype, true)]
    {
        let ctor = Function::new(ctx.clone(), || ())?.with_name(name)?;
        proto.prop("constructor", Property::from(ctor).configurable())?;
        for (method, referenced) in [("ref", true), ("unref", false)] {
            crate::js::method(proto, method, 0, move |This(handle): This<Object<'js>>| {
                handle.set("_timerReferenced", referenced)?;
                if let Some(id) = handle.get::<_, Value>("_timerId")?.as_number() {
                    queue(handle.ctx()).try_borrow_mut()?.set_referenced(to_u64(id), &handle, referenced);
                }
                Ok::<_, rquickjs::Error>(handle)
            })?;
        }
        crate::js::method(proto, "hasRef", 0, |This(handle): This<Object<'js>>| {
            handle.get::<_, bool>("_timerReferenced")
        })?;
        if !immediate {
            crate::js::method(proto, "refresh", 0, refresh)?;
            let symbols: Object = Builtin::Symbol.get(ctx)?;
            let primitive: rquickjs::Symbol = symbols.get("toPrimitive")?;
            proto.prop(
                primitive,
                Property::from(Function::new(ctx.clone(), |This(handle): This<Object<'js>>| {
                    handle.get::<_, f64>("_timerId")
                })?),
            )?;
        }
    }
    let queue = Class::instance(ctx.clone(), Timers::default())?;
    install(ctx, TimerState { queue, timeout_prototype, immediate_prototype })?;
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

#[cfg(test)]
mod tests {
    use crate::{engine::Engine, shell::evaluate::eval_user};

    #[test]
    fn refresh_moves_a_ready_callback_out_of_the_current_tick() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r"
                const order = [];
                setTimeout(() => { order.push('refresh'); later.refresh(); }, 0);
                const later = setTimeout(() => order.push('later'), 5);
                const start = Date.now();
                while (Date.now() - start < 10) {}
                sleep(0);
                const before = order.join(',');
                sleep(20);
                before + '/' + order.join(',');
                ",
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
                ("var timer = setInterval(() => {}, 60000)", false),
                ("timer.unref().ref()", false),
                ("clearInterval(timer)", false),
            ] {
                ctx.eval::<rquickjs::Value, _>(source).unwrap();
                assert_eq!(super::keep_script_alive(&ctx).unwrap(), expected, "{source}");
            }
            let rejected: bool = ctx
                .eval(
                    "const frozen = Object.freeze(setTimeout(() => {}, 60000)); \
                 try { clearTimeout(frozen); false; } catch { true; }",
                )
                .unwrap();
            assert!(rejected);
            assert!(super::keep_script_alive(&ctx).unwrap());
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
    fn a_slow_interval_does_not_start_itself_again() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r"
                const order = [];
                const timer = setInterval(() => {
                    order.push('start');
                    sleep(10);
                    order.push('end');
                    if (order.length === 4) clearInterval(+timer);
                }, 1);
                for (let i = 0; i < 1000 && order.length < 4; i++) sleep(5);
                order.join(',');
                ",
                "<slow interval test>",
            )
            .unwrap();
            assert_eq!(result.get::<String>().unwrap(), "start,end,start,end");
        });
    }

    #[test]
    fn callbacks_can_cancel_and_schedule_timers() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r"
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
                ",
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
                r"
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
                ",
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
                r"
                const source = new AbortController();
                let timeouts = Array.from({length: 24}, () => AbortSignal.timeout(60000));
                let combined = Array.from({length: 24}, () => AbortSignal.any([source.signal]));
                const observers = [...timeouts, ...combined].map(signal => new WeakRef(signal));
                const live = AbortSignal.any([AbortSignal.timeout(50)]);
                ",
            )
            .unwrap();
            assert_eq!(super::queue(&ctx).try_borrow().unwrap().pending.len(), 25);
            ctx.eval::<(), _>("timeouts = combined = null;").unwrap();
        });
        engine.collect_garbage();
        engine.context().with(|ctx| {
            crate::scheduler::drain_jobs(&ctx);
            assert_eq!(super::queue(&ctx).try_borrow().unwrap().pending.len(), 1);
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
                r"
                await new Promise(resolve => {
                    let calls = 0;
                    const interval = setInterval(() => {
                        if (++calls === 2) {
                            clearInterval(interval);
                            setTimeout(() => resolve(calls), 5);
                        }
                    }, 1);
                })
                ",
                "<test>",
            )
            .unwrap();
            assert_eq!(result.as_int(), Some(2));
        });
    }
}
