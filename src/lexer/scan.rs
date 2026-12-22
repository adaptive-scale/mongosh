//! A small JavaScript scanner used for the two things the shell needs to know
//! about input before handing it to the engine:
//!
//! * whether it is incomplete (so the REPL keeps reading lines), and
//! * where its top-level `let` / `const` / `class` declarations are, so they
//!   can be turned into `var` bindings. Like mongosh, that lets a name be
//!   declared again on a later line instead of failing with a redeclaration
//!   error, and makes a function or class declaration the value of its line.
//!
//! It skips literals and comments when looking for declarations and tracks
//! delimiters for continuation prompts.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Prev {
    /// Start of input.
    None,
    /// Identifier, number, string, template, regex, `)` or `]`: a value just
    /// ended, so a following `/` is a division.
    Value,
    /// Keyword after which an expression starts (`return`, `typeof`, ...).
    Keyword,
    /// A control keyword awaiting its parenthesized header.
    ControlHead,
    /// A control header ended and its body can start with a regex.
    ControlBody,
    /// `}` ending a statement block.
    CloseBrace,
    /// `;`
    Semicolon,
    /// Any other punctuator or operator.
    Operator,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Open<'src> {
    Paren,
    ControlParen,
    Bracket,
    Block,
    Object,
    /// `{` opening the body of a top-level function declaration.
    /// Closing it ends the statement and re-states the declared name, so the
    /// declaration is also the value of the line (as it is in mongosh).
    DeclBody(&'src str),
    /// `${` inside a template literal.
    TemplateExpr,
}

const EXPRESSION_KEYWORDS: &[&str] = &[
    "return",
    "typeof",
    "instanceof",
    "in",
    "of",
    "new",
    "delete",
    "void",
    "throw",
    "case",
    "do",
    "else",
    "yield",
    "await",
];

/// An edit to apply to the source: replace `range` with `text`.
struct Edit {
    start: usize,
    end: usize,
    text: String,
}

pub(crate) struct Scan {
    edits: Vec<Edit>,
    pub(crate) incomplete: bool,
    open_delimiters: usize,
}

impl Scan {
    pub(super) fn insert(&mut self, offset: usize, text: String) {
        let index = self.edits.partition_point(|edit| edit.start <= offset);
        self.edits.insert(index, Edit { start: offset, end: offset, text });
    }

    /// Every added closing delimiter can pop at most one open delimiter.
    /// Until the new lines could close the old ones, the input stays incomplete.
    /// Scan the full source again before returning edits for an evaluation.
    pub(crate) fn extend(self, source: &str, line: &str) -> Self {
        let closes = line.bytes().filter(|byte| matches!(byte, b')' | b']' | b'}')).count();
        let open_delimiters = self.open_delimiters.saturating_sub(closes);
        if open_delimiters > 0 {
            Self { open_delimiters, ..self }
        } else {
            scan(source)
        }
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

pub(super) fn is_ident_part(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// The source as indexed characters, so ASCII input needs no separate table.
trait Text {
    fn len(&self) -> usize;
    /// The character at an index, or NUL past the end.
    fn at(&self, index: usize) -> char;
    /// The byte offset of an index.
    fn offset(&self, index: usize) -> usize;
}

struct Ascii<'src>(&'src [u8]);

impl Text for Ascii<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn at(&self, index: usize) -> char {
        char::from(self.0.get(index).copied().unwrap_or(0))
    }

    fn offset(&self, index: usize) -> usize {
        index.min(self.0.len())
    }
}

struct Unicode {
    chars: Vec<(usize, char)>,
    bytes: usize,
}

impl Text for Unicode {
    fn len(&self) -> usize {
        self.chars.len()
    }

    fn at(&self, index: usize) -> char {
        self.chars.get(index).map_or('\0', |entry| entry.1)
    }

    fn offset(&self, index: usize) -> usize {
        self.chars.get(index).map_or(self.bytes, |entry| entry.0)
    }
}

#[derive(Default)]
struct Trivia {
    line_break: bool,
    unterminated: bool,
}

/// Skip whitespace and comments.
fn skip_trivia(text: &impl Text, i: &mut usize) -> Trivia {
    let end = text.len();
    let mut trivia = Trivia::default();
    while *i < end {
        let c = text.at(*i);
        if is_line_terminator(c) || c.is_whitespace() || c == '\u{feff}' {
            trivia.line_break |= is_line_terminator(c);
            *i += 1;
        } else if c == '/' && text.at(*i + 1) == '/' {
            while *i < end && !is_line_terminator(text.at(*i)) {
                *i += 1;
            }
        } else if c == '/' && text.at(*i + 1) == '*' {
            *i += 2;
            while *i < end && !(text.at(*i) == '*' && text.at(*i + 1) == '/') {
                trivia.line_break |= is_line_terminator(text.at(*i));
                *i += 1;
            }
            if *i == end {
                trivia.unterminated = true;
            } else {
                *i += 2;
            }
        } else {
            break;
        }
    }
    trivia
}

pub(crate) fn scan(src: &str) -> Scan {
    if src.is_ascii() {
        Scanner::new(src, Ascii(src.as_bytes())).run()
    } else {
        Scanner::new(src, Unicode { chars: src.char_indices().collect(), bytes: src.len() }).run()
    }
}

struct Scanner<'src, T> {
    src: &'src str,
    text: T,
    /// Index of the next character.
    i: usize,
    edits: Vec<Edit>,
    stack: Vec<Open<'src>>,
    prev: Prev,
    last_punctuation: Option<char>,
    /// Name of a top-level function declaration whose body is next.
    pending_decl: Option<&'src str>,
    /// Where an `async function` declaration started.
    after_async: Option<usize>,
    incomplete_header: bool,
    unterminated: bool,
}

impl<'src, T: Text> Scanner<'src, T> {
    fn new(src: &'src str, text: T) -> Self {
        Self {
            src,
            text,
            i: 0,
            edits: Vec::new(),
            stack: Vec::new(),
            prev: Prev::None,
            last_punctuation: None,
            pending_decl: None,
            after_async: None,
            incomplete_header: false,
            unterminated: false,
        }
    }

    fn run(mut self) -> Scan {
        // Skip a shebang line.
        if self.src.starts_with("#!") {
            self.skip_while(|c| !is_line_terminator(c));
        }
        loop {
            let trivia = skip_trivia(&self.text, &mut self.i);
            self.unterminated |= trivia.unterminated;
            // An unterminated literal can leave the index past the end.
            if !self.more() {
                break;
            }
            let c = self.peek(0);
            if c == '\'' || c == '"' {
                self.string(c);
            } else if c == '`' {
                self.i += 1;
                self.template();
            } else if c == '/' && self.regex_allowed() {
                self.regex();
            } else if is_ident_start(c) {
                self.word(self.statement_start(trivia.line_break));
            } else if c.is_ascii_digit() || (c == '.' && self.peek(1).is_ascii_digit()) {
                self.number();
            } else {
                self.punctuation(c);
            }
        }
        Scan {
            incomplete: self.unterminated
                || self.incomplete_header
                || !self.stack.is_empty()
                || self.dangling_operator(),
            open_delimiters: self.stack.len(),
            edits: self.edits,
        }
    }

    fn peek(&self, ahead: usize) -> char {
        self.text.at(self.i + ahead)
    }

    fn more(&self) -> bool {
        self.i < self.text.len()
    }

    fn skip_while(&mut self, accept: impl Fn(char) -> bool) {
        while self.more() && accept(self.peek(0)) {
            self.i += 1;
        }
    }

    fn slice(&self, start: usize, end: usize) -> &'src str {
        &self.src[self.text.offset(start)..self.text.offset(end)]
    }

    fn name_at(&self, start: usize) -> &'src str {
        let mut end = start;
        while end < self.text.len() && is_ident_part(self.text.at(end)) {
            end += 1;
        }
        self.slice(start, end)
    }

    fn edit(&mut self, start: usize, end: usize, text: String) {
        self.edits.push(Edit { start: self.text.offset(start), end: self.text.offset(end), text });
    }

    /// Whether the previous token ended a statement, so that one can start here.
    fn statement_start(&self, line_break: bool) -> bool {
        self.stack.is_empty()
            && match self.prev {
                Prev::None | Prev::Semicolon | Prev::CloseBrace => true,
                Prev::Value => line_break,
                Prev::Keyword | Prev::ControlHead | Prev::ControlBody | Prev::Operator => false,
            }
    }

    fn regex_allowed(&self) -> bool {
        match self.prev {
            Prev::None | Prev::Operator | Prev::Keyword | Prev::Semicolon | Prev::ControlBody => true,
            Prev::CloseBrace => self.stack.is_empty(),
            Prev::Value | Prev::ControlHead => false,
        }
    }

    /// An operator at the end waits for its operand on the next line.
    fn dangling_operator(&self) -> bool {
        self.prev == Prev::Operator
            && self.stack.is_empty()
            && matches!(
                self.last_punctuation,
                Some(
                    '.' | ',' | '=' | '+' | '-' | '*' | '/' | '%' | '&' | '|' | '^' | '<' | '>' | '?' | ':' | '!' | '~'
                )
            )
    }

    fn string(&mut self, quote: char) {
        self.i += 1;
        while self.more() && self.peek(0) != quote && !is_line_terminator(self.peek(0)) {
            if self.peek(0) == '\\' {
                if self.i + 1 == self.text.len() {
                    self.unterminated = true;
                }
                self.i += 1;
            }
            self.i += 1;
        }
        self.i += 1;
        self.prev = Prev::Value;
    }

    /// Scan the body of a template literal, starting just after its opening
    /// backtick or after the `}` that closes an interpolation. Stop after the
    /// closing backtick or after the `${` that re-enters code.
    fn template(&mut self) {
        self.prev = Prev::Value;
        while self.more() {
            match self.peek(0) {
                '\\' => self.i += 2,
                '`' => {
                    self.i += 1;
                    return;
                }
                '$' if self.peek(1) == '{' => {
                    self.i += 2;
                    self.stack.push(Open::TemplateExpr);
                    self.prev = Prev::Operator;
                    return;
                }
                _ => self.i += 1,
            }
        }
        self.unterminated = true;
    }

    fn regex(&mut self) {
        self.i += 1;
        let mut in_class = false;
        while self.more() && !is_line_terminator(self.peek(0)) {
            match self.peek(0) {
                '\\' => self.i += 1,
                '[' => in_class = true,
                ']' => in_class = false,
                '/' if !in_class => break,
                _ => {}
            }
            self.i += 1;
        }
        self.i += 1;
        self.skip_while(is_ident_part);
        self.prev = Prev::Value;
    }

    fn number(&mut self) {
        let is_hex = self.peek(0) == '0' && matches!(self.peek(1), 'x' | 'X');
        self.i += 1;
        while self.more() && (is_ident_part(self.peek(0)) || self.peek(0) == '.') {
            // Exponent signs belong to the number: 1e-5
            if !is_hex && matches!(self.peek(0), 'e' | 'E') && matches!(self.peek(1), '-' | '+') {
                self.i += 1;
            }
            self.i += 1;
        }
        self.prev = Prev::Value;
    }

    fn word(&mut self, statement_start: bool) {
        let start = self.i;
        self.skip_while(is_ident_part);
        let word = self.slice(start, self.i);
        let after_dot = self.prev == Prev::Operator && self.last_punctuation == Some('.');

        let async_start = self.after_async.take();
        if (statement_start || async_start.is_some()) && !after_dot {
            self.declaration(word, start, async_start);
        }

        self.prev = match word {
            "if" | "for" | "while" | "with" | "switch" | "catch" if !after_dot => Prev::ControlHead,
            "await" if self.prev == Prev::ControlHead => Prev::ControlHead,
            _ if !after_dot && EXPRESSION_KEYWORDS.contains(&word) => Prev::Keyword,
            _ => Prev::Value,
        };
    }

    /// Edit a top-level declaration that `word` starts.
    fn declaration(&mut self, word: &str, start: usize, async_start: Option<usize>) {
        let mut after = self.i;
        let trivia = skip_trivia(&self.text, &mut after);
        let next = self.text.at(after);
        match word {
            "const" => self.edit(start, self.i, "var".into()),
            "let" if is_ident_start(next) || next == '[' || next == '{' => self.edit(start, self.i, "var".into()),
            "async" if !trivia.line_break && self.name_at(after) == "function" => self.after_async = Some(start),
            "function" => self.function_header(after, async_start.unwrap_or(start)),
            _ => {}
        }
    }

    /// `function name() {}` or `function* name() {}`, from after the keyword.
    fn function_header(&mut self, mut i: usize, declaration: usize) {
        if self.text.at(i) == '*' {
            i += 1;
            skip_trivia(&self.text, &mut i);
        }
        if is_ident_start(self.text.at(i)) {
            let name = self.name_at(i);
            if name == "db" {
                // Assign through the shell's db setter instead of
                // replacing its accessor with a global declaration.
                self.edit(declaration, declaration, "db = ".into());
            }
            self.pending_decl = Some(name);
            i += name.chars().count();
            skip_trivia(&self.text, &mut i);
        }
        self.incomplete_header = i == self.text.len();
    }

    fn punctuation(&mut self, c: char) {
        self.prev = match c {
            '(' => {
                self.stack.push(if self.prev == Prev::ControlHead { Open::ControlParen } else { Open::Paren });
                Prev::Operator
            }
            '[' => {
                self.stack.push(Open::Bracket);
                Prev::Operator
            }
            '{' => {
                let opening = self.opening_brace();
                self.stack.push(opening);
                Prev::Operator
            }
            ')' | ']' => {
                let opening = self.stack.pop();
                if c == ')' && self.stack.is_empty() && self.pending_decl.is_some() {
                    let mut next = self.i + 1;
                    skip_trivia(&self.text, &mut next);
                    self.incomplete_header = next == self.text.len();
                }
                if c == ')' && opening == Some(Open::ControlParen) {
                    Prev::ControlBody
                } else {
                    Prev::Value
                }
            }
            '}' => match self.stack.pop() {
                Some(Open::TemplateExpr) => {
                    self.i += 1;
                    return self.template();
                }
                Some(Open::DeclBody(name)) => {
                    // End the statement so the next line cannot be parsed as
                    // a call on it, then name the declaration as its value.
                    self.edit(self.i + 1, self.i + 1, format!(";{name};"));
                    Prev::Semicolon
                }
                Some(Open::Object) => Prev::Value,
                _ => Prev::CloseBrace,
            },
            ';' => Prev::Semicolon,
            '+' | '-' if self.peek(1) == c => {
                // `x++` ends a value, `++x` does not; either way the input is
                // not left waiting for an operand.
                self.i += 1;
                Prev::Value
            }
            _ => Prev::Operator,
        };
        self.last_punctuation = Some(c);
        self.i += 1;
    }

    fn opening_brace(&mut self) -> Open<'src> {
        if self.stack.is_empty() {
            if let Some(name) = self.pending_decl.take() {
                return Open::DeclBody(name);
            }
        }
        let starts_object = self.prev == Prev::Operator
            && match self.last_punctuation {
                Some('=' | '(' | '[' | ',') => true,
                Some(':') => self.stack.last() == Some(&Open::Object),
                _ => false,
            };
        if starts_object {
            Open::Object
        } else {
            Open::Block
        }
    }
}

#[cfg(test)]
pub(super) fn is_incomplete(src: &str) -> bool {
    scan(src).incomplete
}

#[derive(Default)]
pub(crate) struct SourceMap {
    edits: Vec<ColumnEdit>,
}

struct ColumnEdit {
    start: usize,
    end: usize,
    generated_width: usize,
}

impl SourceMap {
    /// Translate a zero-based generated UTF-16 column within one source line.
    pub(crate) fn original_column(&self, src: &str, line: std::ops::Range<usize>, column: usize) -> usize {
        let first = self.edits.partition_point(|edit| edit.start < line.start);
        let mut original_end = 0;
        let mut generated_end = 0;
        for edit in self.edits[first..].iter().take_while(|edit| edit.start <= line.end) {
            let start = src[line.start..edit.start].encode_utf16().count();
            let original_width = src[edit.start..edit.end].encode_utf16().count();
            let generated_start = generated_end + (start - original_end);
            if column < generated_start {
                break;
            }
            original_end = start + original_width;
            generated_end = generated_start + edit.generated_width;
            if column < generated_end {
                return start + (column - generated_start).min(original_width);
            }
        }
        original_end + (column - generated_end)
    }
}

pub(crate) struct PreparedSource<'a> {
    pub code: std::borrow::Cow<'a, str>,
    pub map: SourceMap,
}

/// Rewrite top-level lexical declarations to var bindings and keep the edits
/// used for the rewrite alongside the emitted source.
pub(super) fn rewrite(src: &str, scanned: Option<Scan>) -> PreparedSource<'_> {
    let edits = scanned.unwrap_or_else(|| scan(src)).edits;
    if edits.is_empty() {
        return PreparedSource { code: std::borrow::Cow::Borrowed(src), map: SourceMap::default() };
    }
    let mut out = String::with_capacity(src.len() + 16);
    let mut columns = Vec::with_capacity(edits.len());
    let mut cursor = 0;
    for edit in edits {
        out.push_str(&src[cursor..edit.start]);
        out.push_str(&edit.text);
        columns.push(ColumnEdit {
            start: edit.start,
            end: edit.end,
            generated_width: edit.text.encode_utf16().count(),
        });
        cursor = edit.end;
    }
    out.push_str(&src[cursor..]);
    PreparedSource { code: std::borrow::Cow::Owned(out), map: SourceMap { edits: columns } }
}
