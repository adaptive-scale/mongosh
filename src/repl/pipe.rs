//! Prompt transcripts and line framing when the REPL reads from a pipe.

use std::io::{self, BufRead};

use super::{input::PendingInput, prompt, CONTINUATION_PROMPT};
use crate::{engine::Engine, js::thrown_value, process, scheduler, shell};

pub(super) fn run(engine: &Engine) -> i32 {
    let mut pipe = Lines::new(io::stdin().lock());
    let mut pending = PendingInput::default();
    let mut last_ending = None;
    while let Ok(Some(ending)) = pipe.read_line() {
        last_ending = Some(ending);
        pending.push_line(&String::from_utf8_lossy(&pipe.line));
        if pending.incomplete() {
            continue;
        }
        let continuation = CONTINUATION_PROMPT.repeat(pending.continuations());
        process::write_stdout(format_args!("{}{continuation}", prompt(engine)));
        if pending.is_exit_command() {
            return 0;
        }
        if !pending.evaluate(engine) {
            process::write_stdout(format_args!("\n"));
        }
        pending.clear();
        if let Some(edited) = engine.context().with(|ctx| shell::editor::take_input(&ctx)) {
            pipe.prepend(edited);
        }
    }
    drop(pipe);
    if last_ending != Some(Ending::Eof) || pending.incomplete() {
        let continuation =
            if pending.incomplete() { CONTINUATION_PROMPT.repeat(pending.continuations() + 1) } else { String::new() };
        process::write_stdout(format_args!("{}{continuation}", prompt(engine)));
    }
    if last_ending.is_some() {
        let (code, reported) = engine.context().with(|ctx| match scheduler::finish_pipe(&ctx) {
            Ok(()) => (0, scheduler::report_repl_rejections(&ctx).unwrap_or(false)),
            Err(error) => (shell::script::fail(&ctx, thrown_value(&ctx, error), false), false),
        });
        if reported {
            process::write_stdout(format_args!("{}", prompt(engine)));
        }
        return code;
    }
    0
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ending {
    Delimiter,
    Eof,
}

struct Lines<R> {
    input: R,
    /// Input to read first.
    ahead: Vec<u8>,
    line: Vec<u8>,
    skip_lf: bool,
}

impl<R: BufRead> Lines<R> {
    fn new(input: R) -> Self {
        Self { input, ahead: Vec::new(), line: Vec::new(), skip_lf: false }
    }

    fn prepend(&mut self, text: String) {
        self.ahead.splice(..0, text.into_bytes());
    }

    /// Read one LF, CRLF or CR-delimited line and report whether it had a delimiter.
    fn read_line(&mut self) -> io::Result<Option<Ending>> {
        self.line.clear();
        if let Some(end) = self.ahead.iter().position(|byte| *byte == b'\n') {
            self.line.extend(self.ahead.drain(..=end));
            self.line.pop();
            return Ok(Some(Ending::Delimiter));
        }
        self.line.append(&mut self.ahead);
        loop {
            let buffer = self.input.fill_buf()?;
            if buffer.is_empty() {
                return Ok((!self.line.is_empty()).then_some(Ending::Eof));
            }
            let start = usize::from(std::mem::take(&mut self.skip_lf) && buffer[0] == b'\n');
            if let Some(end) = buffer[start..].iter().position(|byte| matches!(byte, b'\n' | b'\r')) {
                let end = start + end;
                self.skip_lf = buffer[end] == b'\r';
                self.line.extend_from_slice(&buffer[start..end]);
                self.input.consume(end + 1);
                return Ok(Some(Ending::Delimiter));
            }
            self.line.extend_from_slice(&buffer[start..]);
            let consumed = buffer.len();
            self.input.consume(consumed);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;

    use super::{Ending, Lines};

    #[test]
    fn line_endings_survive_every_buffer_boundary() {
        let input = "a\r\nb\rc\n\r\nd🦊";
        for capacity in 1..=input.len() {
            let mut reader = Lines::new(BufReader::with_capacity(capacity, input.as_bytes()));
            let mut lines = Vec::new();
            while let Some(ending) = reader.read_line().unwrap() {
                lines.push((String::from_utf8(reader.line.clone()).unwrap(), ending));
            }
            assert_eq!(
                lines,
                [
                    ("a".into(), Ending::Delimiter),
                    ("b".into(), Ending::Delimiter),
                    ("c".into(), Ending::Delimiter),
                    ("".into(), Ending::Delimiter),
                    ("d🦊".into(), Ending::Eof),
                ]
            );
        }
    }
}
