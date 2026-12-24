//! Render ICU output as strings or ECMAScript format parts.

use std::{fmt, ops::Range};

use rquickjs::{Array, Ctx, IntoJs, Result, Value};
use writeable::{Part, PartsWrite, Writeable};

use crate::js::{array, object};

/// The part a character forms when it stands next to a number or a currency.
fn separate_part(ch: char) -> Option<&'static str> {
    match ch {
        '-' | '\u{2212}' => Some("minusSign"),
        '+' => Some("plusSign"),
        '(' | ')' | '\u{61c}' | '\u{200e}' | '\u{200f}' => Some("literal"),
        _ if ch.is_whitespace() => Some("literal"),
        _ => None,
    }
}

#[derive(Default)]
struct PartSink {
    text: String,
    parts: Vec<(Range<usize>, Part)>,
}

impl fmt::Write for PartSink {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.text.push_str(text);
        Ok(())
    }
}

impl PartsWrite for PartSink {
    type SubPartsWrite = Self;

    fn with_part(&mut self, part: Part, mut write: impl FnMut(&mut Self) -> fmt::Result) -> fmt::Result {
        let start = self.text.len();
        write(self)?;
        if start != self.text.len() {
            self.parts.push((start..self.text.len(), part));
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Formatted {
    parts: Vec<(&'static str, String)>,
}

impl Formatted {
    pub(super) fn write(value: impl Writeable, map: impl Fn(Part) -> Option<&'static str>) -> Self {
        let mut sink = PartSink::default();
        value.write_to_parts(&mut sink).expect("writing to a string cannot fail");
        let mut spans: Vec<_> = sink.parts.into_iter().filter_map(|(range, part)| Some((range, map(part)?))).collect();
        spans.sort_by_key(|(range, _)| (range.start, std::cmp::Reverse(range.end)));
        let mut output = Self::default();
        let mut spans = spans.into_iter().peekable();
        let mut active = Vec::new();
        let mut offset = 0;
        while offset < sink.text.len() {
            while active.last().is_some_and(|(end, _)| *end == offset) {
                active.pop();
            }
            while spans.peek().is_some_and(|(range, _)| range.start == offset) {
                let (range, kind) = spans.next().expect("span starts at the current offset");
                active.push((range.end, kind));
            }
            let (limit, kind) = active.last().copied().unwrap_or((sink.text.len(), "literal"));
            let end = limit.min(spans.peek().map_or(sink.text.len(), |(range, _)| range.start));
            output.push(kind, &sink.text[offset..end]);
            offset = end;
        }
        output
    }

    /// Name the text around the number as the currency. ICU does not mark it.
    pub(super) fn mark_currency(&mut self) {
        for (kind, text) in std::mem::take(&mut self.parts) {
            let currency = text.trim_matches(|ch| separate_part(ch).is_some());
            if kind != "literal" || currency.is_empty() {
                self.push(kind, &text);
                continue;
            }
            let start = text.len() - text.trim_start_matches(|ch| separate_part(ch).is_some()).len();
            self.push(kind, &text[..start]);
            self.push("currency", currency);
            self.push(kind, &text[start + currency.len()..]);
        }
    }

    /// Give every sign a part of its own. ICU joins it with direction marks,
    /// and leaves it in the text around some amounts.
    pub(super) fn split_signs(&mut self) {
        for (kind, text) in std::mem::take(&mut self.parts) {
            if !matches!(kind, "literal" | "minusSign" | "plusSign") {
                self.push(kind, &text);
                continue;
            }
            let mut rest = text.as_str();
            while let Some(first) = rest.chars().next() {
                let part = separate_part(first).unwrap_or(kind);
                let end = rest.find(|ch| separate_part(ch).unwrap_or(kind) != part).unwrap_or(rest.len());
                self.push(part, &rest[..end]);
                rest = &rest[end..];
            }
        }
    }

    pub(super) fn push(&mut self, kind: &'static str, value: &str) {
        if !value.is_empty() {
            self.parts.push((kind, value.to_owned()));
        }
    }

    pub(super) fn array<'js>(&self, ctx: &Ctx<'js>) -> Result<Array<'js>> {
        let part = |(kind, value): &(&str, String)| -> Result<_> {
            Ok(object!(ctx; "type" => *kind, "value" => value.as_str()))
        };
        array(ctx, self.parts.iter().map(part))
    }

    /// What a formatter gives to JavaScript: the parts, or their text.
    pub(super) fn into_js<'js>(self, ctx: &Ctx<'js>, parts: bool) -> Result<Value<'js>> {
        if parts {
            Ok(self.array(ctx)?.into_value())
        } else {
            self.string().into_js(ctx)
        }
    }

    pub(super) fn string(&self) -> String {
        self.parts.iter().map(|(_, text)| text.as_str()).collect()
    }

    pub(super) fn parts(&self) -> &[(&'static str, String)] {
        &self.parts
    }

    pub(super) fn replace(&mut self, field: &str, from: &str, to: &str) {
        for (_, value) in self.parts.iter_mut().filter(|(kind, value)| *kind == field && value == from) {
            to.clone_into(value);
        }
    }

    pub(super) fn unpad(&mut self, field: &str, zero: &str) {
        for (kind, value) in &mut self.parts {
            if *kind == field && value.starts_with(zero) {
                let unpadded = value.trim_start_matches(zero);
                if !unpadded.is_empty() {
                    *value = unpadded.to_owned();
                }
            }
        }
    }
}
