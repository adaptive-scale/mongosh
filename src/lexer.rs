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

use oxc_allocator::Allocator;
use oxc_parser::{ParseOptions, Parser};
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Prev {
    /// Start of input.
    None,
    /// Identifier, number, string, template, regex, `)` or `]`: a value just
    /// ended, so a following `/` is a division.
    Value,
    /// Keyword after which an expression starts (`return`, `typeof`, ...).
    Keyword,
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
    Bracket,
    Block,
    Object,
    /// `{` opening the body of a top-level class or function declaration.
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

struct Scan {
    edits: Vec<Edit>,
    incomplete: bool,
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_ident_part(c: char) -> bool {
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

fn scan(src: &str) -> Scan {
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    let n = chars.len();
    let at = |i: usize| -> char {
        if i < n {
            chars[i].1
        } else {
            '\0'
        }
    };
    let pos = |i: usize| -> usize {
        if i < n {
            chars[i].0
        } else {
            src.len()
        }
    };

    let mut edits = Vec::new();
    let mut stack: Vec<Open> = Vec::new();
    let mut prev = Prev::None;
    let mut last_punctuation = None;
    // Name of a top-level class/function declaration whose body is next.
    let mut pending_decl = None;
    let mut incomplete_header = false;
    let mut after_async = false;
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
                Prev::Keyword | Prev::Operator => false,
            };

        if c == '\'' || c == '"' {
            i += 1;
            while i < n && at(i) != c && !is_line_terminator(at(i)) {
                if at(i) == '\\' {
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
            i = scan_template(&at, n, i, &mut stack, &mut unterminated);
            prev = Prev::Value;
            continue;
        }

        if c == '/' {
            let regex_allowed = matches!(prev, Prev::None | Prev::Operator | Prev::Keyword | Prev::Semicolon)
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

            let declares = (statement_start || after_async) && !after_dot;
            after_async = false;
            if declares && matches!(word, "const" | "let" | "class" | "async" | "function") {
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
                    "class" if is_ident_start(next) => {
                        let name = name_at(j);
                        if name != "extends" {
                            edits.push(Edit { start: pos(start), end: pos(start), text: format!("var {name} = ") });
                            pending_decl = Some(name);
                        }
                    }
                    "async" if !lookahead.line_break && name_at(j) == "function" => {
                        after_async = true;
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
                            pending_decl = Some(name);
                            k += name.chars().count();
                            skip_trivia(at, n, &mut k);
                        }
                        incomplete_header = k == n;
                    }
                    _ => {}
                }
            }

            prev = if !after_dot && EXPRESSION_KEYWORDS.contains(&word) { Prev::Keyword } else { Prev::Value };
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
                stack.push(Open::Paren);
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
                stack.pop();
                if c == ')' && stack.is_empty() && pending_decl.is_some() {
                    let mut next = i + 1;
                    skip_trivia(at, n, &mut next);
                    incomplete_header = next == n;
                }
                prev = Prev::Value;
            }
            '}' => match stack.pop() {
                Some(Open::TemplateExpr) => {
                    i += 1;
                    i = scan_template(&at, n, i, &mut stack, &mut unterminated);
                    prev = Prev::Value;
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
    Scan { edits, incomplete: unterminated || incomplete_header || !stack.is_empty() || dangling_operator }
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
) -> usize {
    while i < n {
        match at(i) {
            '\\' => i += 2,
            '`' => return i + 1,
            '$' if at(i + 1) == '{' => {
                stack.push(Open::TemplateExpr);
                return i + 2;
            }
            _ => i += 1,
        }
    }
    *unterminated = true;
    i
}

/// Does this input need more lines before it can be evaluated?
pub fn is_incomplete(src: &str) -> bool {
    scan(src).incomplete
}

/// Find the first lexical conflict in one script before making its bindings
/// compatible with declarations on later REPL lines or in later files.
pub fn duplicate_top_level_binding(src: &str) -> Option<(String, usize)> {
    if !src.contains("let") && !src.contains("const") && !src.contains("class") {
        return None;
    }

    let allocator = Allocator::default();
    let options = ParseOptions { allow_return_outside_function: true, ..ParseOptions::default() };
    let parsed = Parser::new(&allocator, src, SourceType::cjs()).with_options(options).parse();
    if parsed.panicked {
        return None;
    }
    let semantic = SemanticBuilder::new().build(&parsed.program).semantic;
    let scopes = semantic.scoping();
    scopes
        .get_bindings(scopes.root_scope_id())
        .values()
        .filter_map(|&symbol| {
            let declarations = scopes.symbol_redeclarations(symbol);
            let mut seen_lexical = false;
            for (index, declaration) in declarations.iter().enumerate() {
                let flags = declaration.flags;
                let lexical = flags.is_class() || flags.is_variable() && !flags.is_function_scoped_declaration();
                if index > 0 && (lexical || seen_lexical) {
                    return Some((scopes.symbol_name(symbol), declaration.span.start as usize));
                }
                seen_lexical |= lexical;
            }
            None
        })
        .min_by_key(|&(_, offset)| offset)
        .map(|(name, offset)| (name.to_owned(), offset))
}

/// Script files parse bare use/show statements as JavaScript. Match the
/// semicolon diagnostic that mongosh emits for these invalid statements.
pub fn shell_command_syntax_diagnostic(src: &str) -> Option<String> {
    if !src.contains("use") && !src.contains("show") {
        return None;
    }
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, src, SourceType::cjs()).parse();
    parsed.errors.iter().find_map(|error| {
        if !error.message.starts_with("Expected a semicolon") {
            return None;
        }
        let label = error.labels.as_ref()?.first()?;
        let offset = label.offset();
        let before = src.get(..offset)?.trim_end();
        let previous = before.rsplit(|c| !is_ident_part(c)).next()?;
        matches!(previous, "use" | "show")
            .then(|| crate::errors::format::syntax_frame(src, "Missing semicolon.", before.len()))
    })
}

pub fn strict_syntax_diagnostic(src: &str, repl: bool) -> Option<String> {
    if !src.contains("use strict") {
        return None;
    }
    let allocator = Allocator::default();
    let options = ParseOptions { allow_return_outside_function: true, ..ParseOptions::default() };
    let parsed = Parser::new(&allocator, src, SourceType::cjs()).with_options(options).parse();
    let mut errors = parsed.errors;
    if !parsed.panicked {
        errors.extend(SemanticBuilder::new().with_check_syntax_error(true).build(&parsed.program).errors);
    }
    errors
        .into_iter()
        .filter_map(|error| {
            let label = error.labels.as_ref()?.first()?;
            let mut offset = label.offset();
            let labeled = src.get(offset..offset + label.len())?;
            let text = match error.message.as_ref() {
                "'0'-prefixed octal literals and octal escape sequences are deprecated" | "Invalid escape sequence"
                    if labeled.starts_with(['"', '\'']) =>
                {
                    let mut chars = labeled.bytes().enumerate();
                    let escape = loop {
                        let (_, byte) = chars.next()?;
                        if byte == b'\\' {
                            let (index, next) = chars.next()?;
                            if next.is_ascii_digit() {
                                break index;
                            }
                        }
                    };
                    offset += escape;
                    r"The only valid numeric escape in strict mode is '\0'.".to_owned()
                }
                "'0'-prefixed octal literals and octal escape sequences are deprecated"
                | "Decimals with leading zeros are not allowed in strict mode" => {
                    "Legacy octal literals are not allowed in strict mode.".into()
                }
                "'with' statements are not allowed" => "'with' in strict mode.".into(),
                "Delete of an unqualified identifier in strict mode." => {
                    offset = src[..offset].rfind("delete")?;
                    "Deleting local variable in strict mode.".into()
                }
                message if message.ends_with("' is reserved") && message.starts_with("The keyword '") => {
                    format!("Unexpected reserved word '{labeled}'.")
                }
                _ => return None,
            };
            Some((offset, text))
        })
        .min_by_key(|(offset, _)| *offset)
        .map(|(offset, text)| {
            if repl {
                crate::errors::format::syntax_frame(&format!("{src}\n"), &text, offset)
            } else {
                crate::errors::format::syntax_frame(src, &text, offset)
            }
        })
}

/// Rewrite top-level lexical declarations to `var` bindings.
pub fn rewrite_toplevel(src: &str) -> String {
    let edits = scan(src).edits;
    if edits.is_empty() {
        return src.to_string();
    }
    let mut out = String::with_capacity(src.len() + 16);
    let mut cursor = 0;
    for edit in edits {
        out.push_str(&src[cursor..edit.start]);
        out.push_str(&edit.text);
        cursor = edit.end;
    }
    out.push_str(&src[cursor..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_top_level_declarations() {
        assert_eq!(rewrite_toplevel("let a = 1"), "var a = 1");
        assert_eq!(rewrite_toplevel("const a = 1; let b = 2"), "var a = 1; var b = 2");
        assert_eq!(rewrite_toplevel("const {a, b} = o"), "var {a, b} = o");
        assert_eq!(rewrite_toplevel("let [x] = arr"), "var [x] = arr");
        assert_eq!(rewrite_toplevel("x = 1\nlet y = 2"), "x = 1\nvar y = 2");
    }

    #[test]
    fn leaves_nested_declarations_alone() {
        assert_eq!(rewrite_toplevel("for (let i = 0; i < 3; i++) {}"), "for (let i = 0; i < 3; i++) {}");
        assert_eq!(rewrite_toplevel("{ let a = 1 }"), "{ let a = 1 }");
        assert_eq!(rewrite_toplevel("function f() { const a = 1 }"), "function f() { const a = 1 };f;");
        assert_eq!(rewrite_toplevel("x => { let a = 1 }"), "x => { let a = 1 }");
    }

    #[test]
    fn ignores_keywords_inside_literals() {
        assert_eq!(rewrite_toplevel("'let a = 1'"), "'let a = 1'");
        assert_eq!(rewrite_toplevel("`const ${1} let`"), "`const ${1} let`");
        assert_eq!(rewrite_toplevel("// let a\n/* const b */ 1"), "// let a\n/* const b */ 1");
        assert_eq!(rewrite_toplevel("x = /let a/.test(s)"), "x = /let a/.test(s)");
        assert_eq!(rewrite_toplevel("obj.let = 1"), "obj.let = 1");
    }

    #[test]
    fn rewrites_class_declarations() {
        assert_eq!(rewrite_toplevel("class A {}"), "var A = class A {};A;");
        assert_eq!(
            rewrite_toplevel("class A extends B { m() { return {} } }\nnew A()"),
            "var A = class A extends B { m() { return {} } };A;\nnew A()"
        );
        assert_eq!(rewrite_toplevel("x = class {}"), "x = class {}");
        assert_eq!(rewrite_toplevel("var A = class B {}"), "var A = class B {}");
    }

    #[test]
    fn function_declarations_become_the_value_of_the_line() {
        assert_eq!(rewrite_toplevel("function f(a = {}) { return {} }"), "function f(a = {}) { return {} };f;");
        assert_eq!(rewrite_toplevel("async function h() {}"), "async function h() {};h;");
        assert_eq!(rewrite_toplevel("function* gen() {}"), "function* gen() {};gen;");
        assert_eq!(rewrite_toplevel("x = function () {}"), "x = function () {}");
        assert_eq!(rewrite_toplevel("(function f() {})()"), "(function f() {})()");
        assert_eq!(rewrite_toplevel("function f() { function g() {} }"), "function f() { function g() {} };f;");
    }

    #[test]
    fn declaration_lookahead_skips_comments() {
        assert_eq!(
            rewrite_toplevel("let /* binding */ value = 1; function* /* name */ gen() {}"),
            "var /* binding */ value = 1; function* /* name */ gen() {};gen;"
        );
        assert_eq!(
            rewrite_toplevel("async /* declaration */ function f() {}\rlet x = 1"),
            "async /* declaration */ function f() {};f;\rvar x = 1"
        );
    }

    #[test]
    fn slash_after_an_object_is_division() {
        assert_eq!(rewrite_toplevel("const quotient = {} / 2; let count = 1"), "var quotient = {} / 2; var count = 1");
        assert_eq!(rewrite_toplevel("{ f() } /let = [1]/; const count = 1"), "{ f() } /let = [1]/; var count = 1");
    }

    #[test]
    fn detects_continuations_before_trailing_comments() {
        assert!(is_incomplete("let n = // choose a value"));
        assert!(is_incomplete("db.items. /* choose a method */"));
        assert!(!is_incomplete("let n = 1 // comment ending with +"));
    }

    #[test]
    fn template_interpolation_keeps_depth() {
        assert_eq!(rewrite_toplevel("`${ {a: 1}.a }`; let b = 1"), "`${ {a: 1}.a }`; var b = 1");
    }

    #[test]
    fn detects_incomplete_input() {
        assert!(is_incomplete("db.coll.find({"));
        assert!(is_incomplete("function f() {"));
        assert!(is_incomplete("function f"));
        assert!(is_incomplete("function f() // body follows"));
        assert!(is_incomplete("[1, 2,"));
        assert!(is_incomplete("`abc"));
        assert!(is_incomplete("/* comment"));
        assert!(is_incomplete("db.coll.find()."));
        assert!(is_incomplete("x = 1 +"));
        assert!(is_incomplete("`a ${ {"));
    }

    #[test]
    fn detects_complete_input() {
        assert!(!is_incomplete("db.coll.find({})"));
        assert!(!is_incomplete("x = '{'"));
        assert!(!is_incomplete("x = /[{]/"));
        assert!(!is_incomplete("// {"));
        assert!(!is_incomplete("i++"));
        assert!(!is_incomplete("`a ${ {b: 1}.b } c`"));
        assert!(!is_incomplete("show dbs"));
        assert!(!is_incomplete("function f();"));
        assert!(!is_incomplete("x = 1e-5"));
    }
}
