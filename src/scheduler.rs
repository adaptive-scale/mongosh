//! QuickJS jobs, timers and rejection handling for the shell's execution modes.

use std::{
    future::Future,
    time::{Duration, Instant},
};

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    qjs, CatchResultExt, Class, Constructor, Ctx, Exception, JsLifetime, Object, Promise, Result as JsResult, Value,
};

use crate::{
    engine::{msh, thrown_value},
    errors, native, timers,
};

pub(crate) fn drain_jobs(ctx: &Ctx<'_>) {
    while ctx.execute_pending_job() {}
}

pub(crate) fn drain_repl_jobs(ctx: &Ctx<'_>) -> JsResult<()> {
    loop {
        drain_jobs(ctx);
        if !crate::runtime_globals::run_next_ticks(ctx)? {
            return Ok(());
        }
    }
}

fn timer_checkpoint(ctx: &Ctx<'_>) -> JsResult<()> {
    loop {
        crate::runtime_globals::run_next_ticks(ctx)?;
        drain_jobs(ctx);
        if !crate::runtime_globals::has_next_ticks(ctx)? {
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
    stop_on_rejection: Option<&Class<'js, ScriptState<'js>>>,
) -> JsResult<Option<Duration>> {
    if crate::runtime_globals::run_next_ticks(ctx)? {
        return Ok(Some(Duration::ZERO));
    }
    timers::run_due(ctx, cutoff, || {
        timer_checkpoint(ctx)?;
        match stop_on_rejection {
            Some(state) => Ok(state.try_borrow()?.pending.is_empty()),
            None => Ok(true),
        }
    })
}

pub(crate) fn run_idle_tasks(ctx: &Ctx<'_>) -> JsResult<()> {
    if let Err(error) = tick_timers(ctx, None) {
        let thrown = thrown_value(ctx, error);
        println!("{}", errors::format::describe_interactive(ctx, thrown));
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
        let result = native::block_on(async {
            match delay {
                Some(delay) => tokio::select! {
                    biased;
                    result = &mut future => Some(result),
                    _ = tokio::time::sleep(delay) => None,
                },
                None => Some(future.as_mut().await),
            }
        })
        .map_err(|_| native::throw_interrupted(ctx))?;
        if let Some(result) = result {
            return Ok(result);
        }
    }
}

fn wait(ctx: &Ctx<'_>, delay: Duration) -> JsResult<()> {
    if !delay.is_zero() {
        native::sleep_for(ctx, delay)?;
    }
    Ok(())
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
    timer_failure: Option<ScriptTaskError<'js>>,
}

// Each promise and its reason belong to the owning JS context and are traced.
unsafe impl<'js> JsLifetime<'js> for ScriptState<'js> {
    type Changed<'to> = ScriptState<'to>;
}

impl<'js> Trace<'js> for ScriptState<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        for (promise, reason) in &self.pending {
            promise.trace(tracer);
            reason.trace(tracer);
        }
        if let Some(ScriptTaskError::Rejection(value) | ScriptTaskError::Callback(value)) = &self.timer_failure {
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

fn active_script<'js>(ctx: &Ctx<'js>) -> JsResult<Option<Class<'js, ScriptState<'js>>>> {
    ctx.globals().get::<_, Object>("__msh").and_then(|internals| internals.get("scriptTasks"))
}

pub(crate) fn track_rejection<'js>(ctx: Ctx<'js>, promise: Value<'js>, reason: Value<'js>, handled: bool) {
    let state = match active_script(&ctx) {
        Ok(None) => msh(&ctx).get("replRejections"),
        state => state,
    };
    if let Ok(Some(state)) = state {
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
    msh(ctx).set("replRejections", Class::instance(ctx.clone(), ScriptState::default())?)
}

pub(crate) fn report_repl_rejections(ctx: &Ctx<'_>) -> JsResult<bool> {
    let state: Class<ScriptState> = msh(ctx).get("replRejections")?;
    let reasons = std::mem::take(&mut state.try_borrow_mut()?.pending);
    let reported = !reasons.is_empty();
    for (_, reason) in reasons {
        println!("{}", errors::format::describe_interactive(ctx, reason));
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
    internals: Object<'js>,
    state: Class<'js, ScriptState<'js>>,
}

impl<'js> ScriptTasks<'js> {
    pub(crate) fn begin(ctx: &Ctx<'js>) -> JsResult<Self> {
        let internals = msh(ctx);
        let state = Class::instance(ctx.clone(), ScriptState::default())?;
        internals.set("scriptTasks", state.clone())?;
        Ok(Self { internals, state })
    }

    pub(crate) fn timer_failure(&self) -> JsResult<Option<ScriptTaskError<'js>>> {
        Ok(self.state.try_borrow()?.timer_failure.clone())
    }

    pub(crate) fn finish(self) -> Result<(), ScriptTaskError<'js>> {
        let ctx = self.internals.ctx();
        let result = self.run_until_idle(ctx);
        if let Ok(Some(failure)) = self.timer_failure() {
            return Err(failure);
        }
        match result {
            Ok(None) => Ok(()),
            Ok(Some(reason)) => Err(ScriptTaskError::Rejection(reason)),
            Err(error) => Err(ScriptTaskError::Callback(thrown_value(ctx, error))),
        }
    }

    fn run_until_idle(&self, ctx: &Ctx<'js>) -> JsResult<Option<Value<'js>>> {
        loop {
            drain_repl_jobs(ctx)?;
            if let Some(reason) = first_rejection(&self.state)? {
                return Ok(Some(reason));
            }
            if !crate::runtime_globals::has_next_ticks(ctx)? && !timers::has_referenced(ctx)? {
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
        let _ = self.internals.remove("scriptTasks").catch(self.internals.ctx());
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
        if native::interrupt_requested() {
            let error = errors::interrupted(ctx.clone()).map_err(|e| thrown_value(ctx, e))?;
            return Err(error.into_value());
        }
        if ctx.execute_pending_job() {
            continue;
        }
        let Some(delay) = tick_timers(ctx, None).map_err(|e| thrown_value(ctx, e))? else {
            let interactive =
                msh(ctx).get::<_, Object>("config").and_then(|cfg| cfg.get::<_, bool>("isTTY")).unwrap_or(false);
            if interactive && native::evaluation_in_progress() {
                let _ = native::block_on(std::future::pending::<()>());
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

pub fn sleep(ctx: &Ctx<'_>, milliseconds: f64) -> JsResult<()> {
    let delay = Duration::try_from_secs_f64(milliseconds.max(0.0) / 1000.0)
        .map_err(|_| Exception::throw_range(ctx, "Sleep duration is out of range"))?;
    let start = Instant::now();
    let active = active_script(ctx)?;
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
        native::sleep_for(ctx, next_wake)?;
    }
}

fn tick_in_script_sleep<'js>(ctx: &Ctx<'js>, state: &Class<'js, ScriptState<'js>>) -> JsResult<Option<Duration>> {
    let failure = match timer_turn(ctx, None, Some(state)) {
        Ok(delay) => match first_rejection(state)? {
            Some(reason) => ScriptTaskError::Rejection(reason),
            None => return Ok(delay),
        },
        Err(error) => ScriptTaskError::Callback(thrown_value(ctx, error)),
    };
    state.try_borrow_mut()?.timer_failure.get_or_insert(failure);
    // Stop synchronous script execution at this timer checkpoint. The CLI
    // still has the original rejection or callback exception for diagnostics.
    let stop = Exception::from_message(ctx.clone(), "Script stopped by a timer error")?.into_object().into_value();
    // The value is a fresh QuickJS Error owned by this context.
    unsafe { qjs::JS_SetUncatchableError(ctx.as_raw().as_ptr(), stop.as_raw()) };
    Err(ctx.throw(stop))
}

fn first_rejection<'js>(state: &Class<'js, ScriptState<'js>>) -> JsResult<Option<Value<'js>>> {
    Ok(state.try_borrow()?.pending.first().map(|(_, reason)| reason.clone()))
}

#[cfg(test)]
mod tests {
    use super::{msh, ScriptTaskError, ScriptTasks};
    use crate::engine::Engine;

    #[test]
    fn script_tracking_ends_on_both_exit_paths() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let tasks = ScriptTasks::begin(&ctx).unwrap();
            ctx.eval::<(), _>("Promise.reject(11);").unwrap();
            assert!(msh(&ctx).contains_key("scriptTasks").unwrap());
            drop(tasks);
            assert!(!msh(&ctx).contains_key("scriptTasks").unwrap());

            let tasks = ScriptTasks::begin(&ctx).unwrap();
            ctx.eval::<(), _>("Promise.reject(22);").unwrap();
            let Err(ScriptTaskError::Rejection(thrown)) = tasks.finish() else {
                panic!("expected an unhandled rejection");
            };
            assert_eq!(thrown.as_int(), Some(22));
            assert!(!msh(&ctx).contains_key("scriptTasks").unwrap());
        });
    }

    #[test]
    fn a_timer_rejection_stops_the_script_before_the_next_timer() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let tasks = ScriptTasks::begin(&ctx).unwrap();
            ctx.eval::<(), _>(
                r#"
                let laterCalled = false;
                let pending;
                setImmediate(() => { pending = Promise.reject(42); });
                setImmediate(() => { laterCalled = true; pending.catch(() => {}); });
                "#,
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
