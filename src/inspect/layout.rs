use rquickjs::{Exception, Object, Result, Value};

use super::{text, Compact, Inspector};
use crate::js::number::{to_index, to_usize};

/// The number of columns for entries of these widths, or none if they stay as they are.
fn column_count(state: &Inspector<'_>, widths: &[usize], entries: usize, compact: f64) -> Option<f64> {
    let total = widths.iter().sum::<usize>() + widths.len() * 2;
    let longest = widths.iter().copied().max()?;
    let actual_max = longest + 2;
    if (actual_max * 3 + state.indentation) as f64 >= state.settings.break_length
        || ((total as f64 / actual_max as f64) <= 5.0 && longest > 6)
    {
        return None;
    }
    let bias = (actual_max as f64 - total as f64 / entries as f64).sqrt();
    let biased_max = (actual_max as f64 - 3.0 - bias).max(1.0);
    let columns = ((2.5 * biased_max * widths.len() as f64).sqrt() / biased_max)
        .round()
        .min(((state.settings.break_length - state.indentation as f64) / actual_max as f64).floor())
        .min(compact * 4.0)
        .min(15.0);
    (columns > 1.0).then_some(columns)
}

/// Put the entries in aligned columns.
fn columns_of(output: &[String], widths: &[usize], columns: usize, align_right: bool) -> Vec<String> {
    let mut column_widths = vec![0; columns];
    for (index, width) in widths.iter().enumerate() {
        let column = &mut column_widths[index % columns];
        *column = (*column).max(*width);
    }
    let row = |(entries, widths): (&[String], &[usize])| {
        let mut line = String::new();
        for (index, entry) in entries.iter().enumerate() {
            let padding = " ".repeat(column_widths[index].saturating_sub(widths[index]));
            let last = index + 1 == entries.len();
            let (before, after) = if align_right { (padding.as_str(), "") } else { ("", padding.as_str()) };
            line.extend([before, entry]);
            if !last {
                line.extend([", ", after]);
            }
        }
        line
    };
    output.chunks(columns).zip(widths.chunks(columns)).map(row).collect()
}

fn group(state: &Inspector<'_>, output: &[String], value: &Object<'_>, compact: f64) -> Result<Option<Vec<String>>> {
    // The last entry tells how many items are left out.
    let trailing = usize::from(state.limits().array_length < output.len() as f64);
    let (items, more) = output.split_at(output.len() - trailing);
    let widths = items.iter().map(|entry| text::width(entry, state.settings.colors)).collect::<Vec<_>>();
    let Some(columns) = column_count(state, &widths, output.len(), compact) else { return Ok(None) };
    if columns.fract() != 0.0 && columns < items.len() as f64 - 1.0 {
        return Err(Exception::throw_type(value.ctx(), "cannot read property 'length' of undefined"));
    }
    let mut align_right = true;
    for index in 0..output.len() {
        let element: Value = value.get(to_index(index))?;
        if !element.is_number() && !element.is_big_int() {
            align_right = false;
            break;
        }
    }
    let mut rows = columns_of(items, &widths, to_usize(columns.ceil()), align_right);
    rows.extend_from_slice(more);
    Ok(Some(rows))
}

fn below_break(state: &Inspector<'_>, output: &[String], start: usize, base: &str) -> bool {
    let mut length = output.len() + start;
    if (length + output.len()) as f64 > state.settings.break_length {
        return false;
    }
    for entry in output {
        let entry = if state.settings.colors { text::remove_colors(entry) } else { entry.as_str().into() };
        length += text::utf16_len(&entry);
        if length as f64 > state.settings.break_length {
            return false;
        }
    }
    !base.contains('\n')
}

pub(super) fn render(
    state: &Inspector<'_>,
    mut output: Vec<String>,
    base: &str,
    open: &str,
    close: &str,
    array: Option<&Object<'_>>,
    depth: usize,
) -> Result<String> {
    let indent = " ".repeat(state.indentation);
    if state.settings.compact == Compact::True {
        let base = if base.is_empty() { String::new() } else { format!(" {base}") };
        if below_break(state, &output, 0, &base) {
            return Ok(format!("{open}{base} {} {close}", output.join(", ")));
        }
        let first =
            if base.is_empty() && text::utf16_len(open) == 1 { " ".into() } else { format!("{base}\n\n{indent}  ") };
        return Ok(format!("{open}{first}{} {close}", output.join(&format!(",\n{indent}  "))));
    }
    if let Compact::Levels(compact) = state.settings.compact {
        if compact >= 1.0 {
            let entries = output.len();
            if let Some(array) = array.filter(|_| entries > 6) {
                if let Some(grouped) = group(state, &output, array, compact)? {
                    output = grouped;
                }
            }
            if (state.current_depth as f64 - depth as f64) < compact && entries == output.len() {
                let start = output.len() + state.indentation + text::utf16_len(open) + text::utf16_len(base) + 10;
                if below_break(state, &output, start, base) {
                    let joined = output.join(", ");
                    if !joined.contains('\n') {
                        let base = if base.is_empty() { String::new() } else { format!("{base} ") };
                        return Ok(format!("{base}{open} {joined} {close}"));
                    }
                }
            }
        }
    }
    let base = if base.is_empty() { String::new() } else { format!("{base} ") };
    Ok(format!("{base}{open}\n{indent}  {}\n{indent}{close}", output.join(&format!(",\n{indent}  "))))
}
