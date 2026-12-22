//! Error display for scripts, interactive input, and JSON output.

use std::{borrow::Cow, fmt::Write};

use rquickjs::{
    function::This,
    object::{Accessor, Filter, Property},
    Atom, CatchResultExt, Class, Coerced, Constructor, Ctx, Exception, Function, Object, Result, Value,
};

use crate::{
    engine::{
        msh,
        source::{self, SourceFrame},
    },
    js::stack::StackBudget,
    shell_core::display_text,
};

pub(crate) fn normalize<'js>(ctx: &Ctx<'js>, thrown: Value<'js>) -> Result<Object<'js>> {
    if thrown.is_error() {
        return thrown.get();
    }
    let text = if thrown.is_undefined() {
        rquickjs::String::from_str(ctx.clone(), "")?.into_value()
    } else if let Some(text) =
        thrown.as_string().filter(|text| !text.to_string().is_ok_and(|text| escape_controls(&text)))
    {
        text.clone().into_value()
    } else {
        let options = Object::new(ctx.clone())?;
        options.set("depth", 6)?;
        options.set("breakLength", f64::INFINITY)?;
        let inspect: Function = msh(ctx).get("inspect")?;
        inspect.call((thrown, options))?
    };
    msh(ctx).get::<_, Constructor>("errorConstructor")?.construct((text,))
}

fn coerced_text(value: &Value<'_>) -> Result<String> {
    let Coerced(text): Coerced<rquickjs::String> = value.get()?;
    display_text(&text)
}

fn error_name(error: &Object<'_>) -> Result<String> {
    let name: Value = error.get("name")?;
    if name.get::<Coerced<bool>>()?.0 {
        coerced_text(&name)
    } else {
        Ok("Error".to_owned())
    }
}

fn source_and_stack<'js>(error: &Object<'js>) -> Result<(Option<Class<'js, SourceFrame>>, String)> {
    let provenance = source::of_error(error)?;
    let stack = raw_stack(error)?;
    let stack = if stack.get::<Coerced<bool>>()?.0 { coerced_text(&stack)? } else { String::new() };
    let frame = stack.lines().next().unwrap_or_default();
    if let Some(position) = regex!(r"(?:\(|\bat )(.+):[0-9]+:[0-9]+\)?\s*$").captures(frame) {
        let location = &position[1];
        // An at-frame with a function name includes the filename in parentheses.
        let location = location.split_once(" (").map_or(location, |(_, location)| location);
        let matches_provenance = match &provenance {
            Some(source) => source.try_borrow()?.filename == location,
            None => false,
        };
        if !matches_provenance {
            let file = source::for_file(error.ctx(), location)?;
            if file.is_some() {
                return Ok((file, stack));
            }
        }
    }
    let source = match provenance {
        Some(frame) => Some(frame),
        None => source::current(error.ctx())?,
    };
    Ok((source, stack))
}

fn source_line(source: &str, index: usize) -> Option<std::ops::Range<usize>> {
    let mut newlines = regex!(r"\r\n|[\n\r\x{2028}\x{2029}]").find_iter(source);
    let start = if index == 0 { 0 } else { newlines.nth(index - 1)?.end() };
    Some(start..newlines.next().map_or(source.len(), |newline| newline.start()))
}

fn source_position(frame: &SourceFrame, capture: &regex::Captures<'_>) -> Option<(std::ops::Range<usize>, usize)> {
    let line = capture[1].parse::<usize>().ok()?.checked_sub(1)?;
    let generated = capture[2].parse::<usize>().ok()?.saturating_sub(1);
    let range = source_line(&frame.source, line)?;
    let column = frame.map.original_column(&frame.source, range.clone(), generated);
    Some((range, column))
}

fn syntax_location(error: &Object<'_>) -> Result<String> {
    let (source, stack) = source_and_stack(error)?;
    if source.as_ref().is_some_and(|frame| frame.try_borrow().is_ok_and(|frame| !frame.syntax_error)) {
        return Ok(String::new());
    }
    let Some(position) = regex!(r":([0-9]+):([0-9]+)").captures(&stack) else { return Ok(String::new()) };
    let fallback = position[2].parse::<usize>().unwrap_or_default().saturating_sub(1);
    let source = source.as_ref().map(Class::try_borrow).transpose()?;
    let mapped = source.as_ref().and_then(|frame| {
        let (range, column) = source_position(frame, &position)?;
        (!frame.source.is_empty()).then_some((&frame.source[range], column))
    });
    let column = mapped.as_ref().map_or(fallback, |(_, column)| *column);
    let line = &position[1];
    let mut result = format!(" ({line}:{column})");
    if let Some((text, _)) = mapped {
        let gutter = line.len();
        result.push_str(&format!("\n\n> {line} | {text}\n  {} | {}^", " ".repeat(gutter), " ".repeat(column)));
    }
    Ok(result)
}

pub(crate) fn duplicate_binding_message(source: &str, name: &str, offset: usize) -> String {
    syntax_frame(source, &format!("Identifier '{name}' has already been declared."), offset)
}

pub(crate) fn syntax_frame(source: &str, reason: &str, offset: usize) -> String {
    const LINE_ENDINGS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];
    let before = source[..offset].replace("\r\n", "\n");
    let line = before.split(LINE_ENDINGS).count();
    let column_text = before.rsplit(LINE_ENDINGS).next().unwrap_or_default();
    let column = column_text.encode_utf16().count();
    let caret_indent: String = column_text.encode_utf16().map(|unit| if unit == 9 { '\t' } else { ' ' }).collect();
    let source = source.replace("\r\n", "\n");
    let lines: Vec<_> = source.split(LINE_ENDINGS).collect();
    let start = line.saturating_sub(3);
    let end = (line + 3).min(lines.len());
    let width = end.to_string().len();
    let mut message = format!("{reason} ({line}:{column})\n");
    for (index, text) in lines.iter().enumerate().take(end).skip(start) {
        let number = index + 1;
        if number == line {
            message.push_str(&format!("\n> {number:>width$} |"));
        } else {
            message.push_str(&format!("\n  {number:>width$} |"));
        }
        if !text.is_empty() {
            message.push(' ');
            message.push_str(text);
        }
        if number == line {
            message.push_str(&format!("\n  {:width$} | {caret_indent}^", ""));
        }
    }
    message
}

fn unit(source: &[u16], index: isize) -> Option<char> {
    usize::try_from(index)
        .ok()
        .and_then(|index| source.get(index))
        .map(|&unit| char::from_u32(u32::from(unit)).unwrap_or(char::REPLACEMENT_CHARACTER))
}

fn space(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}'
}

fn word(ch: Option<char>) -> bool {
    ch.is_some_and(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$'))
}

fn skip_space_before(source: &[u16], mut index: isize) -> isize {
    while unit(source, index).is_some_and(space) {
        index -= 1;
    }
    index
}

/// Find the beginning of a receiver expression ending in a name, property
/// access, indexed value, quoted value, or parenthesized expression.
fn expression_start(source: &[u16], end: isize) -> Option<usize> {
    let mut i = end - 1;
    loop {
        i = skip_space_before(source, i);
        match unit(source, i)? {
            end @ (')' | ']') => {
                let open = if end == ')' { '(' } else { '[' };
                let mut depth = 1;
                i -= 1;
                while let Some(ch) = unit(source, i) {
                    if ch == end {
                        depth += 1;
                    } else if ch == open {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    i -= 1;
                }
                if depth != 0 {
                    return None;
                }
                let before = i - 1;
                i = skip_space_before(source, before);
                let previous = unit(source, i);
                if !word(previous) && !matches!(previous, Some(')' | ']')) {
                    return Some((before + 1) as usize);
                }
            }
            quote @ ('"' | '\'' | '`') => {
                i -= 1;
                while i >= 0 {
                    if unit(source, i) == Some(quote) && unit(source, i - 1) != Some('\\') {
                        return Some(i as usize);
                    }
                    i -= 1;
                }
                return None;
            }
            ch if word(Some(ch)) => {
                while word(unit(source, i)) {
                    i -= 1;
                }
                let word_start = (i + 1) as usize;
                i = skip_space_before(source, i);
                if unit(source, i) != Some('.') {
                    return Some(word_start);
                }
                i -= 1;
                if unit(source, i) == Some('?') {
                    i -= 1;
                }
            }
            _ => return None,
        }
    }
}

fn shorten(text: &str) -> String {
    let units: Vec<_> = text.encode_utf16().collect();
    if units.len() <= 25 || text.chars().all(|ch| word(Some(ch))) {
        return text.to_owned();
    }
    format!("{} ... {}", String::from_utf16_lossy(&units[..14]), String::from_utf16_lossy(&units[units.len() - 6..]))
}

fn describe_call(source: &[u16], from: isize, end: isize) -> Option<(String, bool)> {
    let name = String::from_utf16_lossy(source.get(from as usize..end as usize)?);
    let dot = skip_space_before(source, from - 1);
    let (text, start) = if unit(source, dot) == Some('.') {
        let optional = unit(source, dot - 1) == Some('?');
        let object_end = if optional { dot - 1 } else { dot };
        let start = expression_start(source, object_end)?;
        let object = String::from_utf16_lossy(source.get(start..object_end as usize)?);
        let separator = if optional { "?." } else { "." };
        (format!("{}{separator}{name}", shorten(object.trim_matches(space))), start)
    } else {
        (name, from as usize)
    };
    let prefix = String::from_utf16_lossy(source.get(..start)?);
    Some((text, regex!(r"(^|[^\w$])new\s+$").is_match(&prefix)))
}

fn callee_at(error: &Object<'_>) -> Result<Option<(String, bool)>> {
    let (source, stack) = source_and_stack(error)?;
    let Some(where_) = regex!(r":([0-9]+):([0-9]+)\)?\s*$").captures(stack.split('\n').next().unwrap_or_default())
    else {
        return Ok(None);
    };
    let Some(frame) = source else { return Ok(None) };
    let frame = frame.try_borrow()?;
    let Some((range, column)) = source_position(&frame, &where_) else { return Ok(None) };
    let offset = frame.source[..range.start].encode_utf16().count() as isize;
    let source: Vec<_> = frame.source.encode_utf16().collect();
    let column = column as isize;
    for column in [column, column + 1, column - 1] {
        let mut from = offset.saturating_add(column);
        if unit(&source, from) == Some('.') {
            from += 1;
        }
        if !word(unit(&source, from)) || word(unit(&source, from - 1)) {
            continue;
        }
        let mut end = from;
        while word(unit(&source, end)) {
            end += 1;
        }
        let mut after = end;
        while unit(&source, after).is_some_and(space) {
            after += 1;
        }
        if unit(&source, after) == Some('(') {
            return Ok(describe_call(&source, from, end));
        }
    }
    // On a multiline call the column can be inside the argument list.
    let anchor = (source.len() as isize - 1).min(offset.saturating_add(column - 1));
    let mut depth = 0;
    for i in (0..=anchor).rev().take(4000) {
        match unit(&source, i) {
            Some(')' | ']' | '}') => depth += 1,
            Some('[' | '{') => depth -= 1,
            Some('(') if depth > 0 => depth -= 1,
            Some('(') => {
                let end = skip_space_before(&source, i - 1) + 1;
                let mut from = end;
                while word(unit(&source, from - 1)) {
                    from -= 1;
                }
                return Ok((from != end).then(|| describe_call(&source, from, end)).flatten());
            }
            _ => {}
        }
        if depth < 0 {
            break;
        }
    }
    Ok(None)
}

fn display_message(error: &Object<'_>, name: &str) -> Result<String> {
    let message = coerced_text(&error.get("message")?)?;
    if name == "AggregateError" && message.is_empty() && error.get::<_, Value>("errors")?.is_array() {
        // QuickJS leaves the message empty when Promise.any rejects all inputs.
        // Explicitly constructed AggregateErrors also have an errors field.
        if raw_stack(error)?.is_undefined() {
            return Ok("All promises were rejected".into());
        }
    }
    if name == "TypeError" {
        if let Some(parts) = regex!(r"^cannot read property '(.*)' of (undefined|null)$").captures(&message) {
            return Ok(format!("Cannot read properties of {} (reading '{}')", &parts[2], &parts[1]));
        }
        if let Some(parts) = regex!(r"^cannot set property '(.*)' of (undefined|null)$").captures(&message) {
            return Ok(format!("Cannot set properties of {} (setting '{}')", &parts[2], &parts[1]));
        }
        if matches!(message.as_str(), "not a function" | "not a constructor") {
            if let Some((callee, constructed)) = callee_at(error)? {
                let expected = if constructed || message == "not a constructor" { "constructor" } else { "function" };
                return Ok(format!("{callee} is not a {expected}"));
            }
        }
    }
    Ok(message)
}

/// How a script (--eval, file) reports an error it did not catch.
pub(crate) fn describe<'js>(ctx: &Ctx<'js>, thrown: Value<'js>) -> String {
    uncaught(ctx.clone(), thrown).catch(ctx).unwrap_or_else(|_| "Error: failed to format an error".to_string())
}

/// How a script reports an uncaught error with --json.
pub(crate) fn describe_json<'js>(ctx: &Ctx<'js>, thrown: Value<'js>) -> String {
    let serialize = |thrown| json(ctx.clone(), thrown).map_err(|error| crate::engine::thrown_value(ctx, error));
    // An error can hold values that EJSON rejects. Like mongosh, report why instead.
    serialize(thrown.clone()).or_else(serialize).unwrap_or_else(|_| describe(ctx, thrown))
}

/// How the interactive shell reports an error thrown by a line.
pub(crate) fn describe_interactive<'js>(ctx: &Ctx<'js>, thrown: Value<'js>) -> String {
    interactive(ctx.clone(), thrown)
        .catch(ctx)
        .unwrap_or_else(|_| "Uncaught Error: failed to format an error".to_string())
}

pub fn uncaught<'js>(ctx: Ctx<'js>, thrown: Value<'js>) -> Result<String> {
    let error = normalize(&ctx, thrown)?;
    let name = error_name(&error)?;
    let mut result = format!("{name}: {}", display_message(&error, &name)?);
    if name == "SyntaxError" {
        result.push_str(&syntax_location(&error)?);
    }
    Ok(result)
}

pub fn script_task_error<'js>(ctx: &Ctx<'js>, thrown: Value<'js>, rejection: bool) -> Result<String> {
    if rejection && !thrown.is_error() {
        let reason = coerced_text(&thrown)?;
        return Ok(format!(
            "UnhandledPromiseRejection: This error originated either by throwing inside of an async function without a catch block, or by rejecting a promise which was not handled with .catch(). The promise rejected with the reason \"{}\".\n  code: 'ERR_UNHANDLED_REJECTION'",
            reason,
        ));
    }
    let error = normalize(ctx, thrown)?;
    let mut diagnostic = uncaught(ctx.clone(), error.clone().into_value())?;
    if let Some(stack) = error.get::<_, Value>("stack")?.as_string() {
        let stack = display_text(stack)?;
        for frame in stack.lines().filter(|line| line.trim_start().starts_with("at ")) {
            diagnostic.push('\n');
            diagnostic.push_str(frame);
        }
    }
    Ok(diagnostic)
}

fn headline(text: &str, escape: bool) -> Cow<'_, str> {
    let control = |ch: char| matches!(ch, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}') && !matches!(ch, '\t' | '\n');
    if !escape || !text.chars().any(control) {
        return Cow::Borrowed(text);
    }
    let mut rendered = String::new();
    for ch in text.chars() {
        if control(ch) {
            write!(rendered, "\\x{:02X}", u32::from(ch)).expect("writing to a string cannot fail");
        } else {
            rendered.push(ch);
        }
    }
    Cow::Owned(rendered)
}

fn render<'js>(error: Object<'js>, seen: &mut Vec<Object<'js>>, escape: bool) -> Result<String> {
    let ctx = error.ctx();
    StackBudget::check(ctx)?;
    if seen.contains(&error) {
        return Err(Exception::throw_range(ctx, "Maximum call stack size exceeded"));
    }
    seen.push(error.clone());
    let config: Object = msh(ctx).get("config")?;
    let colored = config.get::<_, Coerced<bool>>("colors")?.0;
    let name = if error.get_prototype().is_none() && error.get::<_, Value>("name")?.is_undefined() {
        "MongoshInternalError".to_owned()
    } else {
        error_name(&error)?
    };
    let shown_name = headline(&name, escape);
    let mut result =
        if colored { format!("\r\x1b[1m\x1b[31m{shown_name}\x1b[39m\x1b[22m") } else { format!("\r{shown_name}") };
    if let Some(code) = error.get::<_, Value>("codeName")?.as_string() {
        result.push_str(&format!("[{}]", headline(&display_text(code)?, escape)));
    }
    result.push_str(": ");
    result.push_str(&headline(&display_message(&error, &name)?, escape));
    if name == "SyntaxError" {
        result.push_str(&syntax_location(&error)?);
        result.push('\n');
    }
    for (field, title) in [
        ("errInfo", "Additional information"),
        ("result", "Result"),
        ("writeErrors", "Write Errors"),
        ("violations", "Violations"),
    ] {
        let value: Value = error.get(field)?;
        let display = match field {
            "result" => value.is_object() && !value.is_function(),
            "writeErrors" => value.as_array().is_some_and(|array| !array.is_empty()),
            _ => value.get::<Coerced<bool>>()?.0,
        };
        if display {
            let label = if colored { format!("\x1b[1m\x1b[33m{title}\x1b[39m\x1b[22m") } else { title.to_owned() };
            let inspect: Function = msh(ctx).get("inspectForDisplay")?;
            let text: String = inspect.call((value,))?;
            result.push_str(&format!("\n{label}: {text}"));
        }
    }
    let cause: Value = error.get("cause")?;
    if cause.is_error() {
        result.push_str("\nCaused by: \n");
        result.push_str(&render(cause.get()?, seen, escape)?);
    }
    seen.pop();
    Ok(result)
}

fn display<'js>(ctx: Ctx<'js>, thrown: Value<'js>, escape: bool) -> Result<String> {
    let marker = 0;
    let _budget = StackBudget::enter(&marker);
    render(normalize(&ctx, thrown)?, &mut Vec::new(), escape)
}

pub fn interactive<'js>(ctx: Ctx<'js>, thrown: Value<'js>) -> Result<String> {
    let text = display(ctx, thrown, true)?;
    if text.contains('\n') {
        Ok(format!("Uncaught:\n{text}"))
    } else {
        Ok(format!("Uncaught {text}"))
    }
}

pub fn json<'js>(ctx: Ctx<'js>, thrown: Value<'js>) -> Result<String> {
    let error = normalize(&ctx, thrown)?;
    let stack: Value = error.get("stack")?;
    let stack = stack.as_string().map(display_text).transpose()?.unwrap_or_default();
    let stack = stack.trim_end_matches(space);
    let name: Value = error.get("name")?;
    let message: Value = error.get("message")?;
    let head = format!("{}: {}", coerced_text(&name)?, coerced_text(&message)?);
    let doc = Object::new(ctx.clone())?;
    for entry in error.own_props::<Atom, Value>(Filter::new().string().symbol().enum_only()) {
        let (key, value) = entry?;
        doc.prop(key, Property::from(value).writable().enumerable().configurable())?;
    }
    doc.set("message", message)?;
    doc.set("stack", if stack.is_empty() { head } else { stack.to_owned() })?;
    doc.set("name", name)?;
    let config: Object = msh(&ctx).get("config")?;
    let relaxed = config.get::<_, Option<String>>("json")?.as_deref() == Some("relaxed");
    let options = Object::new(ctx.clone())?;
    options.set("relaxed", relaxed)?;
    let api: Object = msh(&ctx).get("EJSON")?;
    api.get::<_, Function>("stringify")?.call((This(api), doc, Value::new_null(ctx), 2, options))
}

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    let ctor: Object = msh(ctx).get("errorConstructor")?;
    let prototype: Object = ctor.get("prototype")?;
    let descriptor: Object =
        crate::js::call(&ctx.globals().get("Object")?, "getOwnPropertyDescriptor", (prototype.clone(), "stack"))?;
    msh(ctx).prop("rawErrorStack", Property::from(descriptor.get::<_, Function>("get")?))?;
    prototype.prop("stack", Accessor::from(stack).set(set_stack).configurable())?;
    ctor.set("stackTraceLimit", 10)?;
    msh(ctx).set("formatError", Function::new(ctx.clone(), display)?)
}

pub(crate) fn escape_controls(text: &str) -> bool {
    text.chars().any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
}

fn raw_stack<'js>(error: &Object<'js>) -> Result<Value<'js>> {
    let ctx = error.ctx();
    if crate::js::Intrinsics::get(ctx)?.has_own_property(error.clone(), "stack")? {
        return error.get("stack");
    }
    msh(ctx).get::<_, Function>("rawErrorStack")?.call((This(error.clone()),))
}

fn stack<'js>(This(error): This<Object<'js>>) -> Result<Value<'js>> {
    let ctx = error.ctx();
    let raw = raw_stack(&error)?;
    let Some(raw) = raw.as_string() else { return Ok(raw) };
    let name = error_name(&error)?;
    let message: Value = error.get("message")?;
    let mut formatted = if message.is_undefined() {
        name.clone()
    } else {
        let text = display_message(&error, &name)?;
        if text.is_empty() {
            name.clone()
        } else if name.is_empty() {
            text
        } else {
            format!("{name}: {text}")
        }
    };
    let ctor: Object = msh(ctx).get("errorConstructor")?;
    let limit = ctor.get::<_, Value>("stackTraceLimit")?.as_number().unwrap_or_default().max(0.0) as usize;
    for frame in display_text(raw)?.lines().take(limit) {
        formatted.push('\n');
        formatted.push_str(frame);
    }
    Ok(rquickjs::String::from_str(ctx.clone(), &formatted)?.into_value())
}

fn set_stack<'js>(This(error): This<Object<'js>>, value: Value<'js>) -> Result<()> {
    error.prop("stack", Property::from(value).writable().configurable())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{evaluate, Engine, Input};

    #[test]
    fn a_reused_filename_keeps_the_mapping_for_an_already_thrown_error() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let filename = "reused.js";
            let original = "const fox = '🦊'; ({example: 1}).example()";
            let error = evaluate(&ctx, Input::File { source: original, filename }).unwrap_err();
            evaluate(&ctx, Input::File { source: "let newContents = 1;", filename }).unwrap();

            let (source, stack) = source_and_stack(error.as_object().unwrap()).unwrap();
            let frame = source.unwrap();
            let frame = frame.borrow();
            assert_eq!(frame.source, original);
            let position = regex!(r":([0-9]+):([0-9]+)").captures(&stack).unwrap();
            let (line, column) = source_position(&frame, &position).unwrap();
            let generated = position[2].parse::<usize>().unwrap() - 1;
            // "const" was emitted as "var". Positions after the edit include
            // the two removed code units, even with a supplementary character.
            assert_eq!(line, 0..original.len());
            assert_eq!(column, generated + 2);
        });
    }
}
