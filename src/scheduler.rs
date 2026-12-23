//! QuickJS jobs, timers and rejection handling for the shell's execution modes.

use std::{
    cell::{Cell, RefCell},
    future::Future,
    time::{Duration, Instant},
};

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    qjs, Class, Constructor, Ctx, Exception, JsLifetime, Object, Promise, Result as JsResult, Value,
};

use crate::{
    errors,
    js::{install, js_state, thrown_value, try_state},
    process, runtime,
};

pub(crate) mod pending;
mod ticks;
pub(crate) mod timers;
pub(crate) use ticks::next_tick;

/// How long to sleep when only outside work can wake the shell.
const OUTSIDE_WORK: Duration = Duration::from_secs(3600);
const OUTSIDE_WORK_AT_PROMPT: Duration = Duration::from_millis(20);

thread_local! {
    /// How many jobs run inside each other, and how many outer ones have run.
    static JOBS: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
    /// How long scripts have waited with nothing to run.
    static IDLE: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

pub(crate) fn idle_time() -> Duration {
    IDLE.get()
}

/// A number that changes with each job, but not while a job waits and runs
/// others. Within one turn, a module's evaluation may still be on the stack.
pub(crate) fn turn() -> u32 {
    JOBS.get().1
}

pub(crate) fn drain_jobs(ctx: &Ctx<'_>) {
    while run_job(ctx) {}
}

/// Run one queued job and report whether there was one. `Ctx::drain_jobs`
/// empties the queue, but a caller that waits for one promise must not run
/// the jobs behind it.
pub(crate) fn run_job(ctx: &Ctx<'_>) -> bool {
    let mut job_context = std::ptr::null_mut();
    let (depth, turn) = JOBS.get();
    JOBS.set((depth + 1, if depth == 0 { turn.wrapping_add(1) } else { turn }));
    // SAFETY: QuickJS sets the context of the job it ran and leaves the exception of
    // a failed job pending there. Release it so later code does not see it.
    let ran = unsafe {
        let status = qjs::JS_ExecutePendingJob(qjs::JS_GetRuntime(ctx.as_raw().as_ptr()), &mut job_context);
        if status < 0 {
            qjs::JS_FreeValue(job_context, qjs::JS_GetException(job_context));
        }
        status != 0
    };
    JOBS.set((depth, JOBS.get().1));
    ran
}

pub(crate) fn drain_repl_jobs(ctx: &Ctx<'_>) -> JsResult<()> {
    loop {
        drain_jobs(ctx);
        if !ticks::run_next_ticks(ctx)? {
            return Ok(());
        }
    }
}

fn timer_checkpoint(ctx: &Ctx<'_>) -> JsResult<()> {
    loop {
        ticks::run_next_ticks(ctx)?;
        drain_jobs(ctx);
        if !ticks::has_next_ticks(ctx) {
            return Ok(());
        }
    }
}

fn tick_timers(ctx: &Ctx<'_>, cutoff: Option<Instant>) -> JsResult<Option<Duration>> {
    timer_turn(ctx, cutoff, None)
}

fn timer_turn<'js>(
    ctx: &Ctx<'js>,
    cutoff: Option<Instant>,
    stop_on_failure: Option<&Class<'js, ScriptState<'js>>>,
) -> JsResult<Option<Duration>> {
    if ticks::run_next_ticks(ctx)? {
        return Ok(Some(Duration::ZERO));
    }
    let after_callback = || {
        timer_checkpoint(ctx)?;
        match stop_on_failure {
            Some(state) => Ok(state.try_borrow()?.first_failure().is_none()),
            None => Ok(true),
        }
    };
    if pending::run_finished(ctx, after_callback)? {
        return Ok(Some(Duration::ZERO));
    }
    let delay = timers::run_due(ctx, cutoff, after_callback)?;
    if delay.is_some() || !pending::is_waiting(ctx) {
        return Ok(delay);
    }
    // Only outside work remains. `wait` wakes when it reports back.
    Ok(match cutoff {
        None => Some(OUTSIDE_WORK),
        Some(cutoff) => cutoff.checked_duration_since(Instant::now()).filter(|left| !left.is_zero()),
    })
}

/// How long the prompt may wait for a key before it runs waiting work.
pub(crate) fn idle_delay(ctx: &Ctx<'_>) -> JsResult<Option<Duration>> {
    let timer = timers::idle_delay(ctx)?;
    if !pending::is_waiting(ctx) {
        return Ok(timer);
    }
    // The line editor watches only the terminal, so look for results often.
    Ok(Some(timer.map_or(OUTSIDE_WORK_AT_PROMPT, |delay| delay.min(OUTSIDE_WORK_AT_PROMPT))))
}

pub(crate) fn run_idle_tasks(ctx: &Ctx<'_>) -> JsResult<()> {
    if let Err(error) = tick_timers(ctx, None) {
        let thrown = thrown_value(ctx, error);
        process::print_line!("{}", crate::diagnostics::describe_interactive(ctx, thrown));
    }
    report_repl_rejections(ctx).map(|_| ())
}

pub(crate) fn abort_reason<'js>(signal: &Object<'js>) -> JsResult<Option<Value<'js>>> {
    if signal.get::<_, Value>("aborted")?.as_bool() == Some(true) {
        Ok(Some(signal.get("reason")?))
    } else {
        Ok(None)
    }
}

/// Keep QuickJS work moving during a cancellable driver wait. The future
/// stays pinned across wake-ups so timers cannot restart the operation.
pub(crate) fn wait_with_signal<'js, T>(
    ctx: &Ctx<'js>,
    signal: &Object<'js>,
    check_connection: impl Fn() -> JsResult<()>,
    future: impl Future<Output = T>,
) -> JsResult<T> {
    let mut future = std::pin::pin!(future);
    loop {
        drain_jobs(ctx);
        if let Some(reason) = abort_reason(signal)? {
            return Err(ctx.throw(reason));
        }
        let delay = tick_timers(ctx, None)?;
        if let Some(reason) = abort_reason(signal)? {
            return Err(ctx.throw(reason));
        }
        check_connection()?;
        let result = runtime::block_on(async {
            match delay {
                Some(delay) => tokio::select! {
                    biased;
                    result = &mut future => Some(result),
                    () = pending::finished() => None,
                    _ = tokio::time::sleep(delay) => None,
                },
                None => Some(future.as_mut().await),
            }
        })
        .map_err(|_| runtime::throw_interrupted(ctx))?;
        if let Some(result) = result {
            return Ok(result);
        }
    }
}

/// Sleep until the delay passes or outside work reports back.
fn wait(ctx: &Ctx<'_>, delay: Duration) -> JsResult<()> {
    if delay.is_zero() {
        return Ok(());
    }
    let started = Instant::now();
    let result = runtime::block_on(async {
        tokio::select! {
            () = pending::finished() => {}
            () = tokio::time::sleep(delay) => {}
        }
    });
    IDLE.set(IDLE.get() + started.elapsed());
    result.map_err(|_| runtime::throw_interrupted(ctx))
}

/// Keep the pipe REPL alive briefly at EOF, as the reference does while it
/// flushes history. A timer or interval cannot extend the shutdown window.
pub(crate) fn finish_pipe(ctx: &Ctx<'_>) -> JsResult<()> {
    let cutoff = Instant::now() + Duration::from_millis(50);
    loop {
        drain_repl_jobs(ctx)?;
        let Some(delay) = tick_timers(ctx, Some(cutoff))? else {
            return Ok(());
        };
        wait(ctx, delay)?;
    }
}

#[derive(Default)]
struct ScriptState<'js> {
    pending: Vec<(Value<'js>, Value<'js>)>,
    // An exception from a timer or a microtask.
    uncaught: Option<ScriptTaskError<'js>>,
}

impl<'js> ScriptState<'js> {
    fn first_failure(&self) -> Option<ScriptTaskError<'js>> {
        let rejection = || self.pending.first().map(|(_, reason)| ScriptTaskError::Rejection(reason.clone()));
        self.uncaught.clone().or_else(rejection)
    }
}

// SAFETY: each promise and its reason belong to the owning JS context and are traced.
unsafe impl<'js> JsLifetime<'js> for ScriptState<'js> {
    type Changed<'to> = ScriptState<'to>;
}

impl<'js> Trace<'js> for ScriptState<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        for (promise, reason) in &self.pending {
            promise.trace(tracer);
            reason.trace(tracer);
        }
        if let Some(ScriptTaskError::Rejection(value) | ScriptTaskError::Callback(value)) = &self.uncaught {
            value.trace(tracer);
        }
    }
}

impl<'js> JsClass<'js> for ScriptState<'js> {
    const NAME: &'static str = "ScriptTasks";
    type Mutable = Writable;

    fn constructor(_: &Ctx<'js>) -> rquickjs::Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

/// The rejection trackers of a running script and of the REPL.
#[derive(Default)]
struct Trackers<'js> {
    script: RefCell<Option<Class<'js, ScriptState<'js>>>>,
    repl: RefCell<Option<Class<'js, ScriptState<'js>>>>,
}

js_state!(Trackers);

pub(crate) fn register(ctx: &Ctx<'_>) -> JsResult<()> {
    ticks::register(ctx)?;
    pending::register(ctx)?;
    install(ctx, Trackers::default())
}

/// The tracker of the running script, or of the REPL.
fn failure_tracker<'js>(ctx: &Ctx<'js>) -> Option<Class<'js, ScriptState<'js>>> {
    let trackers = try_state::<Trackers>(ctx)?;
    let script = trackers.script.borrow().clone();
    script.or_else(|| trackers.repl.borrow().clone())
}

/// Record an exception that no JavaScript caller can receive.
pub(crate) fn track_uncaught<'js>(ctx: &Ctx<'js>, thrown: Value<'js>) {
    if let Some(state) = failure_tracker(ctx) {
        if let Ok(mut state) = state.try_borrow_mut() {
            state.uncaught.get_or_insert(ScriptTaskError::Callback(thrown));
        }
    }
}

pub(crate) fn track_rejection<'js>(ctx: Ctx<'js>, promise: Value<'js>, reason: Value<'js>, handled: bool) {
    if let Some(state) = failure_tracker(&ctx) {
        if let Ok(mut state) = state.try_borrow_mut() {
            if handled {
                state.pending.retain(|(pending, _)| pending != &promise);
            } else {
                state.pending.push((promise, reason));
            }
        }
    }
}

pub(crate) fn install_repl_rejection_tracker(ctx: &Ctx<'_>) -> JsResult<()> {
    let state = Class::instance(ctx.clone(), ScriptState::default())?;
    crate::js::state::<Trackers>(ctx).repl.replace(Some(state));
    Ok(())
}

pub(crate) fn report_repl_rejections(ctx: &Ctx<'_>) -> JsResult<bool> {
    let state = crate::js::state::<Trackers>(ctx).repl.borrow().clone();
    let Some(state) = state else { return Ok(false) };
    let ScriptState { pending, uncaught } = std::mem::take(&mut *state.try_borrow_mut()?);
    let uncaught = uncaught.map(|(ScriptTaskError::Rejection(thrown) | ScriptTaskError::Callback(thrown))| thrown);
    let reported = uncaught.is_some() || !pending.is_empty();
    for reason in uncaught.into_iter().chain(pending.into_iter().map(|(_, reason)| reason)) {
        process::print_line!("{}", crate::diagnostics::describe_interactive(ctx, reason));
    }
    Ok(reported)
}

#[derive(Clone)]
pub(crate) enum ScriptTaskError<'js> {
    Rejection(Value<'js>),
    Callback(Value<'js>),
}

/// Owns the script's rejection tracker across evaluation and timer draining.
/// The host callback can see it only while this scope is alive.
pub(crate) struct ScriptTasks<'js> {
    ctx: Ctx<'js>,
    state: Class<'js, ScriptState<'js>>,
}

impl<'js> ScriptTasks<'js> {
    pub(crate) fn begin(ctx: &Ctx<'js>) -> JsResult<Self> {
        let state = Class::instance(ctx.clone(), ScriptState::default())?;
        crate::js::state::<Trackers>(ctx).script.replace(Some(state.clone()));
        Ok(Self { ctx: ctx.clone(), state })
    }

    /// The first exception thrown by a timer or a microtask.
    pub(crate) fn uncaught(&self) -> JsResult<Option<ScriptTaskError<'js>>> {
        Ok(self.state.try_borrow()?.uncaught.clone())
    }

    pub(crate) fn finish(self) -> Result<(), ScriptTaskError<'js>> {
        let ctx = &self.ctx;
        let result = self.run_until_idle(ctx);
        if let Ok(Some(failure)) = self.uncaught() {
            return Err(failure);
        }
        match result {
            Ok(None) => Ok(()),
            Ok(Some(failure)) => Err(failure),
            Err(error) => Err(ScriptTaskError::Callback(thrown_value(ctx, error))),
        }
    }

    fn run_until_idle(&self, ctx: &Ctx<'js>) -> JsResult<Option<ScriptTaskError<'js>>> {
        loop {
            drain_repl_jobs(ctx)?;
            let failure = self.state.try_borrow()?.first_failure();
            if failure.is_some() {
                return Ok(failure);
            }
            if !ticks::has_next_ticks(ctx) && !timers::keep_script_alive(ctx)? && !pending::keep_script_alive(ctx) {
                return Ok(None);
            }
            if let Some(delay) = timer_turn(ctx, None, Some(&self.state))? {
                wait(ctx, delay)?;
            }
        }
    }
}

impl Drop for ScriptTasks<'_> {
    fn drop(&mut self) {
        crate::js::state::<Trackers>(&self.ctx).script.take();
    }
}

/// Drive the job queue and pending timers until `promise` settles.
pub(crate) fn settle<'js, T: rquickjs::FromJs<'js>>(ctx: &Ctx<'js>, promise: &Promise<'js>) -> Result<T, Value<'js>> {
    loop {
        if let Some(result) = promise.result::<T>() {
            return result.map_err(|error| {
                let thrown = thrown_value(ctx, error);
                // Reading the result in Rust handles this rejection for the
                // caller. It never goes through Promise.prototype.then.
                track_rejection(ctx.clone(), promise.clone().into_value(), thrown.clone(), true);
                thrown
            });
        }
        if runtime::interrupt_requested() {
            let error = errors::interrupted(ctx.clone()).map_err(|e| thrown_value(ctx, e))?;
            return Err(error.into_value());
        }
        if run_job(ctx) {
            continue;
        }
        let Some(delay) = tick_timers(ctx, None).map_err(|e| thrown_value(ctx, e))? else {
            if crate::settings::startup(ctx).tty && runtime::evaluation_in_progress() {
                let _ = runtime::block_on(std::future::pending::<()>());
                return Err(errors::interrupted(ctx.clone()).map_err(|e| thrown_value(ctx, e))?.into_value());
            }
            let message = "Promise never settled: no pending timers or operations remain";
            return Err(match Exception::from_message(ctx.clone(), message) {
                Ok(exception) => exception.into_object().into_value(),
                Err(_) => Value::new_undefined(ctx.clone()),
            });
        };
        wait(ctx, delay).map_err(|error| thrown_value(ctx, error))?;
    }
}

pub(crate) fn sleep(ctx: &Ctx<'_>, milliseconds: f64) -> JsResult<()> {
    let delay = Duration::try_from_secs_f64(milliseconds.max(0.0) / 1000.0)
        .map_err(|_| Exception::throw_range(ctx, "Sleep duration is out of range"))?;
    let start = Instant::now();
    let active = crate::js::state::<Trackers>(ctx).script.borrow().clone();
    loop {
        drain_jobs(ctx);
        let next_timer = match &active {
            Some(state) => tick_in_script_sleep(ctx, state)?,
            None => tick_timers(ctx, None)?,
        };
        let remaining = delay.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            drain_jobs(ctx);
            return Ok(());
        }
        let next_wake = next_timer.map_or(remaining, |next| next.min(remaining));
        wait(ctx, next_wake)?;
    }
}

fn tick_in_script_sleep<'js>(ctx: &Ctx<'js>, state: &Class<'js, ScriptState<'js>>) -> JsResult<Option<Duration>> {
    let failure = match timer_turn(ctx, None, Some(state)) {
        Ok(delay) => match state.try_borrow()?.first_failure() {
            Some(failure) => failure,
            None => return Ok(delay),
        },
        Err(error) => ScriptTaskError::Callback(thrown_value(ctx, error)),
    };
    state.try_borrow_mut()?.uncaught.get_or_insert(failure);
    // Stop synchronous script execution at this timer checkpoint. The CLI
    // still has the original rejection or callback exception for diagnostics.
    let stop = Exception::from_message(ctx.clone(), "Script stopped by a timer error")?.into_object().into_value();
    // SAFETY: the value is a fresh QuickJS Error owned by this context.
    unsafe { qjs::JS_SetUncatchableError(ctx.as_raw().as_ptr(), stop.as_raw()) };
    Err(ctx.throw(stop))
}

#[cfg(test)]
mod tests {
    use super::{ScriptTaskError, ScriptTasks, Trackers};
    use crate::engine::Engine;

    #[test]
    fn script_tracking_ends_on_both_exit_paths() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let tasks = ScriptTasks::begin(&ctx).unwrap();
            ctx.eval::<(), _>("Promise.reject(11);").unwrap();
            assert!(crate::js::state::<Trackers>(&ctx).script.borrow().is_some());
            drop(tasks);
            assert!(crate::js::state::<Trackers>(&ctx).script.borrow().is_none());

            let tasks = ScriptTasks::begin(&ctx).unwrap();
            ctx.eval::<(), _>("Promise.reject(22);").unwrap();
            let Err(ScriptTaskError::Rejection(thrown)) = tasks.finish() else {
                panic!("expected an unhandled rejection");
            };
            assert_eq!(thrown.as_int(), Some(22));
            assert!(crate::js::state::<Trackers>(&ctx).script.borrow().is_none());
        });
    }

    #[test]
    fn a_timer_rejection_stops_the_script_before_the_next_timer() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let tasks = ScriptTasks::begin(&ctx).unwrap();
            ctx.eval::<(), _>(
                r"
                let laterCalled = false;
                let pending;
                setImmediate(() => { pending = Promise.reject(42); });
                setImmediate(() => { laterCalled = true; pending.catch(() => {}); });
                ",
            )
            .unwrap();
            let Err(ScriptTaskError::Rejection(thrown)) = tasks.finish() else {
                panic!("expected an unhandled rejection");
            };
            assert_eq!(thrown.as_int(), Some(42));
            assert!(!ctx.eval::<bool, _>("laterCalled").unwrap());
        });
    }
}
