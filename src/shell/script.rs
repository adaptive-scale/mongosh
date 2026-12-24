//! Non-interactive source execution and command-line error reporting.

use std::io::Write;

use rquickjs::{CatchResultExt, Ctx, Value};

use crate::{
    diagnostics, errors,
    js::thrown_value,
    runtime,
    scheduler::{self, ScriptTaskError, ScriptTasks},
};

pub(crate) fn fail<'js>(ctx: &Ctx<'js>, thrown: Value<'js>, json: bool) -> i32 {
    crate::session_log::error(ctx, &thrown, false);
    if json {
        // The script failed already, so a failed write does not change the exit code.
        let _ = writeln!(std::io::stdout().lock(), "{}", diagnostics::describe_json(ctx, thrown));
    } else {
        crate::process::write_text(&format!("{}\n", diagnostics::describe(ctx, thrown)), true);
    }
    1
}

pub(crate) fn run(ctx: &Ctx<'_>, evals: &[String], files: &[String], json: bool, connected: bool) -> i32 {
    runtime::install_interrupt_handler();
    let evaluating = runtime::Evaluating::start();
    let mut running_file = false;
    let result = run_sources(ctx, evals, files, &mut running_file);
    drop(evaluating);
    if runtime::interrupt_requested() {
        runtime::clear_interrupt();
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(b"Stopping execution...");
        let _ = out.flush();
        if running_file || connected {
            let thrown = errors::interrupted(ctx.clone())
                .map_or_else(|error| thrown_value(ctx, error), rquickjs::Object::into_value);
            return fail(ctx, thrown, json);
        }
        return 0;
    }
    match result {
        Ok(()) => 0,
        Err(Failure::Input(thrown)) => fail(ctx, thrown, json),
        Err(Failure::Task(task)) => {
            let (thrown, rejection) = match task {
                ScriptTaskError::Rejection(reason) => (reason, true),
                ScriptTaskError::Callback(thrown) => (thrown, false),
            };
            if json {
                return fail(ctx, thrown, true);
            }
            crate::session_log::error(ctx, &thrown, false);
            let diagnostic = diagnostics::script_task_error(ctx, thrown.clone(), rejection)
                .catch(ctx)
                .unwrap_or_else(|_| diagnostics::describe(ctx, thrown));
            eprintln!("{diagnostic}");
            1
        }
    }
}

enum Failure<'js> {
    Input(Value<'js>),
    Task(ScriptTaskError<'js>),
}

fn run_sources<'js>(
    ctx: &Ctx<'js>,
    evals: &[String],
    files: &[String],
    running_file: &mut bool,
) -> Result<(), Failure<'js>> {
    let input_error = |error| Failure::Input(thrown_value(ctx, error));
    let tasks = ScriptTasks::begin(ctx).map_err(input_error)?;
    let result = (|| {
        evaluate(ctx, evals, &tasks)?;
        for file in files {
            *running_file = true;
            super::commands::load_file(ctx, file).map_err(input_error)?;
        }
        Ok(())
    })();
    if let Some(failure) = tasks.uncaught().map_err(input_error)? {
        return Err(Failure::Task(failure));
    }
    result?;
    tasks.finish().map_err(Failure::Task)
}

fn evaluate<'js>(ctx: &Ctx<'js>, evals: &[String], tasks: &ScriptTasks<'js>) -> Result<(), Failure<'js>> {
    let mut last = None;
    for script in evals {
        crate::session_log::input(script);
        last = Some(
            crate::shell::evaluate::evaluate(ctx, crate::shell::evaluate::Input::Eval(script))
                .map_err(Failure::Input)?,
        );
        scheduler::drain_jobs(ctx);
        if let Some(failure) = tasks.uncaught().map_err(|error| Failure::Input(thrown_value(ctx, error)))? {
            return Err(Failure::Task(failure));
        }
    }
    if let Some(value) = last {
        super::output::print_result(ctx, value).map_err(Failure::Input)?;
    }
    Ok(())
}
