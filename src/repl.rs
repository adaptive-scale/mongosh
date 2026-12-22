//! The interactive shell: line editing, history, completion and the
//! read-eval-print loop. When stdin is not a terminal the same loop reads
//! piped input instead.

use std::{
    borrow::Cow,
    io::{BufRead, Write},
};

use rquickjs::{object::Accessor, Array, CatchResultExt, Context, Ctx, Function, Object, Value};
use rustyline::{
    completion::Completer,
    error::ReadlineError,
    highlight::{CmdKind, Highlighter},
    hint::Hinter,
    history::{DefaultHistory, History},
    validate::Validator,
    Cmd, ColorMode, CompletionType, ConditionalEventHandler, Config, Editor, Event, EventContext, EventHandler, Helper,
    KeyEvent, Movement, RepeatCount, Word,
};

use crate::{
    engine::{self, Engine},
    lexer, native, shell,
};

mod history;
use history::{
    configured_history_length, import_mongosh_history, is_sensitive, prepare_piped_history, snapshot_history,
    usable_history_path, warn_history,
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

/// Evaluate one complete input and print its result or error. Returns false
/// when nothing was printed.
fn eval_and_print(engine: &Engine, input: &str, scan: Option<lexer::Scan>) -> bool {
    let evaluating = native::Evaluating::start();
    let printed = engine.context().with(|ctx| {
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
                    println!("Stopping execution...");
                } else {
                    let thrown = crate::errors::format::normalize(&ctx, thrown.clone())
                        .catch(&ctx)
                        .map(Object::into_value)
                        .unwrap_or(thrown);
                    let _ = update_repl_slot(&ctx, "replError", thrown.clone()).catch(&ctx);
                    println!("{}", crate::errors::format::describe_interactive(&ctx, thrown));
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
                    println!("{}", crate::errors::format::describe(&ctx, engine::thrown_value(&ctx, error)));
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
        prepare_piped_history(engine);
    }
    startup(engine, &options);
    if options.stdin_tty {
        run_terminal(engine)
    } else {
        run_piped(engine)
    }
}

fn run_terminal(engine: &Engine) -> i32 {
    // Install the handler before the editor saves and replaces it.
    native::install_interrupt_handler();

    let colors = engine.context().with(|ctx| {
        engine::msh(&ctx).get::<_, Object>("config").and_then(|config| config.get::<_, bool>("colors")).unwrap_or(false)
    });
    let config = match Config::builder()
        .color_mode(if colors { ColorMode::Forced } else { ColorMode::Disabled })
        .keyseq_timeout(Some(500))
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
                if import_mongosh_history(editor.history_mut()).and_then(|()| editor.save_history(path)).is_err() {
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
            eval_and_print(engine, &input, None);
            continue;
        }

        // Keep reading while brackets, templates or comments are open.
        let mut scan = (!shell::is_direct_command(&input)).then(|| lexer::scan(&input));
        while scan.as_ref().is_some_and(|scan| scan.incomplete) {
            let eof = KeyEvent::ctrl('D');
            editor.bind_sequence(eof, EventHandler::Conditional(Box::new(ContinuationEof)));
            let continuation = editor.readline(CONTINUATION_PROMPT);
            editor.unbind_sequence(eof);
            match continuation {
                Ok(more) => {
                    input.push('\n');
                    input.push_str(&more);
                    scan = scan.map(|scan| scan.extend(&input, &more));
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
        eval_and_print(engine, &input, scan);
    }
    0
}

/// Non-interactive stdin: evaluate the piped input statement by statement.
/// Nothing echoes the input, so the transcript is the prompt followed by each
/// result, with a bare newline where a statement has no value -- the same
/// shape mongosh produces.
fn run_piped(engine: &Engine) -> i32 {
    let mut stdin = std::io::stdin().lock();
    let mut pending = String::new();
    let mut continuation_lines = 0;
    let mut line = Vec::new();
    let mut skip_lf = false;
    let mut last_terminated = None;
    let mut scan: Option<lexer::Scan> = None;
    let mut out = std::io::stdout();
    while let Ok(Some(line_terminated)) = read_pipe_line(&mut stdin, &mut line, &mut skip_lf) {
        last_terminated = Some(line_terminated);
        if !pending.is_empty() {
            pending.push('\n');
            continuation_lines += 1;
        }
        let line = String::from_utf8_lossy(&line);
        pending.push_str(&line);
        scan = match scan {
            Some(scan) => Some(scan.extend(&pending, &line)),
            None if !shell::is_direct_command(&pending) => Some(lexer::scan(&pending)),
            None => None,
        };
        if scan.as_ref().is_some_and(|scan| scan.incomplete) {
            continue;
        }
        print!("{}{}", prompt(engine), CONTINUATION_PROMPT.repeat(continuation_lines));
        let _ = out.flush();
        if !eval_and_print(engine, &pending, scan.take()) {
            println!();
        }
        pending.clear();
        continuation_lines = 0;
    }
    drop(stdin);
    if last_terminated.unwrap_or(true) || !pending.is_empty() {
        print!("{}", prompt(engine));
        if !pending.is_empty() {
            print!("{}", CONTINUATION_PROMPT.repeat(continuation_lines + 1));
        }
    }
    let _ = out.flush();
    if last_terminated.is_some() {
        return engine.context().with(|ctx| match crate::scheduler::finish_pipe(&ctx) {
            Ok(()) => 0,
            Err(error) => shell::script::fail(&ctx, engine::thrown_value(&ctx, error), false),
        });
    }
    0
}

/// Read one LF, CRLF or CR-delimited line and report whether it had a delimiter.
fn read_pipe_line(input: &mut impl BufRead, line: &mut Vec<u8>, skip_lf: &mut bool) -> std::io::Result<Option<bool>> {
    line.clear();
    loop {
        let buffer = input.fill_buf()?;
        if buffer.is_empty() {
            return Ok((!line.is_empty()).then_some(false));
        }
        let start = usize::from(std::mem::take(skip_lf) && buffer[0] == b'\n');
        if let Some(end) = buffer[start..].iter().position(|byte| matches!(byte, b'\n' | b'\r')) {
            let end = start + end;
            *skip_lf = buffer[end] == b'\r';
            line.extend_from_slice(&buffer[start..end]);
            input.consume(end + 1);
            return Ok(Some(true));
        }
        line.extend_from_slice(&buffer[start..]);
        let consumed = buffer.len();
        input.consume(consumed);
    }
}
