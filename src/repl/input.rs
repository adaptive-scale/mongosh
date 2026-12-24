//! The source accumulated for one REPL evaluation.

use crate::{engine::Engine, lexer, shell};

#[derive(Default)]
pub(super) struct PendingInput {
    source: String,
    scan: Option<lexer::Scan>,
    continuations: usize,
}

impl PendingInput {
    pub(super) fn from_line(source: String) -> Self {
        let scan = initial_scan(&source);
        Self { source, scan, continuations: 0 }
    }

    pub(super) fn push_line(&mut self, line: &str) {
        if let Some(scan) = self.scan.take() {
            debug_assert!(scan.incomplete);
            self.source.push('\n');
            self.source.push_str(line);
            self.scan = Some(with_repl_grammar(scan.extend(&self.source, line), &self.source));
            self.continuations += 1;
        } else {
            debug_assert!(self.source.is_empty());
            self.source.push_str(line);
            self.scan = initial_scan(&self.source);
        }
    }

    pub(super) fn source(&self) -> &str {
        &self.source
    }

    pub(super) fn is_exit_command(&self) -> bool {
        matches!(self.source.trim().trim_end_matches(';'), ".exit" | ".quit")
    }

    pub(super) fn incomplete(&self) -> bool {
        self.scan.as_ref().is_some_and(|scan| scan.incomplete)
    }

    pub(super) fn continuations(&self) -> usize {
        self.continuations
    }

    pub(super) fn evaluate(&mut self, engine: &Engine) -> bool {
        debug_assert!(!self.incomplete());
        super::eval_and_print(engine, &self.source, self.scan.take())
    }

    pub(super) fn clear(&mut self) {
        self.source.clear();
        self.scan = None;
        self.continuations = 0;
    }
}

fn initial_scan(source: &str) -> Option<lexer::Scan> {
    (!shell::commands::is_direct_command(source)).then(|| with_repl_grammar(lexer::scan(source), source))
}

fn with_repl_grammar(mut scan: lexer::Scan, source: &str) -> lexer::Scan {
    scan.incomplete = scan.incomplete || lexer::waits_for_statement(source);
    scan
}
