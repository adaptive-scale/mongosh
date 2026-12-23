//! Source preparation for QuickJS evaluation.

use oxc_allocator::Allocator;
use oxc_ast::{ast::Statement, AstKind};
use oxc_parser::{ParseOptions, Parser};
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType};
use scan::{is_ident_part, rewrite};

mod frame;
mod scan;

#[cfg(test)]
use scan::is_incomplete;
pub(crate) use scan::{scan, Scan};
pub(crate) use scan::{PreparedSource, SourceMap};

pub(crate) fn prepare(src: &str, repl: bool, scan: Option<Scan>) -> Result<PreparedSource<'_>, String> {
    let mut scanned = scan.unwrap_or_else(|| scan::scan(src));
    if let Some(message) = syntax_diagnostic(src, repl, &mut scanned) {
        return Err(message);
    }
    completion_edits(src, &mut scanned);
    Ok(rewrite(src, Some(scanned)))
}

fn tail<'ast, 'src>(statements: &'ast [Statement<'src>]) -> Option<&'ast Statement<'src>> {
    statements.iter().rfind(|statement| !matches!(statement, Statement::EmptyStatement(_)))
}

fn assign_completion(statement: &Statement<'_>, name: &str, scan: &mut Scan) {
    match statement {
        Statement::ExpressionStatement(expression) => {
            let span = expression.expression.span();
            scan.insert(span.start as usize, format!("{name} = ("));
            scan.insert(span.end as usize, ")".into());
        }
        Statement::BlockStatement(block) => {
            if let Some(statement) = tail(&block.body) {
                assign_completion(statement, name, scan);
            }
        }
        Statement::IfStatement(branch) => {
            assign_completion(&branch.consequent, name, scan);
            if let Some(alternate) = &branch.alternate {
                assign_completion(alternate, name, scan);
            }
        }
        _ => {}
    }
}

fn completion_edits(source: &str, scan: &mut Scan) {
    if !source.contains("finally") && !(source.contains(':') && source.contains("function")) {
        return;
    }
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::cjs()).parse();
    if !parsed.errors.is_empty() {
        return;
    }
    match tail(&parsed.program.body) {
        Some(Statement::TryStatement(statement)) => {
            let Some(finalizer) = &statement.finalizer else { return };
            // A trailing finally block supplies the displayed value in mongosh.
            // Keep the native try/finally control flow for abrupt completion.
            let mut name = "__mongoshCompletion".to_owned();
            while source.contains(&name) {
                name.push('_');
            }
            scan.insert(statement.span.start as usize, format!("{{ let {name}; "));
            if let Some(statement) = tail(&finalizer.body) {
                assign_completion(statement, &name, scan);
            }
            scan.insert(statement.span.end as usize, format!("; {name}; }}"));
        }
        Some(Statement::LabeledStatement(statement)) => {
            let mut body = &statement.body;
            while let Statement::LabeledStatement(label) = body {
                body = &label.body;
            }
            if let Statement::FunctionDeclaration(function) = body {
                if let Some(name) = &function.id {
                    scan.insert(statement.span.end as usize, format!(";{};", name.name));
                }
            }
        }
        _ => {}
    }
}

/// The assertion call at an offset, or the only call there. The engine reports
/// the last position before the call, which can be inside an argument.
pub(crate) fn assertion_at(source: &str, offset: usize) -> Option<std::ops::Range<usize>> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::unambiguous()).parse();
    let analysis = SemanticBuilder::new().build(&parsed.program);
    let mut calls = Vec::new();
    for node in analysis.semantic.nodes() {
        let AstKind::CallExpression(call) = node.kind() else { continue };
        let span = call.span.start as usize..call.span.end as usize;
        if span.contains(&offset) {
            calls.push((matches!(call.callee_name(), Some("assert" | "ok" | "strict")), span));
        }
    }
    let assertion = calls.iter().filter(|(asserts, _)| *asserts).min_by_key(|(_, span)| span.len());
    assertion.or(if let [only] = calls.as_slice() { Some(only) } else { None }).map(|(_, span)| span.clone())
}

pub(crate) fn waits_for_statement(source: &str) -> bool {
    if !source
        .split(|ch| !is_ident_part(ch))
        .any(|word| matches!(word, "class" | "try" | "for" | "while" | "do" | "if" | "switch" | "with"))
    {
        return false;
    }
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::cjs()).parse();
    let end = source.trim_end().len();
    !parsed.errors.is_empty()
        && parsed.errors.iter().all(|error| {
            if error.message == "Missing catch or finally clause" {
                return true;
            }
            error.labels.as_ref().and_then(|labels| labels.first()).is_some_and(|label| label.offset() >= end)
        })
}

fn syntax_diagnostic(src: &str, repl: bool, scan: &mut Scan) -> Option<String> {
    let has_class = src.contains("class");
    let check_bindings = src.contains("let") || src.contains("const") || has_class;
    let strict = src.contains("use strict");
    let check_commands = src.contains("use") || src.contains("show");
    if !check_bindings && !strict && !check_commands {
        return None;
    }

    let allocator = Allocator::default();
    let options = ParseOptions { allow_return_outside_function: true, ..ParseOptions::default() };
    let parsed = Parser::new(&allocator, src, SourceType::cjs()).with_options(options).parse();
    if has_class && parsed.errors.is_empty() {
        for statement in &parsed.program.body {
            if let Statement::ClassDeclaration(class) = statement {
                if let Some(name) = &class.id {
                    scan.insert(class.span.start as usize, format!("var {} = ", name.name));
                    scan.insert(class.span.end as usize, format!(";{};", name.name));
                }
            }
        }
    }
    let analysis = (!parsed.panicked && (check_bindings || strict))
        .then(|| SemanticBuilder::new().with_check_syntax_error(true).build(&parsed.program));

    if check_bindings {
        if let Some(position) = parsed
            .errors
            .iter()
            .find(|error| error.message == "Missing initializer in const declaration")
            .and_then(|error| error.labels.as_ref()?.first())
            .map(|label| label.offset() + label.len())
        {
            let source = if repl { format!("{src}\n") } else { src.to_owned() };
            return Some(frame::syntax_frame(&source, "Missing initializer in const declaration.", position));
        }
        if let Some(position) = analysis.as_ref().and_then(|analysis| {
            analysis
                .errors
                .iter()
                .find(|error| error.message.starts_with("`let` cannot be declared as a variable name"))
                .and_then(|error| Some(error.labels.as_ref()?.first()?.offset()))
        }) {
            let source = if repl { format!("{src}\n") } else { src.to_owned() };
            return Some(frame::syntax_frame(&source, "'let' is disallowed as a lexically bound name.", position));
        }
        if let Some((name, offset)) =
            analysis.as_ref().and_then(|analysis| duplicate_top_level_binding(&analysis.semantic))
        {
            return Some(frame::duplicate_binding_message(src, &name, offset));
        }
    }
    if strict {
        let errors = parsed.errors.iter().chain(analysis.iter().flat_map(|analysis| &analysis.errors));
        if let Some(message) = strict_syntax_diagnostic(
            src,
            repl,
            errors.filter_map(|error| {
                let label = error.labels.as_ref()?.first()?;
                Some((label.offset(), label.len(), error.message.as_ref()))
            }),
        ) {
            return Some(message);
        }
    }
    if check_commands {
        let semicolons = parsed.errors.iter().filter_map(|error| {
            if !error.message.starts_with("Expected a semicolon") {
                return None;
            }
            Some(error.labels.as_ref()?.first()?.offset())
        });
        return bare_command_diagnostic(src, semicolons);
    }
    None
}

fn duplicate_top_level_binding(semantic: &oxc_semantic::Semantic<'_>) -> Option<(String, usize)> {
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
fn bare_command_diagnostic(src: &str, mut missing_semicolons: impl Iterator<Item = usize>) -> Option<String> {
    missing_semicolons.find_map(|offset| {
        let before = src.get(..offset)?.trim_end();
        let previous = before.rsplit(|c| !is_ident_part(c)).next()?;
        matches!(previous, "use" | "show").then(|| frame::syntax_frame(src, "Missing semicolon.", before.len()))
    })
}

fn strict_syntax_diagnostic<'a>(
    src: &str,
    repl: bool,
    errors: impl Iterator<Item = (usize, usize, &'a str)>,
) -> Option<String> {
    errors
        .filter_map(|(mut offset, len, message)| {
            let labeled = src.get(offset..offset + len)?;
            let text = match message {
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
                frame::syntax_frame(&format!("{src}\n"), &text, offset)
            } else {
                frame::syntax_frame(src, &text, offset)
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewrite_toplevel(source: &str) -> std::borrow::Cow<'_, str> {
        prepare(source, false, None).unwrap().code
    }

    #[test]
    fn finds_the_assertion_around_a_position() {
        let find = |source: &str, offset| assertion_at(source, offset).map(|range| source[range].to_owned());
        let nested = "check(assert.ok(Math.max(0, 0)))";
        assert_eq!(find(nested, nested.find("max").unwrap()).as_deref(), Some("assert.ok(Math.max(0, 0))"));
        assert_eq!(find("let is = f; is(0)", 12).as_deref(), Some("is(0)"));
        // It is not clear which of these calls failed.
        assert_eq!(find("a(b(c(0)))", 4), None);
        assert_eq!(find("assert(0)", 20), None);
    }

    #[test]
    fn maps_generated_columns_after_a_rewrite() {
        let source = "const emoji = '🦊'; value.missing()";
        let prepared = rewrite(source, None);
        let column = prepared.code[..prepared.code.find("missing").unwrap()].encode_utf16().count();
        let original = source[..source.find("missing").unwrap()].encode_utf16().count();
        assert_eq!(prepared.map.original_column(source, 0..source.len(), column), original);
    }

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
        assert_eq!(
            rewrite_toplevel("class A extends class { a() {} } {}; new A()"),
            "var A = class A extends class { a() {} } {};A;; new A()"
        );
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
    fn slash_after_a_control_header_starts_a_regex() {
        assert!(!is_incomplete(r#"if (true) /[(]/.test("x")"#));
        assert!(!is_incomplete(r"obj.if(true) / 2"));
        let literal = "if (1) /`/.test('x');\nconst s = `\nlet a = 1\nfunction f() {}\n`;";
        assert_eq!(rewrite_toplevel(literal), literal.replacen("const", "var", 1));
        let interpolation = "`${/[`]/.test(x)}`; let n = 1";
        assert_eq!(rewrite_toplevel(interpolation), interpolation.replace("let", "var"));
    }

    #[test]
    fn waits_for_guarded_statements_after_other_tokens() {
        for header in ["/* note */ if (false)", "let n = 0; if (n)", "label: if (false)"] {
            assert!(waits_for_statement(header), "{header}");
            assert!(!waits_for_statement(&format!("{header}\n  work()")), "{header}");
        }
        assert!(!waits_for_statement("const label = 'if'"));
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
    fn cached_scan_keeps_the_final_rewrite_and_detects_a_closing_line() {
        let mut source = "let values = [".to_owned();
        let mut scanned = scan(&source);
        for line in ["42,", "/* \u{1f98a} */ 7,", "'not a delimiter: ]',"] {
            source.push('\n');
            source.push_str(line);
            scanned = scanned.extend(&source, line);
            assert!(scanned.incomplete);
        }
        let line = "]; values.length";
        source.push('\n');
        source.push_str(line);
        scanned = scanned.extend(&source, line);
        assert!(!scanned.incomplete);
        let prepared = prepare(&source, true, Some(scanned)).unwrap();
        assert_eq!(prepared.code, source.replacen("let", "var", 1));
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
