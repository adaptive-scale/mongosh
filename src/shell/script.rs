//! Non-interactive source execution and command-line error reporting.

use std::io::Write;

use rquickjs::{CatchResultExt, Ctx, Value};

use crate::{
    engine::{self, thrown_value},
    errors::{self, format},
    native, scheduler,
};

pub(crate) fn fail<'js>(ctx: &Ctx<'js>, thrown: Value<'js>, json: bool) -> i32 {
    if json {
        let text = format::json(ctx.clone(), thrown).catch(ctx).unwrap_or_default();
        println!("{text}");
    } else {
        eprintln!("{}", format::describe(ctx, thrown));
    }
    1
}

pub(crate) fn run(ctx: &Ctx<'_>, evals: &[String], files: &[String], json: bool, connected: bool) -> i32 {
    native::install_interrupt_handler();
    let evaluating = native::Evaluating::start();
    let mut running_file = false;
    let result = evaluate(ctx, evals).and_then(|()| {
        for file in files {
            running_file = true;
            super::load_file(ctx, file).map_err(|error| thrown_value(ctx, error))?;
        }
        Ok(scheduler::finish_script(ctx))
    });
    drop(evaluating);
    if native::interrupt_requested() {
        native::clear_interrupt();
        print!("Stopping execution...");
        let _ = std::io::stdout().flush();
        if running_file || connected {
            let thrown = errors::interrupted(ctx.clone())
                .map(|error| error.into_value())
                .unwrap_or_else(|error| thrown_value(ctx, error));
            return fail(ctx, thrown, json);
        }
        return 0;
    }
    match result {
        Err(thrown) => fail(ctx, thrown, json),
        Ok(Ok(())) => 0,
        Ok(Err(error)) if json => fail(ctx, error.thrown, true),
        Ok(Err(error)) => {
            let diagnostic = format::script_task_error(ctx, error.thrown.clone(), error.unhandled_rejection)
                .catch(ctx)
                .unwrap_or_else(|_| format::describe(ctx, error.thrown));
            eprintln!("{diagnostic}");
            1
        }
    }
}

fn evaluate<'js>(ctx: &Ctx<'js>, evals: &[String]) -> Result<(), Value<'js>> {
    scheduler::begin_script(ctx).map_err(|error| thrown_value(ctx, error))?;
    let mut last = None;
    for script in evals {
        last = Some(engine::evaluate(ctx, engine::Input::Eval(script))?);
        scheduler::drain_jobs(ctx);
    }
    if let Some(value) = last {
        super::output::print_result(ctx, value)?;
    }
    Ok(())
}
