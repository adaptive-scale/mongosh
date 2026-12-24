//! Exceptions and rejections that no JavaScript caller receives.

use std::{cell::RefCell, time::Duration};

use rquickjs::{
    class::{Trace, Tracer},
    qjs, Class, Ctx, Exception, Result as JsResult, Value,
};

use super::{drain_repl_jobs, pending, ticks, timer_turn, timers, wait};
use crate::{
    diagnostics,
    js::{self, install, js_state, native_class, thrown_value},
    process,
};

#[derive(Default)]
pub(super) struct ScriptState<'js> {
    pending: Vec<(Value<'js>, Value<'js>)>,
    // An exception from a timer or a microtask.
    uncaught: Option<ScriptTaskError<'js>>,
}

impl<'js> ScriptState<'js> {
    pub(super) fn first_failure(&self) -> Option<ScriptTaskError<'js>> {
        let rejection = || self.pending.first().map(|(_, reason)| ScriptTaskError::Rejection(reason.clone()));
        self.uncaught.clone().or_else(rejection)
    }
}

native_class!(ScriptState, Writable);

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

/// The rejection trackers of a running script and of the REPL.
#[derive(Default)]
struct Trackers<'js> {
    script: RefCell<Option<Class<'js, ScriptState<'js>>>>,
    repl: RefCell<Option<Class<'js, ScriptState<'js>>>>,
}

js_state!(Trackers);

pub(super) fn register(ctx: &Ctx<'_>) -> JsResult<()> {
    install(ctx, Trackers::default())
}

/// The tracker of the running script, if there is one.
pub(super) fn running_script<'js>(ctx: &Ctx<'js>) -> Option<Class<'js, ScriptState<'js>>> {
    js::state::<Trackers>(ctx).script.borrow().clone()
}

/// The tracker of the running script, or of the REPL.
fn failure_tracker<'js>(ctx: &Ctx<'js>) -> Option<Class<'js, ScriptState<'js>>> {
    let trackers = js::try_state::<Trackers>(ctx)?;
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
    js::state::<Trackers>(ctx).repl.replace(Some(state));
    Ok(())
}

pub(crate) fn report_repl_rejections(ctx: &Ctx<'_>) -> JsResult<bool> {
    let state = js::state::<Trackers>(ctx).repl.borrow().clone();
    let Some(state) = state else { return Ok(false) };
    let ScriptState { pending, uncaught } = std::mem::take(&mut *state.try_borrow_mut()?);
    let uncaught = uncaught.map(|(ScriptTaskError::Rejection(thrown) | ScriptTaskError::Callback(thrown))| thrown);
    let reported = uncaught.is_some() || !pending.is_empty();
    for reason in uncaught.into_iter().chain(pending.into_iter().map(|(_, reason)| reason)) {
        process::print_line!("{}", diagnostics::describe_interactive(ctx, reason));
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
        js::state::<Trackers>(ctx).script.replace(Some(state.clone()));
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
        js::state::<Trackers>(&self.ctx).script.take();
    }
}

/// Run the due timers while a script sleeps. A failure stops the script.
pub(super) fn tick_in_script_sleep<'js>(
    ctx: &Ctx<'js>,
    state: &Class<'js, ScriptState<'js>>,
) -> JsResult<Option<Duration>> {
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
