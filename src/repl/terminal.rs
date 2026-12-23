//! Interactive terminal input, editing keys, and history recall.

use std::borrow::Cow;

use rquickjs::{CatchResultExt, Context};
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

use super::{
    eval_and_print,
    history::{configured_history_length, snapshot_history, TerminalHistory},
    input::PendingInput,
    prompt,
    redaction::Redaction,
    CONTINUATION_PROMPT,
};
use crate::{engine::Engine, process, runtime, shell};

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
        Ok(self.context.with(|ctx| shell::completion::complete(&ctx, prefix).catch(&ctx).unwrap_or((pos, Vec::new()))))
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
        self.context.with(|ctx| crate::scheduler::idle_delay(&ctx).catch(&ctx).ok().flatten())
    }

    fn on_idle(&self) {
        let _evaluation = runtime::Evaluating::start();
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

type LineEditor = Editor<ShellHelper, DefaultHistory>;

fn line_editor(engine: &Engine) -> rustyline::Result<LineEditor> {
    let colors = engine.context().with(|ctx| crate::settings::startup(&ctx).colors);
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
    let mut editor = Editor::with_config(config)?;
    editor.set_helper(Some(ShellHelper { context: engine.context().clone(), colors }));
    editor.bind_sequence(KeyEvent::ctrl('W'), Cmd::Kill(Movement::BackwardWord(1, Word::Vi)));
    editor.bind_sequence(KeyEvent::ctrl('C'), EventHandler::Conditional(Box::new(CancelInput)));
    Ok(editor)
}

/// Why there is no input.
enum Stop {
    /// Ctrl+C drops the input.
    Cancelled,
    /// Ctrl+D ends the shell, as does a terminal that can no longer be read.
    Closed,
}

type Input<T> = Result<T, Stop>;

impl From<ReadlineError> for Stop {
    fn from(err: ReadlineError) -> Self {
        match err {
            ReadlineError::Interrupted => Self::Cancelled,
            ReadlineError::Eof => Self::Closed,
            err => {
                eprintln!("mongo-sh: {err}");
                Self::Closed
            }
        }
    }
}

/// Read lines until Ctrl+D ends the `.editor` mode.
fn read_editor_mode(editor: &mut LineEditor) -> Input<String> {
    process::print_line!("// Entering editor mode (Ctrl+D to finish, Ctrl+C to cancel)");
    let mut source = String::new();
    loop {
        match editor.readline("") {
            Ok(line) => source.extend([&line, "\n"]),
            Err(ReadlineError::Eof) => return Ok(source),
            Err(err) => return Err(err.into()),
        }
    }
}

/// Keep reading while brackets, templates or comments are open.
fn read_pending(editor: &mut LineEditor, line: String) -> Input<PendingInput> {
    let mut input = PendingInput::from_line(line);
    while input.incomplete() {
        let eof = KeyEvent::ctrl('D');
        editor.bind_sequence(eof, EventHandler::Conditional(Box::new(ContinuationEof)));
        let continuation = editor.readline(CONTINUATION_PROMPT);
        editor.unbind_sequence(eof);
        input.push_line(&continuation?);
    }
    Ok(input)
}

/// The terminal of an interactive shell.
struct Terminal<'a> {
    engine: &'a Engine,
    editor: LineEditor,
    history: TerminalHistory,
    /// Whether the last input was a Ctrl+C on the prompt.
    interrupted: bool,
}

impl Terminal<'_> {
    /// Read one line at the prompt. The second Ctrl+C in a row ends the shell.
    fn read_line(&mut self) -> Input<String> {
        let edited = self.engine.context().with(|ctx| shell::editor::take_input(&ctx)).unwrap_or_default();
        let line = self.editor.readline_with_initial(&prompt(self.engine), (&edited, "")).map_err(Stop::from);
        let interrupted = matches!(line, Err(Stop::Cancelled));
        if interrupted && self.interrupted {
            return Err(Stop::Closed);
        }
        if interrupted {
            process::print_line!("(To exit, press Ctrl+C again or Ctrl+D or type .exit)");
        }
        self.interrupted = interrupted;
        line
    }

    /// Read an input and evaluate it.
    fn step(&mut self) -> Input<()> {
        let line = self.read_line()?;
        match line.trim() {
            ".editor" => {
                let source = read_editor_mode(&mut self.editor)?;
                eval_and_print(self.engine, &source, None);
                Ok(())
            }
            "" => {
                eval_and_print(self.engine, &line, None);
                Ok(())
            }
            _ => {
                let input = read_pending(&mut self.editor, line)?;
                self.evaluate(input)
            }
        }
    }

    fn evaluate(&mut self, mut input: PendingInput) -> Input<()> {
        let redaction = Redaction::configured(self.engine);
        let length = configured_history_length(self.engine);
        self.history.record(self.editor.history_mut(), input.source(), length, redaction);
        if input.is_exit_command() {
            return Err(Stop::Closed);
        }
        snapshot_history(self.engine, self.editor.history());
        input.evaluate(self.engine);
        Ok(())
    }
}

pub(super) fn run(engine: &Engine) -> i32 {
    // Install the handler before the editor saves and replaces it.
    runtime::install_interrupt_handler();
    #[cfg(unix)]
    runtime::restore_terminal_on_termination();

    let mut editor = match line_editor(engine) {
        Ok(editor) => editor,
        Err(err) => {
            eprintln!("mongo-sh: cannot start the line editor: {err}");
            return 1;
        }
    };
    let history = TerminalHistory::load(editor.history_mut());
    let mut terminal = Terminal { engine, editor, history, interrupted: false };
    loop {
        engine.context().with(|ctx| {
            let _ = crate::scheduler::report_repl_rejections(&ctx).catch(&ctx);
        });
        if matches!(terminal.step(), Err(Stop::Closed)) {
            return 0;
        }
    }
}
