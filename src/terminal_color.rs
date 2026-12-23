//! Terminal color capabilities and interactive input styling.

use std::{
    borrow::Cow,
    io::{self, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        LazyLock,
    },
};

use regex::Regex;

pub(crate) fn enabled(stdout_tty: bool) -> bool {
    if !stdout_tty {
        return false;
    }
    if let Ok(force) = std::env::var("FORCE_COLOR") {
        match force.as_str() {
            "false" | "0" => return false,
            "" | "true" | "1" | "2" | "3" => return true,
            _ => {}
        }
    }
    !std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
        && std::env::var("TERM").map_or(true, |term| term != "dumb")
}

static TITLE_ENABLED: AtomicBool = AtomicBool::new(false);

pub(crate) struct Title;

impl Title {
    pub(crate) fn set(stdout_tty: bool) -> Option<Self> {
        if stdout_tty && std::env::var("TERM").is_ok_and(|term| !term.is_empty() && term != "dumb") {
            let _ = write!(io::stdout(), "\x1b]0;mongo-sh \x07");
            let _ = io::stdout().flush();
            TITLE_ENABLED.store(true, Ordering::Relaxed);
            Some(Self)
        } else {
            None
        }
    }
}

impl Drop for Title {
    fn drop(&mut self) {
        reset_title();
    }
}

pub(crate) fn reset_title() {
    if TITLE_ENABLED.swap(false, Ordering::Relaxed) {
        let _ = write!(io::stdout(), "\x1b]0;\x07");
        let _ = io::stdout().flush();
    }
}

pub(crate) fn highlight(line: &str) -> Cow<'_, str> {
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?x)
        (?P<comment>//[^\r\n]* | /\* (?s:.*?) (?:\*/|\z))
        | (?P<string> "(?:\\.|[^"\\])*"? | '(?:\\.|[^'\\])*'? | `(?:\\.|[^`\\])*`?)
        | (?P<number> (?: 0[xX][[:xdigit:]_]+ | 0[bB][01_]+ | 0[oO][0-7_]+ |
              [0-9][0-9_]*(?:\.[0-9_]*)?(?:[eE][+-]?[0-9_]+)? ) n?)
        | (?P<word> [\p{XID_Start}_$][\p{XID_Continue}$]*)
        "#,
        )
        .expect("valid highlighting expression")
    });
    TOKENS.replace_all(line, |captures: &regex::Captures<'_>| {
        let token = captures.get(0).expect("matched token");
        let text = token.as_str();
        let style = if captures.name("comment").is_some() {
            Some((90, 39))
        } else if captures.name("string").is_some() {
            Some((32, 39))
        } else if captures.name("number").is_some()
            || matches!(text, "true" | "false" | "null" | "undefined")
            || line[token.end()..].trim_start().starts_with(':')
        {
            Some((33, 39))
        } else if matches!(
            text,
            "let"
                | "const"
                | "var"
                | "function"
                | "class"
                | "new"
                | "return"
                | "async"
                | "await"
                | "if"
                | "else"
                | "for"
                | "while"
                | "throw"
                | "try"
                | "catch"
        ) {
            Some((36, 39))
        } else {
            None
        };
        match style {
            Some((color, reset)) => format!("\x1b[{color}m{text}\x1b[{reset}m"),
            None => text.to_owned(),
        }
    })
}
