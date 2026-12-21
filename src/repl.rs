//! The interactive shell: line editing, history, completion and the
//! read-eval-print loop. When stdin is not a terminal the same loop reads
//! piped input instead.

use std::{
    borrow::Cow,
    io::{BufRead, Write},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

use rquickjs::{object::Accessor, Array, CatchResultExt, Context, Ctx, Function, Object, Value};
use rustyline::{
    completion::Completer,
    error::ReadlineError,
    highlight::{CmdKind, Highlighter},
    hint::Hinter,
    history::{DefaultHistory, History, SearchDirection},
    validate::Validator,
    Cmd, ColorMode, CompletionType, ConditionalEventHandler, Config, Editor, Event, EventContext, EventHandler, Helper,
    KeyEvent, Movement, RepeatCount, Word,
};

use crate::{
    describe_error, describe_error_interactive,
    engine::{self, Engine},
    lexer, native, print_result_or_nothing, shell,
};

/// Prompt shown while a statement continues on the next line.
const CONTINUATION_PROMPT: &str = "| ";

pub struct Options {
    pub quiet: bool,
    pub norc: bool,
    pub stdin_tty: bool,
}

/// True while user code is running, so Ctrl-C interrupts it instead of being
/// ignored between prompts.
static EVALUATING: AtomicBool = AtomicBool::new(false);

struct ShellHelper {
    context: Context,
    colors: bool,
}

impl Completer for ShellHelper {
    type Candidate = String;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &rustyline::Context<'_>,
    ) -> rustyline::Result<(usize, Vec<String>)> {
        let prefix = &line[..pos];
        Ok(self.context.with(|ctx| shell::interactive::complete(&ctx, prefix).catch(&ctx).unwrap_or((pos, Vec::new()))))
    }
}

impl Hinter for ShellHelper {
    type Hint = String;
}
impl Highlighter for ShellHelper {
    fn highlight<'a>(&self, line: &'a str, _: usize) -> Cow<'a, str> {
        if self.colors {
            crate::terminal_color::highlight(line)
        } else {
            Cow::Borrowed(line)
        }
    }

    fn highlight_char(&self, _: &str, _: usize, _: CmdKind) -> bool {
        self.colors
    }
}
impl Validator for ShellHelper {}
impl Helper for ShellHelper {}

struct ContinuationEof;

impl ConditionalEventHandler for ContinuationEof {
    fn handle(&self, _: &Event, _: RepeatCount, _: bool, ctx: &EventContext<'_>) -> Option<Cmd> {
        ctx.line().is_empty().then_some(Cmd::Noop)
    }
}

fn history_path() -> Option<PathBuf> {
    Some(crate::state_dir()?.join("repl_history"))
}

fn warn_history() {
    println!("\nError: Could not open history file.\nREPL session history will not be persisted.");
}

fn usable_history_path() -> Option<PathBuf> {
    let path = history_path()?;
    if path.is_dir() {
        warn_history();
        return None;
    }
    Some(path)
}

/// Like mongosh, keep commands that carry credentials out of the history.
fn is_sensitive(input: &str) -> bool {
    const WORDS: &[&str] =
        &["createUser", "auth", "updateUser", "changeUserPassword", "connect", "Mongo", "passwordPrompt"];
    if ["mongodb://", "mongodb+srv://"].into_iter().any(|scheme| {
        input.match_indices(scheme).any(|(index, _)| {
            input[index + scheme.len()..]
                .split(|c: char| c.is_whitespace() || matches!(c, '/' | '?' | '\'' | '"'))
                .next()
                .is_some_and(|authority| authority.contains('@'))
        })
    }) {
        return true;
    }
    WORDS.iter().any(|word| {
        input.match_indices(word).any(|(at, _)| {
            let before = input[..at].chars().next_back();
            let after = input[at + word.len()..].chars().next();
            let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
            boundary(before) && boundary(after)
        })
    })
}

fn import_mongosh_history(
    editor: &mut Editor<ShellHelper, DefaultHistory>,
    path: &std::path::Path,
) -> rustyline::Result<()> {
    let Some(dir) = crate::mongosh_state_dir() else { return Ok(()) };
    let source = dir.join("mongosh_repl_history");
    if !source.is_file() {
        return Ok(());
    }
    let contents = std::fs::read(&source)?;
    // Mongosh stores a newest-first plain-text list. Rustyline inserts
    // oldest-first and applies the configured limit as it goes.
    for entry in String::from_utf8_lossy(&contents).lines().rev() {
        if !is_sensitive(entry) {
            editor.add_history_entry(entry)?;
        }
    }
    editor.save_history(path)
}

fn prompt(engine: &Engine) -> String {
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
                        println!("Expression assignment to {name} now disabled.");
                        slot.set("assigned", true)?;
                    }
                    slot.set("value", value)
                })
                .enumerable()
                .configurable(),
        )?;
    }
    internals.set("replHistory", Array::new(ctx.clone())?)?;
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

fn configured_history_length(engine: &Engine) -> usize {
    engine.context().with(|ctx| {
        let length = (|| {
            let config: Object = engine::msh(&ctx).get("config")?;
            let user: Object = config.get("user")?;
            user.get::<_, Value>("historyLength")
        })()
        .catch(&ctx)
        .ok()
        .and_then(|value| value.as_number())
        .unwrap_or(1000.0);
        if length.is_nan() {
            usize::MAX
        } else {
            length as usize
        }
    })
}

fn snapshot_history(engine: &Engine, history: &DefaultHistory) {
    engine.context().with(|ctx| {
        let result = (|| {
            let entries = Array::new(ctx.clone())?;
            // The reference excludes the current input, which is the newest entry.
            for entry in (0..history.len().saturating_sub(1))
                .filter_map(|index| history.get(index, SearchDirection::Forward).ok().flatten())
                .filter(|entry| !is_sensitive(&entry.entry))
            {
                let line = entry.entry.lines().map(str::trim).collect::<Vec<_>>().join(" ");
                entries.set(entries.len(), line)?;
            }
            engine::msh(&ctx).set("replHistory", entries)
        })();
        let _ = result.catch(&ctx);
    });
}

/// Evaluate one complete input and print its result or error. Returns false
/// when nothing was printed.
fn eval_and_print(engine: &Engine, input: &str) -> bool {
    native::clear_interrupt();
    EVALUATING.store(true, Ordering::SeqCst);
    let printed = engine.context().with(|ctx| {
        let outcome = engine::eval_input(&ctx, input, "REPL").and_then(|value| {
            let _ = update_repl_slot(&ctx, "replResult", value.clone()).catch(&ctx);
            let printed = print_result_or_nothing(&ctx, value)?;
            loop {
                while ctx.execute_pending_job() {}
                match crate::runtime_globals::run_next_ticks(&ctx) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(error) => return Err(engine::thrown_value(&ctx, error)),
                }
            }
            Ok(printed)
        });
        EVALUATING.store(false, Ordering::SeqCst);
        let printed = match outcome {
            Ok(printed) => printed,
            Err(thrown) => {
                if native::interrupt_requested() {
                    println!("Stopping execution...");
                } else {
                    let thrown = crate::errors::format::normalize(&ctx, thrown.clone())
                        .catch(&ctx)
                        .map(Object::into_value)
                        .unwrap_or(thrown);
                    let _ = update_repl_slot(&ctx, "replError", thrown.clone()).catch(&ctx);
                    println!("{}", describe_error_interactive(&ctx, thrown));
                }
                true
            }
        };
        // Run anything the evaluation left on the job queue.
        while ctx.execute_pending_job() {}
        printed
    });
    EVALUATING.store(false, Ordering::SeqCst);
    native::clear_interrupt();
    let _ = std::io::stdout().flush();
    printed
}

fn install_interrupt_handler() {
    let runtime = native::runtime();
    let _guard = runtime.enter();
    // Install our handler before the editor saves and replaces the terminal
    // handlers. Otherwise the editor can restore the default SIGINT action.
    #[cfg(unix)]
    let listener = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());
    #[cfg(windows)]
    let listener = tokio::signal::windows::ctrl_c();
    let Ok(mut listener) = listener else { return };
    runtime.spawn(async move {
        while listener.recv().await.is_some() {
            if EVALUATING.load(Ordering::SeqCst) {
                native::request_interrupt();
            }
        }
    });
}

fn startup(engine: &Engine, options: &Options) {
    engine.context().with(|ctx| {
        if !options.quiet {
            if let Ok(banner) = shell::interactive::banner(&ctx).catch(&ctx) {
                if !banner.is_empty() {
                    println!("{banner}");
                }
            }
        }
        if !options.norc {
            if let Some(rc) = crate::home_dir().map(|home| home.join(".mongoshrc.js")).filter(|p| p.exists()) {
                if rc.is_dir() {
                    println!(
                        "Error while running ~/.mongoshrc.js:\n\rError: EISDIR: illegal operation on a directory, read"
                    );
                    return;
                }
                let path = rc.to_string_lossy().into_owned();
                if let Err(error) = shell::load_file(&ctx, &path) {
                    println!("Error while running ~/.mongoshrc.js:");
                    println!("{}", describe_error(&ctx, engine::thrown_value(&ctx, error)));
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
    startup(engine, &options);
    if options.stdin_tty {
        run_terminal(engine)
    } else {
        run_piped(engine)
    }
}

fn run_terminal(engine: &Engine) -> i32 {
    install_interrupt_handler();

    let colors = engine.context().with(|ctx| {
        engine::msh(&ctx).get::<_, Object>("config").and_then(|config| config.get::<_, bool>("colors")).unwrap_or(false)
    });
    let config = match Config::builder()
        .color_mode(if colors { ColorMode::Forced } else { ColorMode::Disabled })
        .completion_type(CompletionType::List)
        .history_ignore_dups(true)
        .and_then(|b| b.max_history_size(configured_history_length(engine)))
    {
        Ok(builder) => builder.auto_add_history(false).build(),
        Err(_) => Config::default(),
    };
    let mut editor: Editor<ShellHelper, DefaultHistory> = match Editor::with_config(config) {
        Ok(editor) => editor,
        Err(err) => {
            eprintln!("mongo-sh: cannot start the line editor: {err}");
            return 1;
        }
    };
    editor.set_helper(Some(ShellHelper { context: engine.context().clone(), colors }));
    editor.bind_sequence(KeyEvent::ctrl('W'), Cmd::Kill(Movement::BackwardWord(1, Word::Vi)));
    let mut history = usable_history_path();
    if let Some(path) = &history {
        match editor.load_history(path) {
            Ok(()) => {}
            Err(ReadlineError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                if import_mongosh_history(&mut editor, path).is_err() {
                    warn_history();
                    history = None;
                }
            }
            Err(_) => {
                warn_history();
                history = None;
            }
        }
    }

    let mut interrupted_once = false;
    'repl: loop {
        let mut input = match editor.readline(&prompt(engine)) {
            Ok(line) => line,
            Err(ReadlineError::Interrupted) => {
                if interrupted_once {
                    break;
                }
                interrupted_once = true;
                println!("(To exit, press Ctrl+C again or Ctrl+D or type .exit)");
                continue;
            }
            Err(ReadlineError::Eof) => break,
            Err(err) => {
                eprintln!("mongo-sh: {err}");
                break;
            }
        };
        interrupted_once = false;
        if input.trim().is_empty() {
            eval_and_print(engine, &input);
            continue;
        }

        // Keep reading while brackets, templates or comments are open.
        while !shell::is_direct_command(&input) && lexer::is_incomplete(&input) {
            let eof = KeyEvent::ctrl('D');
            editor.bind_sequence(eof, EventHandler::Conditional(Box::new(ContinuationEof)));
            let continuation = editor.readline(CONTINUATION_PROMPT);
            editor.unbind_sequence(eof);
            match continuation {
                Ok(more) => {
                    input.push('\n');
                    input.push_str(&more);
                }
                Err(ReadlineError::Interrupted) => continue 'repl,
                Err(ReadlineError::Eof) => break 'repl,
                Err(err) => {
                    eprintln!("mongo-sh: {err}");
                    break 'repl;
                }
            }
        }

        let limit = configured_history_length(engine);
        if limit > 0 && !is_sensitive(&input) {
            // A lower limit applies as new entries are added without clearing
            // commands that are already available for recall in this session.
            let max_len = limit.max(editor.history().len());
            let _ = editor.history_mut().set_max_len(max_len);
            let _ = editor.add_history_entry(input.as_str());
            if history.as_ref().is_some_and(|path| editor.save_history(path).is_err()) {
                warn_history();
                history = None;
            }
        }
        if matches!(input.trim().trim_end_matches(';'), ".exit" | ".quit") {
            break;
        }
        snapshot_history(engine, editor.history());
        eval_and_print(engine, &input);
    }
    0
}

/// Non-interactive stdin: evaluate the piped input statement by statement.
/// Nothing echoes the input, so the transcript is the prompt followed by each
/// result, with a bare newline where a statement has no value -- the same
/// shape mongosh produces.
fn run_piped(engine: &Engine) -> i32 {
    usable_history_path();
    let stdin = std::io::stdin();
    let mut pending = String::new();
    let mut continuation_lines = 0;
    let mut out = std::io::stdout();
    let mut run = |input: &str, continuation_lines: usize| {
        print!("{}{}", prompt(engine), CONTINUATION_PROMPT.repeat(continuation_lines));
        let _ = out.flush();
        if !eval_and_print(engine, input) {
            println!();
        }
    };
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if pending.is_empty() {
            pending = line;
        } else {
            pending.push('\n');
            pending.push_str(&line);
            continuation_lines += 1;
        }
        if !shell::is_direct_command(&pending) && lexer::is_incomplete(&pending) {
            continue;
        }
        let input = std::mem::take(&mut pending);
        run(&input, std::mem::take(&mut continuation_lines));
    }
    print!("{}", prompt(engine));
    if !pending.is_empty() {
        print!("{}", CONTINUATION_PROMPT.repeat(continuation_lines + 1));
    }
    let _ = std::io::stdout().flush();
    0
}
