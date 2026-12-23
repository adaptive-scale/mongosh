//! Shared read-eval-print loop state and shell startup.

use std::{cell::RefCell, io::Write};

use rquickjs::{object::Accessor, CatchResultExt, Ctx, Function, Object, Value};

use crate::{
    diagnostics,
    engine::Engine,
    js::{install, js_state},
    lexer, process, runtime, session_log, shell,
};

mod history;
mod input;
mod pipe;
mod redaction;
mod terminal;

pub(crate) use redaction::{is_sensitive, redact};

/// Prompt shown while a statement continues on the next line.
const CONTINUATION_PROMPT: &str = "| ";

pub(crate) struct Options {
    pub quiet: bool,
    pub norc: bool,
    pub stdin_tty: bool,
}

fn prompt(engine: &Engine) -> String {
    // A custom prompt() can run for any time, so let Ctrl+C stop it.
    let _evaluating = runtime::Evaluating::start();
    engine.context().with(|ctx| shell::prompt::prompt(&ctx))
}

/// `_` or `_error`, which stops following the results once a script assigns it.
struct Slot<'js> {
    value: Value<'js>,
    assigned: bool,
}

struct ReplState<'js> {
    result: RefCell<Slot<'js>>,
    error: RefCell<Slot<'js>>,
    history: RefCell<Vec<String>>,
    sources: RefCell<Vec<String>>,
}

js_state!(Slot, ReplState);

impl<'js> Slot<'js> {
    fn new(ctx: &Ctx<'js>) -> RefCell<Self> {
        RefCell::new(Self { value: Value::new_undefined(ctx.clone()), assigned: false })
    }

    fn update(slot: &RefCell<Self>, value: Value<'js>) {
        let mut slot = slot.borrow_mut();
        if !slot.assigned {
            slot.value = value;
        }
    }
}

fn install_repl_globals<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<()> {
    install(
        ctx,
        ReplState {
            result: Slot::new(ctx),
            error: Slot::new(ctx),
            history: RefCell::default(),
            sources: RefCell::default(),
        },
    )?;
    type Select = for<'a, 'js> fn(&'a ReplState<'js>) -> &'a RefCell<Slot<'js>>;
    let slots: [(&str, Select); 2] = [("_", |state| &state.result), ("_error", |state| &state.error)];
    for (name, slot) in slots {
        ctx.globals().prop(
            name,
            Accessor::from(move |ctx: Ctx<'js>| slot(&crate::js::state::<ReplState>(&ctx)).borrow().value.clone())
                .set(move |ctx: Ctx<'js>, value: Value<'js>| {
                    let state = crate::js::state::<ReplState>(&ctx);
                    let previous = slot(&state).replace(Slot { value, assigned: true });
                    if !previous.assigned {
                        process::print_line!("Expression assignment to {name} now disabled.");
                    }
                })
                .enumerable()
                .configurable(),
        )?;
    }
    crate::scheduler::install_repl_rejection_tracker(ctx)?;
    ctx.globals().set(
        "history",
        Function::new(ctx.clone(), |ctx: Ctx<'js>| crate::js::state::<ReplState>(&ctx).history.borrow().clone())?,
    )
}

/// Evaluate one complete input and print its result or error. Returns false
/// when nothing was printed.
fn eval_and_print(engine: &Engine, input: &str, scan: Option<lexer::Scan>) -> bool {
    let evaluating = runtime::Evaluating::start();
    let printed = engine.context().with(|ctx| {
        if let Some(result) = dot_command(&ctx, input) {
            return result.unwrap_or_else(|error| {
                let thrown = crate::js::thrown_value(&ctx, error);
                process::print_line!("{}", diagnostics::describe_interactive(&ctx, thrown));
                true
            });
        }
        if !input.trim().is_empty() {
            crate::js::state::<ReplState>(&ctx).sources.borrow_mut().push(input.to_owned());
        }
        session_log::input(input);
        let outcome = shell::evaluate::evaluate(&ctx, shell::evaluate::Input::Repl(input, scan)).and_then(|value| {
            Slot::update(&crate::js::state::<ReplState>(&ctx).result, value.clone());
            let printed = shell::output::print_result(&ctx, value)?;
            crate::scheduler::drain_repl_jobs(&ctx).map_err(|error| crate::js::thrown_value(&ctx, error))?;
            Ok(printed)
        });
        drop(evaluating);
        let printed = match outcome {
            Ok(printed) => printed,
            Err(thrown) => {
                if runtime::interrupt_requested() {
                    process::print_line!("Stopping execution...");
                } else {
                    let thrown = diagnostics::normalize(&ctx, thrown.clone())
                        .catch(&ctx)
                        .map(Object::into_value)
                        .unwrap_or(thrown);
                    let _ = crate::snippets::advise(&ctx, &thrown).catch(&ctx);
                    session_log::error(&ctx, &thrown, true);
                    Slot::update(&crate::js::state::<ReplState>(&ctx).error, thrown.clone());
                    process::print_line!("{}", diagnostics::describe_interactive(&ctx, thrown));
                }
                true
            }
        };
        // Run anything the evaluation left on the job queue.
        crate::scheduler::drain_jobs(&ctx);
        printed
    });
    runtime::clear_interrupt();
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
            process::print_line!(".break   Sometimes you get stuck, this gets you out\n.clear\n.exit    Exit the REPL\n.help    Print this help message\n.load    Load JS from a file into the REPL session\n.save    Save all evaluated commands in this REPL session to a file\n\nPress Ctrl+C to abort current expression, Ctrl+D to exit the REPL");
            Ok(true)
        }
        "break" | "clear" => Ok(true),
        "load" => {
            if shell::commands::load_file(ctx, args).catch(ctx).is_err() {
                process::print_line!("Failed to load: {args}");
            }
            Ok(true)
        }
        "save" => {
            let source = crate::js::state::<ReplState>(ctx).sources.borrow().join("\n");
            match std::fs::write(args, format!("{source}\n")) {
                Ok(()) => process::print_line!("Session saved to: {args}"),
                Err(_) => process::print_line!("Failed to save: {args}"),
            }
            Ok(true)
        }
        _ => {
            process::print_line!("Invalid REPL keyword");
            Ok(true)
        }
    })
}

fn startup(engine: &Engine, options: &Options) {
    engine.context().with(|ctx| {
        if !options.quiet {
            process::print_line!("{}", shell::banner::banner(&ctx));
            if options.stdin_tty {
                crate::updates::check(&ctx);
            }
        }
        if let Err(error) = crate::snippets::autoload(&ctx) {
            process::print_line!("Error while loading snippets:");
            process::print_line!("{}", diagnostics::describe(&ctx, crate::js::thrown_value(&ctx, error)));
        }
        if !options.norc {
            if let Some(rc) =
                crate::state_file::home_directory().map(|home| home.join(".mongoshrc.js")).filter(|p| p.exists())
            {
                if rc.is_dir() {
                    process::print_line!(
                        "Error while running ~/.mongoshrc.js:\n\rError: EISDIR: illegal operation on a directory, read"
                    );
                    return;
                }
                session_log::event(session_log::Event::LoadStartupFile, None);
                let path = rc.to_string_lossy().into_owned();
                if let Err(error) = shell::commands::load_file(&ctx, &path) {
                    process::print_line!("Error while running ~/.mongoshrc.js:");
                    process::print_line!("{}", diagnostics::describe(&ctx, crate::js::thrown_value(&ctx, error)));
                }
            }
        }
    });
    let _ = std::io::stdout().flush();
}

pub(crate) fn run(engine: &Engine, options: Options) -> i32 {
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
    session_log::event(session_log::Event::StartRepl, None);
    if options.stdin_tty {
        terminal::run(engine)
    } else {
        pipe::run(engine)
    }
}
