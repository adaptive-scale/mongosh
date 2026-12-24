//! Syntax errors that QuickJS does not find, or describes in another way than mongosh.

use oxc_allocator::Allocator;
use oxc_ast::ast::{Program, Statement};
use oxc_diagnostics::OxcDiagnostic;
use oxc_parser::{ParseOptions, Parser};
use oxc_semantic::{Semantic, SemanticBuilder};
use oxc_span::SourceType;

use super::{
    frame,
    scan::{is_ident_part, Scan},
};

/// A syntax error, with the source that it is about.
struct Problem<'a> {
    offset: usize,
    len: usize,
    message: &'a str,
}

fn problems(errors: &[OxcDiagnostic]) -> Vec<Problem<'_>> {
    let problem = |error: &'_ OxcDiagnostic| {
        let label = error.labels.as_ref()?.first()?;
        Some((label.offset(), label.len()))
    };
    errors
        .iter()
        .filter_map(|error| problem(error).map(|(offset, len)| Problem { offset, len, message: &error.message }))
        .collect()
}

/// Return the message for a syntax error. Also mark in `scan` how class
/// declarations become variables of the shell.
pub(super) fn check(src: &str, repl: bool, scan: &mut Scan) -> Option<String> {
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
        declare_classes(&parsed.program, scan);
    }
    let analysis = (!parsed.panicked && (check_bindings || strict))
        .then(|| SemanticBuilder::new().with_check_syntax_error(true).build(&parsed.program));
    let parsing = problems(&parsed.errors);
    let meaning = analysis.as_ref().map_or_else(Vec::new, |analysis| problems(&analysis.errors));

    let bindings = || {
        binding_problem(&parsing, &meaning).map(|(message, offset)| describe(src, repl, message, offset)).or_else(
            || {
                let (name, offset) = duplicate_top_level_binding(&analysis.as_ref()?.semantic)?;
                Some(frame::duplicate_binding_message(src, &name, offset))
            },
        )
    };
    let strict_rules = || {
        let broken = parsing.iter().chain(&meaning).filter_map(|problem| strict_problem(src, problem));
        let (offset, message) = broken.min_by_key(|(offset, _)| *offset)?;
        Some(describe(src, repl, &message, offset))
    };
    None.or_else(|| check_bindings.then(bindings).flatten())
        .or_else(|| strict.then(strict_rules).flatten())
        .or_else(|| check_commands.then(|| bare_command_diagnostic(src, &parsing)).flatten())
}

fn describe(src: &str, repl: bool, message: &str, offset: usize) -> String {
    if repl {
        frame::syntax_frame(&format!("{src}\n"), message, offset)
    } else {
        frame::syntax_frame(src, message, offset)
    }
}

fn declare_classes(program: &Program<'_>, scan: &mut Scan) {
    for statement in &program.body {
        let Statement::ClassDeclaration(class) = statement else { continue };
        if let Some(name) = &class.id {
            scan.insert(class.span.start as usize, format!("var {} = ", name.name));
            scan.insert(class.span.end as usize, format!(";{};", name.name));
        }
    }
}

/// The first wrong `let` or `const` and its position.
fn binding_problem(parsing: &[Problem<'_>], meaning: &[Problem<'_>]) -> Option<(&'static str, usize)> {
    let uninitialized = parsing.iter().find(|problem| problem.message == "Missing initializer in const declaration");
    if let Some(problem) = uninitialized {
        return Some(("Missing initializer in const declaration.", problem.offset + problem.len));
    }
    let named_let =
        meaning.iter().find(|problem| problem.message.starts_with("`let` cannot be declared as a variable name"));
    named_let.map(|problem| ("'let' is disallowed as a lexically bound name.", problem.offset))
}

fn duplicate_top_level_binding(semantic: &Semantic<'_>) -> Option<(String, usize)> {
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
fn bare_command_diagnostic(src: &str, problems: &[Problem<'_>]) -> Option<String> {
    let missing = problems.iter().filter(|problem| problem.message.starts_with("Expected a semicolon"));
    missing.map(|problem| problem.offset).find_map(|offset| {
        let before = src.get(..offset)?.trim_end();
        let previous = before.rsplit(|c| !is_ident_part(c)).next()?;
        matches!(previous, "use" | "show").then(|| frame::syntax_frame(src, "Missing semicolon.", before.len()))
    })
}

/// How mongosh describes something that strict mode does not allow, and where.
fn strict_problem(src: &str, problem: &Problem<'_>) -> Option<(usize, String)> {
    let Problem { offset, len, message } = *problem;
    let labeled = src.get(offset..offset + len)?;
    let at = |message: &str| Some((offset, message.to_owned()));
    match message {
        "'0'-prefixed octal literals and octal escape sequences are deprecated" | "Invalid escape sequence"
            if labeled.starts_with(['"', '\'']) =>
        {
            let escape = numeric_escape(labeled)?;
            Some((offset + escape, r"The only valid numeric escape in strict mode is '\0'.".to_owned()))
        }
        "'0'-prefixed octal literals and octal escape sequences are deprecated"
        | "Decimals with leading zeros are not allowed in strict mode" => {
            at("Legacy octal literals are not allowed in strict mode.")
        }
        "'with' statements are not allowed" => at("'with' in strict mode."),
        "Delete of an unqualified identifier in strict mode." => {
            Some((src[..offset].rfind("delete")?, "Deleting local variable in strict mode.".to_owned()))
        }
        message if message.ends_with("' is reserved") && message.starts_with("The keyword '") => {
            at(&format!("Unexpected reserved word '{labeled}'."))
        }
        _ => None,
    }
}

/// The position of the digit of the first numeric escape in a string literal.
fn numeric_escape(literal: &str) -> Option<usize> {
    let mut bytes = literal.bytes().enumerate();
    while let Some((_, byte)) = bytes.next() {
        if byte == b'\\' {
            let (index, escaped) = bytes.next()?;
            if escaped.is_ascii_digit() {
                return Some(index);
            }
        }
    }
    None
}
