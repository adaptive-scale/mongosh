//! Shared read-eval-print loop state and shell startup.

use std::io::Write;

use rquickjs::{object::Accessor, Array, CatchResultExt, Ctx, Function, Object, Value};

use crate::{
    engine::{self, Engine},
    lexer, native, shell,
};

mod history;
mod input;
mod pipe;
mod redaction;
mod terminal;

/// Prompt shown while a statement continues on the next line.
const CONTINUATION_PROMPT: &str = "| ";

pub struct Options {
    pub quiet: bool,
    pub norc: bool,
    pub stdin_tty: bool,
}

fn prompt(engine: &Engine) -> String {
    // A custom prompt() can run for any time, so let Ctrl+C stop it.
    let _evaluating = native::Evaluating::start();
    engine.context().with(|ctx| shell::interactive::prompt(&ctx).catch(&ctx).unwrap_or_else(|_| "> ".to_string()))
}

fn install_repl_globals<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<()> {
    let internals = engine::msh(ctx);
    for (name, state) in [("_", "replResult"), ("_error", "replError")] {
        let slot = crate::js::object!(ctx; "value" => Value::new_undefined(ctx.clone()), "assigned" => false);
        internals.set(state, slot)?;
        ctx.globals().prop(
            name,
            Accessor::from(move |ctx: Ctx<'js>| engine::msh(&ctx).get::<_, Object>(state)?.get::<_, Value>("value"))
                .set(move |ctx: Ctx<'js>, value: Value<'js>| {
                    let slot: Object = engine::msh(&ctx).get(state)?;
                    if !slot.get::<_, bool>("assigned")? {
                        native::print_line!("Expression assignment to {name} now disabled.");
                        slot.set("assigned", true)?;
                    }
                    slot.set("value", value)
                })
                .enumerable()
                .configurable(),
        )?;
    }
    internals.set("replHistory", Array::new(ctx.clone())?)?;
    internals.set("replSources", Array::new(ctx.clone())?)?;
    crate::scheduler::install_repl_rejection_tracker(ctx)?;
    ctx.globals().set(
        "history",
        Function::new(ctx.clone(), |ctx: Ctx<'js>| {
            let history: Array = engine::msh(&ctx).get("replHistory")?;
            crate::js::call::<Array>(history.as_object(), "slice", ())
        })?,
    )
}

fn update_repl_slot<'js>(ctx: &Ctx<'js>, name: &str, value: Value<'js>) -> rquickjs::Result<()> {
    let slot: Object = engine::msh(ctx).get(name)?;
    if !slot.get::<_, bool>("assigned")? {
        slot.set("value", value)?;
    }
    Ok(())
}

/// Evaluate one complete input and print its result or error. Returns false
/// when nothing was printed.
fn eval_and_print(engine: &Engine, input: &str, scan: Option<lexer::Scan>) -> bool {
    let evaluating = native::Evaluating::start();
    let printed = engine.context().with(|ctx| {
        if let Some(result) = dot_command(&ctx, input) {
            return result.unwrap_or_else(|error| {
                let thrown = engine::thrown_value(&ctx, error);
                native::print_line!("{}", crate::errors::format::describe_interactive(&ctx, thrown));
                true
            });
        }
        if !input.trim().is_empty() {
            let _ = engine::msh(&ctx)
                .get::<_, Array>("replSources")
                .and_then(|sources| sources.set(sources.len(), input))
                .catch(&ctx);
        }
        let outcome = engine::evaluate(&ctx, engine::Input::Repl(input, scan)).and_then(|value| {
            let _ = update_repl_slot(&ctx, "replResult", value.clone()).catch(&ctx);
            let printed = shell::output::print_result(&ctx, value)?;
            crate::scheduler::drain_repl_jobs(&ctx).map_err(|error| engine::thrown_value(&ctx, error))?;
            Ok(printed)
        });
        drop(evaluating);
        let printed = match outcome {
            Ok(printed) => printed,
            Err(thrown) => {
                if native::interrupt_requested() {
                    native::print_line!("Stopping execution...");
                } else {
                    let thrown = crate::errors::format::normalize(&ctx, thrown.clone())
                        .catch(&ctx)
                        .map(Object::into_value)
                        .unwrap_or(thrown);
                    let _ = update_repl_slot(&ctx, "replError", thrown.clone()).catch(&ctx);
                    native::print_line!("{}", crate::errors::format::describe_interactive(&ctx, thrown));
                }
                true
            }
        };
        // Run anything the evaluation left on the job queue.
        crate::scheduler::drain_jobs(&ctx);
        printed
    });
    native::clear_interrupt();
    let _ = std::io::stdout().flush();
    printed
}

fn dot_command(ctx: &Ctx<'_>, source: &str) -> Option<rquickjs::Result<bool>> {
    let command = source.trim().strip_prefix('.')?;
    if !command.starts_with(|ch: char| ch.is_ascii_alphabetic()) {
        return None;
    }
    let (name, args) =
        command.split_once(char::is_whitespace).map_or((command, ""), |(name, args)| (name, args.trim()));
    Some(match name {
        "help" => {
            native::print_line!(".break   Sometimes you get stuck, this gets you out\n.clear\n.exit    Exit the REPL\n.help    Print this help message\n.load    Load JS from a file into the REPL session\n.save    Save all evaluated commands in this REPL session to a file\n\nPress Ctrl+C to abort current expression, Ctrl+D to exit the REPL");
            Ok(true)
        }
        "break" | "clear" => Ok(true),
        "load" => {
            if shell::load_file(ctx, args).catch(ctx).is_err() {
                native::print_line!("Failed to load: {args}");
            }
            Ok(true)
        }
        "save" => (|| {
            let source = engine::msh(ctx)
                .get::<_, Array>("replSources")?
                .iter::<String>()
                .collect::<rquickjs::Result<Vec<_>>>()?
                .join("\n");
            match std::fs::write(args, format!("{source}\n")) {
                Ok(()) => native::print_line!("Session saved to: {args}"),
                Err(_) => native::print_line!("Failed to save: {args}"),
            }
            Ok(true)
        })(),
        _ => {
            native::print_line!("Invalid REPL keyword");
            Ok(true)
        }
    })
}

fn startup(engine: &Engine, options: &Options) {
    engine.context().with(|ctx| {
        if !options.quiet {
            if let Ok(banner) = shell::interactive::banner(&ctx).catch(&ctx) {
                if !banner.is_empty() {
                    native::print_line!("{banner}");
                }
            }
        }
        if !options.norc {
            if let Some(rc) =
                crate::state_file::home_directory().map(|home| home.join(".mongoshrc.js")).filter(|p| p.exists())
            {
                if rc.is_dir() {
                    native::print_line!(
                        "Error while running ~/.mongoshrc.js:\n\rError: EISDIR: illegal operation on a directory, read"
                    );
                    return;
                }
                let path = rc.to_string_lossy().into_owned();
                if let Err(error) = shell::load_file(&ctx, &path) {
                    native::print_line!("Error while running ~/.mongoshrc.js:");
                    native::print_line!("{}", crate::errors::format::describe(&ctx, engine::thrown_value(&ctx, error)));
                }
            }
        }
    });
    let _ = std::io::stdout().flush();
}

pub fn run(engine: &Engine, options: Options) -> i32 {
    if let Err(error) =
        engine.context().with(|ctx| install_repl_globals(&ctx).catch(&ctx).map_err(|error| error.to_string()))
    {
        eprintln!("mongo-sh: cannot initialize REPL state: {error}");
        return 1;
    }
    if !options.stdin_tty {
        history::prepare_piped_history(engine);
    }
    startup(engine, &options);
    if options.stdin_tty {
        terminal::run(engine)
    } else {
        pipe::run(engine)
    }
}
