//! QuickJS jobs, timers and rejection handling for the shell's execution modes.

use std::{
    future::Future,
    time::{Duration, Instant},
};

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    CatchResultExt, Class, Constructor, Ctx, Exception, JsLifetime, Object, Promise, Result as JsResult, Value,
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
    timers::tick_until(ctx, cutoff, || {
        timer_checkpoint(ctx)?;
        Ok(true)
    })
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
struct PendingRejections<'js>(Vec<(Value<'js>, Value<'js>)>);

// Each promise and its reason belong to the owning JS context and are traced.
unsafe impl<'js> JsLifetime<'js> for PendingRejections<'js> {
    type Changed<'to> = PendingRejections<'to>;
}

impl<'js> Trace<'js> for PendingRejections<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        for (promise, reason) in &self.0 {
            promise.trace(tracer);
            reason.trace(tracer);
        }
    }
}

impl<'js> JsClass<'js> for PendingRejections<'js> {
    const NAME: &'static str = "PendingRejections";
    type Mutable = Writable;

    fn constructor(_: &Ctx<'js>) -> rquickjs::Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

pub(crate) fn track_rejection<'js>(ctx: Ctx<'js>, promise: Value<'js>, reason: Value<'js>, handled: bool) {
    let state = ctx
        .globals()
        .get::<_, Object>("__msh")
        .and_then(|internals| internals.get::<_, Option<Class<'js, PendingRejections<'js>>>>("scriptRejections"));
    if let Ok(Some(state)) = state {
        if let Ok(mut state) = state.try_borrow_mut() {
            if handled {
                state.0.retain(|(pending, _)| pending != &promise);
            } else {
                state.0.push((promise, reason));
            }
        }
    }
}

pub(crate) enum ScriptTaskError<'js> {
    Rejection(Value<'js>),
    Callback(Value<'js>),
}

/// Owns the script's rejection tracker across evaluation and timer draining.
/// The host callback can see it only while this scope is alive.
pub(crate) struct ScriptTasks<'js> {
    internals: Object<'js>,
    state: Class<'js, PendingRejections<'js>>,
}

impl<'js> ScriptTasks<'js> {
    pub(crate) fn begin(ctx: &Ctx<'js>) -> JsResult<Self> {
        let internals = msh(ctx);
        let state = Class::instance(ctx.clone(), PendingRejections::default())?;
        internals.set("scriptRejections", state.clone())?;
        Ok(Self { internals, state })
    }

    pub(crate) fn finish(self) -> Result<(), ScriptTaskError<'js>> {
        let ctx = self.internals.ctx();
        match self.run_until_idle(ctx) {
            Ok(None) => Ok(()),
            Ok(Some(reason)) => Err(ScriptTaskError::Rejection(reason)),
            Err(error) => Err(ScriptTaskError::Callback(thrown_value(ctx, error))),
        }
    }

    fn run_until_idle(&self, ctx: &Ctx<'js>) -> JsResult<Option<Value<'js>>> {
        loop {
            drain_repl_jobs(ctx)?;
            if let Some((_, reason)) = self.state.try_borrow()?.0.first() {
                return Ok(Some(reason.clone()));
            }
            if !timers::has_referenced(ctx)? {
                return Ok(None);
            }
            if let Some(delay) = timers::tick_until(ctx, None, || {
                timer_checkpoint(ctx)?;
                Ok(self.state.try_borrow()?.0.is_empty())
            })? {
                wait(ctx, delay)?;
            }
        }
    }
}

impl Drop for ScriptTasks<'_> {
    fn drop(&mut self) {
        let _ = self.internals.remove("scriptRejections").catch(self.internals.ctx());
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
    loop {
        drain_jobs(ctx);
        let next_timer = tick_timers(ctx, None)?;
        let remaining = delay.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            drain_jobs(ctx);
            return Ok(());
        }
        let next_wake = next_timer.map_or(remaining, |next| next.min(remaining));
        native::sleep_for(ctx, next_wake)?;
    }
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
            assert!(msh(&ctx).contains_key("scriptRejections").unwrap());
            drop(tasks);
            assert!(!msh(&ctx).contains_key("scriptRejections").unwrap());

            let tasks = ScriptTasks::begin(&ctx).unwrap();
            ctx.eval::<(), _>("Promise.reject(22);").unwrap();
            let Err(ScriptTaskError::Rejection(thrown)) = tasks.finish() else {
                panic!("expected an unhandled rejection");
            };
            assert_eq!(thrown.as_int(), Some(22));
            assert!(!msh(&ctx).contains_key("scriptRejections").unwrap());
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
