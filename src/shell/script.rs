//! Non-interactive source execution and command-line error reporting.

use rquickjs::{CatchResultExt, Ctx, Value};

use crate::{
    engine::{self, thrown_value},
    errors::format,
    scheduler,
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

pub(crate) fn run(ctx: &Ctx<'_>, evals: &[String], files: &[String], json: bool) -> i32 {
    if let Err(thrown) = evaluate(ctx, evals, files) {
        return fail(ctx, thrown, json);
    }
    match scheduler::finish_script(ctx) {
        Ok(()) => 0,
        Err(error) if json => fail(ctx, error.thrown, true),
        Err(error) => {
            let diagnostic = format::script_task_error(ctx, error.thrown.clone(), error.unhandled_rejection)
                .catch(ctx)
                .unwrap_or_else(|_| format::describe(ctx, error.thrown));
            eprintln!("{diagnostic}");
            1
        }
    }
}

fn evaluate<'js>(ctx: &Ctx<'js>, evals: &[String], files: &[String]) -> Result<(), Value<'js>> {
    scheduler::begin_script(ctx).map_err(|error| thrown_value(ctx, error))?;
    let mut last = None;
    for script in evals {
        last = Some(engine::evaluate(ctx, engine::Input::Eval(script))?);
        scheduler::drain_jobs(ctx);
    }
    if let Some(value) = last {
        super::output::print_result(ctx, value)?;
    }
    for file in files {
        super::load_file(ctx, file).map_err(|error| thrown_value(ctx, error))?;
    }
    Ok(())
}
