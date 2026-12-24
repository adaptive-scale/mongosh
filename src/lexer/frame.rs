//! Syntax error messages that show the source around the error.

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
