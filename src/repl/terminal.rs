//! Interactive terminal input, editing keys, and history recall.

use std::borrow::Cow;

use rquickjs::{CatchResultExt, Context, Object};
use rustyline::{
    completion::Completer,
    error::ReadlineError,
    highlight::{CmdKind, Highlighter},
    hint::Hinter,
    history::DefaultHistory,
    validate::Validator,
    Cmd, ColorMode, CompletionType, ConditionalEventHandler, Config, Editor, Event, EventContext, EventHandler, Helper,
    KeyEvent, Movement, RepeatCount, Word,
};

use crate::{
    engine::{self, Engine},
    native, shell,
};

use super::{
    eval_and_print,
    history::{configured_history_length, snapshot_history, TerminalHistory},
    input::PendingInput,
    prompt,
    redaction::Redaction,
    CONTINUATION_PROMPT,
};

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
impl Helper for ShellHelper {
    fn idle_timeout(&self) -> Option<std::time::Duration> {
        self.context.with(|ctx| crate::timers::idle_delay(&ctx).catch(&ctx).ok().flatten())
    }

    fn on_idle(&self) {
        let _evaluation = native::Evaluating::start();
        self.context.with(|ctx| {
            let _ = crate::scheduler::run_idle_tasks(&ctx).catch(&ctx);
        });
    }
}

struct ContinuationEof;

impl ConditionalEventHandler for ContinuationEof {
    fn handle(&self, _: &Event, _: RepeatCount, _: bool, ctx: &EventContext<'_>) -> Option<Cmd> {
        ctx.line().is_empty().then_some(Cmd::Noop)
    }
}

struct CancelInput;

impl ConditionalEventHandler for CancelInput {
    fn handle(&self, _: &Event, _: RepeatCount, _: bool, ctx: &EventContext<'_>) -> Option<Cmd> {
        (!ctx.line().is_empty()).then_some(Cmd::Kill(Movement::WholeLine))
    }
}

pub(super) fn run(engine: &Engine) -> i32 {
    // Install the handler before the editor saves and replaces it.
    native::install_interrupt_handler();
    #[cfg(unix)]
    native::restore_terminal_on_termination();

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
    editor.bind_sequence(KeyEvent::ctrl('C'), EventHandler::Conditional(Box::new(CancelInput)));
    let mut history = TerminalHistory::load(editor.history_mut());

    let mut interrupted_once = false;
    'repl: loop {
        engine.context().with(|ctx| {
            let _ = crate::scheduler::report_repl_rejections(&ctx).catch(&ctx);
        });
        let line = match editor.readline(&prompt(engine)) {
            Ok(line) => line,
            Err(ReadlineError::Interrupted) => {
                if interrupted_once {
                    break;
                }
                interrupted_once = true;
                native::print_line!("(To exit, press Ctrl+C again or Ctrl+D or type .exit)");
                continue;
            }
            Err(ReadlineError::Eof) => break,
            Err(err) => {
                eprintln!("mongo-sh: {err}");
                break;
            }
        };
        interrupted_once = false;
        if line.trim() == ".editor" {
            native::print_line!("// Entering editor mode (Ctrl+D to finish, Ctrl+C to cancel)");
            let mut source = String::new();
            loop {
                match editor.readline("") {
                    Ok(line) => {
                        source.push_str(&line);
                        source.push('\n');
                    }
                    Err(ReadlineError::Interrupted) => continue 'repl,
                    Err(ReadlineError::Eof) => break,
                    Err(err) => {
                        eprintln!("mongo-sh: {err}");
                        break 'repl;
                    }
                }
            }
            eval_and_print(engine, &source, None);
            continue;
        }
        if line.trim().is_empty() {
            eval_and_print(engine, &line, None);
            continue;
        }

        let mut input = PendingInput::from_line(line);
        // Keep reading while brackets, templates or comments are open.
        while input.incomplete() {
            let eof = KeyEvent::ctrl('D');
            editor.bind_sequence(eof, EventHandler::Conditional(Box::new(ContinuationEof)));
            let continuation = editor.readline(CONTINUATION_PROMPT);
            editor.unbind_sequence(eof);
            match continuation {
                Ok(more) => input.push_line(&more),
                Err(ReadlineError::Interrupted) => continue 'repl,
                Err(ReadlineError::Eof) => break 'repl,
                Err(err) => {
                    eprintln!("mongo-sh: {err}");
                    break 'repl;
                }
            }
        }

        let redaction = Redaction::configured(engine);
        history.record(editor.history_mut(), input.source(), configured_history_length(engine), redaction);
        if input.is_exit_command() {
            break;
        }
        snapshot_history(engine, editor.history());
        input.evaluate(engine);
    }
    0
}
