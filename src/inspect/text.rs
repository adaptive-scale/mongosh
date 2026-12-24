use std::{char::decode_utf16, sync::LazyLock};

use regex::Regex;
use rquickjs::{Result, String as JsString};

use crate::js::text::with_code_units;

pub(super) fn paint(text: &str, style: &str) -> String {
    let (begin, end) = match style {
        "special" => (36, 39),
        "number" | "bigint" | "boolean" => (33, 39),
        "undefined" => (90, 39),
        "null" => (1, 22),
        "string" | "symbol" => (32, 39),
        "date" => (35, 39),
        "regexp" => (31, 39),
        "module" => (4, 24),
        _ => return text.to_owned(),
    };
    format!("\x1b[{begin}m{text}\x1b[{end}m")
}

pub(crate) fn remove_colors(text: &str) -> std::borrow::Cow<'_, str> {
    static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9]{1,2}m").unwrap());
    ANSI.replace_all(text, "")
}

pub(super) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub(super) fn width(text: &str, colors: bool) -> usize {
    let text = if colors { remove_colors(text) } else { text.into() };
    text.chars()
        .map(|ch| match u32::from(ch) {
            0x300..=0x36f | 0x200b..=0x200f | 0xfe00..=0xfe0f => 0,
            0x1100..=0x115f
            | 0x2e80..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe30..=0xfe6f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6
            | 0x1f300..=0x1faff
            | 0x20000..=0x3fffd => 2,
            _ => 1,
        })
        .sum()
}

pub(super) fn quote(text: JsString<'_>) -> Result<String> {
    with_code_units(&text, quote_units)
}

pub(super) fn quote_units(units: &[u16]) -> String {
    let contains = |ch: u8| units.contains(&u16::from(ch));
    let quote = if !contains(b'\'') {
        '\''
    } else if !contains(b'"') {
        '"'
    } else if !contains(b'`') && !units.windows(2).any(|p| p == [u16::from(b'$'), u16::from(b'{')]) {
        '`'
    } else {
        '\''
    };
    use std::fmt::Write as _;
    let mut result = String::new();
    result.push(quote);
    for decoded in decode_utf16(units.iter().copied()) {
        match decoded {
            Ok('\u{8}') => result.push_str("\\b"),
            Ok('\t') => result.push_str("\\t"),
            Ok('\n') => result.push_str("\\n"),
            Ok('\u{c}') => result.push_str("\\f"),
            Ok('\r') => result.push_str("\\r"),
            Ok('\\') => result.push_str("\\\\"),
            Ok('\'') if quote == '\'' => result.push_str("\\'"),
            Ok(ch @ ('\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}')) => {
                write!(result, "\\x{:02X}", u32::from(ch)).unwrap();
            }
            Ok(ch) => result.push(ch),
            Err(error) => write!(result, "\\u{:04x}", error.unpaired_surrogate()).unwrap(),
        }
    }
    result.push(quote);
    result
}

pub(super) fn line_indent(value: &str, indentation: usize) -> String {
    if indentation == 0 {
        value.to_owned()
    } else {
        value.replace('\n', &format!("\n{}", " ".repeat(indentation)))
    }
}

pub(super) fn remaining(count: f64, noun: &str) -> String {
    format!("... {count} more {noun}{}", if count > 1.0 { "s" } else { "" })
}
