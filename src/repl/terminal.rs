//! Interactive terminal input, editing keys, and history recall.

use std::borrow::Cow;

use rquickjs::{CatchResultExt, Context, Object};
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
    native, shell,
};

use super::{
    eval_and_print,
    history::{
        configured_history_length, import_mongosh_history, is_sensitive, snapshot_history, usable_history_path,
        warn_history,
    },
    input::PendingInput,
    prompt, CONTINUATION_PROMPT,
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
impl Helper for ShellHelper {}

struct ContinuationEof;

impl ConditionalEventHandler for ContinuationEof {
    fn handle(&self, _: &Event, _: RepeatCount, _: bool, ctx: &EventContext<'_>) -> Option<Cmd> {
        ctx.line().is_empty().then_some(Cmd::Noop)
    }
}

pub(super) fn run(engine: &Engine) -> i32 {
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
        let line = match editor.readline(&prompt(engine)) {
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

        let limit = configured_history_length(engine);
        if limit > 0 && !is_sensitive(input.source()) {
            // A lower limit applies as new entries are added without clearing
            // commands that are already available for recall in this session.
            let max_len = limit.max(editor.history().len());
            let _ = editor.history_mut().set_max_len(max_len);
            let _ = editor.add_history_entry(input.source());
            if history.as_ref().is_some_and(|path| editor.save_history(path).is_err()) {
                warn_history();
                history = None;
            }
        }
        if matches!(input.source().trim().trim_end_matches(';'), ".exit" | ".quit") {
            break;
        }
        snapshot_history(engine, editor.history());
        input.evaluate(engine);
    }
    0
}
