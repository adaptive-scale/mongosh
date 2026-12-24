//! QuickJS jobs, timers and rejection handling for the shell's execution modes.

use std::{
    cell::Cell,
    future::Future,
    time::{Duration, Instant},
};

use rquickjs::{qjs, Class, Ctx, Exception, Object, Promise, Result as JsResult, Value};

use crate::{errors, js::thrown_value, process, runtime};

pub(crate) mod pending;
mod ticks;
pub(crate) mod timers;
mod tracking;
pub(crate) use ticks::next_tick;
pub(crate) use tracking::{
    install_repl_rejection_tracker, report_repl_rejections, track_rejection, track_uncaught, ScriptTaskError,
    ScriptTasks,
};
use tracking::{running_script, tick_in_script_sleep, ScriptState};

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

pub(crate) fn register(ctx: &Ctx<'_>) -> JsResult<()> {
    ticks::register(ctx)?;
    pending::register(ctx)?;
    tracking::register(ctx)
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
    let active = running_script(ctx);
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
