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

#[derive(Default)]
struct Trivia {
    line_break: bool,
    unterminated: bool,
}

fn skip_trivia(at: impl Fn(usize) -> char, end: usize, i: &mut usize) -> Trivia {
    let mut trivia = Trivia::default();
    while *i < end {
        let c = at(*i);
        if is_line_terminator(c) || c.is_whitespace() || c == '\u{feff}' {
            trivia.line_break |= is_line_terminator(c);
            *i += 1;
        } else if c == '/' && at(*i + 1) == '/' {
            while *i < end && !is_line_terminator(at(*i)) {
                *i += 1;
            }
        } else if c == '/' && at(*i + 1) == '*' {
            *i += 2;
            while *i < end && !(at(*i) == '*' && at(*i + 1) == '/') {
                trivia.line_break |= is_line_terminator(at(*i));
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
        let bytes = src.as_bytes();
        return scan_with(src, bytes.len(), |i| char::from(bytes.get(i).copied().unwrap_or(0)), |i| i.min(bytes.len()));
    }
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    scan_with(
        src,
        chars.len(),
        |i| chars.get(i).map_or('\0', |entry| entry.1),
        |i| chars.get(i).map_or(src.len(), |entry| entry.0),
    )
}

fn scan_with(src: &str, n: usize, at: impl Fn(usize) -> char + Copy, pos: impl Fn(usize) -> usize) -> Scan {
    let mut edits = Vec::new();
    let mut stack: Vec<Open> = Vec::new();
    let mut prev = Prev::None;
    let mut last_punctuation = None;
    // Name of a top-level function declaration whose body is next.
    let mut pending_decl = None;
    let mut incomplete_header = false;
    let mut after_async = None;
    let mut unterminated = false;
    let mut i = 0;

    // Skip a shebang line.
    if src.starts_with("#!") {
        while i < n && !is_line_terminator(at(i)) {
            i += 1;
        }
    }

    while i < n {
        let trivia = skip_trivia(at, n, &mut i);
        unterminated |= trivia.unterminated;
        if i == n {
            break;
        }
        let c = at(i);

        // A statement can start here when the previous token ended one.
        let statement_start = stack.is_empty()
            && match prev {
                Prev::None | Prev::Semicolon | Prev::CloseBrace => true,
                Prev::Value => trivia.line_break,
                Prev::Keyword | Prev::ControlHead | Prev::ControlBody | Prev::Operator => false,
            };

        if c == '\'' || c == '"' {
            i += 1;
            while i < n && at(i) != c && !is_line_terminator(at(i)) {
                if at(i) == '\\' {
                    if i + 1 == n {
                        unterminated = true;
                    }
                    i += 1;
                }
                i += 1;
            }
            i += 1;
            prev = Prev::Value;
            continue;
        }

        if c == '`' {
            i += 1;
            (i, prev) = scan_template(&at, n, i, &mut stack, &mut unterminated);
            continue;
        }

        if c == '/' {
            let regex_allowed =
                matches!(prev, Prev::None | Prev::Operator | Prev::Keyword | Prev::Semicolon | Prev::ControlBody)
                    || (prev == Prev::CloseBrace && stack.is_empty());
            if regex_allowed {
                i += 1;
                let mut in_class = false;
                while i < n && !is_line_terminator(at(i)) {
                    match at(i) {
                        '\\' => i += 1,
                        '[' => in_class = true,
                        ']' => in_class = false,
                        '/' if !in_class => break,
                        _ => {}
                    }
                    i += 1;
                }
                i += 1;
                while i < n && is_ident_part(at(i)) {
                    i += 1;
                }
                prev = Prev::Value;
                continue;
            }
        }

        if is_ident_start(c) {
            let start = i;
            while i < n && is_ident_part(at(i)) {
                i += 1;
            }
            let word = &src[pos(start)..pos(i)];
            let after_dot = prev == Prev::Operator && last_punctuation == Some('.');

            let async_start = after_async.take();
            let declares = (statement_start || async_start.is_some()) && !after_dot;
            if declares && matches!(word, "const" | "let" | "async" | "function") {
                let mut j = i;
                let lookahead = skip_trivia(at, n, &mut j);
                let next = at(j);
                let name_at = |mut k: usize| {
                    let from = k;
                    while k < n && is_ident_part(at(k)) {
                        k += 1;
                    }
                    &src[pos(from)..pos(k)]
                };
                match word {
                    "const" => {
                        edits.push(Edit { start: pos(start), end: pos(i), text: "var".into() });
                    }
                    "let" if is_ident_start(next) || next == '[' || next == '{' => {
                        edits.push(Edit { start: pos(start), end: pos(i), text: "var".into() });
                    }
                    "async" if !lookahead.line_break && name_at(j) == "function" => {
                        after_async = Some(start);
                    }
                    "function" => {
                        // function name() {}, function* name() {}
                        let mut k = j;
                        if at(k) == '*' {
                            k += 1;
                            skip_trivia(at, n, &mut k);
                        }
                        if is_ident_start(at(k)) {
                            let name = name_at(k);
                            if name == "db" {
                                // Assign through the shell's db setter instead of
                                // replacing its accessor with a global declaration.
                                let start = pos(async_start.unwrap_or(start));
                                edits.push(Edit { start, end: start, text: "db = ".into() });
                            }
                            pending_decl = Some(name);
                            k += name.chars().count();
                            skip_trivia(at, n, &mut k);
                        }
                        incomplete_header = k == n;
                    }
                    _ => {}
                }
            }

            prev = match word {
                "if" | "for" | "while" | "with" | "switch" | "catch" if !after_dot => Prev::ControlHead,
                "await" if prev == Prev::ControlHead => Prev::ControlHead,
                _ if !after_dot && EXPRESSION_KEYWORDS.contains(&word) => Prev::Keyword,
                _ => Prev::Value,
            };
            continue;
        }

        if c.is_ascii_digit() || (c == '.' && at(i + 1).is_ascii_digit()) {
            let is_hex = c == '0' && matches!(at(i + 1), 'x' | 'X');
            i += 1;
            while i < n && (is_ident_part(at(i)) || at(i) == '.') {
                // Exponent signs belong to the number: 1e-5
                if !is_hex && matches!(at(i), 'e' | 'E') && matches!(at(i + 1), '-' | '+') {
                    i += 1;
                }
                i += 1;
            }
            prev = Prev::Value;
            continue;
        }

        match c {
            '(' => {
                stack.push(if prev == Prev::ControlHead { Open::ControlParen } else { Open::Paren });
                prev = Prev::Operator;
            }
            '[' => {
                stack.push(Open::Bracket);
                prev = Prev::Operator;
            }
            '{' => {
                let declaration = stack.is_empty().then(|| pending_decl.take()).flatten();
                let opening = match declaration {
                    Some(name) => Open::DeclBody(name),
                    None if prev == Prev::Operator
                        && (matches!(last_punctuation, Some('=' | '(' | '[' | ','))
                            || (last_punctuation == Some(':') && stack.last() == Some(&Open::Object))) =>
                    {
                        Open::Object
                    }
                    None => Open::Block,
                };
                stack.push(opening);
                prev = Prev::Operator;
            }
            ')' | ']' => {
                let opening = stack.pop();
                if c == ')' && stack.is_empty() && pending_decl.is_some() {
                    let mut next = i + 1;
                    skip_trivia(at, n, &mut next);
                    incomplete_header = next == n;
                }
                prev = if c == ')' && opening == Some(Open::ControlParen) { Prev::ControlBody } else { Prev::Value };
            }
            '}' => match stack.pop() {
                Some(Open::TemplateExpr) => {
                    i += 1;
                    (i, prev) = scan_template(&at, n, i, &mut stack, &mut unterminated);
                    continue;
                }
                Some(Open::DeclBody(name)) => {
                    // End the statement so the next line cannot be parsed as
                    // a call on it, then name the declaration as its value.
                    edits.push(Edit { start: pos(i + 1), end: pos(i + 1), text: format!(";{name};") });
                    prev = Prev::Semicolon;
                }
                Some(Open::Object) => prev = Prev::Value,
                _ => prev = Prev::CloseBrace,
            },
            ';' => prev = Prev::Semicolon,
            '+' | '-' if at(i + 1) == c => {
                // `x++` ends a value, `++x` does not; either way the input is
                // not left waiting for an operand.
                i += 1;
                prev = Prev::Value;
            }
            _ => prev = Prev::Operator,
        }
        last_punctuation = Some(c);
        i += 1;
    }

    let dangling_operator = prev == Prev::Operator
        && stack.is_empty()
        && matches!(
            last_punctuation,
            Some('.' | ',' | '=' | '+' | '-' | '*' | '/' | '%' | '&' | '|' | '^' | '<' | '>' | '?' | ':' | '!' | '~')
        );
    Scan {
        edits,
        incomplete: unterminated || incomplete_header || !stack.is_empty() || dangling_operator,
        open_delimiters: stack.len(),
    }
}

/// Scan the body of a template literal starting just after its opening
/// backtick (or just after the `}` closing an interpolation). Returns the
/// index after the closing backtick, or after the `${` that re-enters code.
fn scan_template(
    at: &dyn Fn(usize) -> char,
    n: usize,
    mut i: usize,
    stack: &mut Vec<Open<'_>>,
    unterminated: &mut bool,
) -> (usize, Prev) {
    while i < n {
        match at(i) {
            '\\' => i += 2,
            '`' => return (i + 1, Prev::Value),
            '$' if at(i + 1) == '{' => {
                stack.push(Open::TemplateExpr);
                return (i + 2, Prev::Operator);
            }
            _ => i += 1,
        }
    }
    *unterminated = true;
    (i, Prev::Value)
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
