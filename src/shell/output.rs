//! Shell result rendering and print helpers.

use rquickjs::{
    function::{Rest, This},
    Array, Coerced, Ctx, Function, Object, Result, Value,
};

use super::{argument, call, js_whitespace};
use crate::{engine::msh, help, native};

mod console;
mod table;

fn config<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    msh(ctx).get("config")
}

fn color(ctx: &Ctx<'_>) -> Result<bool> {
    Ok(config(ctx)?.get::<_, Coerced<bool>>("colors")?.0)
}

pub fn bold(text: &str, color: bool) -> String {
    if color {
        format!("\x1b[1m{text}\x1b[22m")
    } else {
        text.to_owned()
    }
}

pub fn tint(text: &str, code: u8, color: bool) -> String {
    if color {
        format!("\x1b[{code}m{text}\x1b[39m")
    } else {
        text.to_owned()
    }
}

fn unlimited_options(opts: &Object<'_>) -> Result<()> {
    for key in crate::inspect::UNLIMITED_OPTIONS {
        opts.set(key, f64::INFINITY)?;
    }
    Ok(())
}

fn options<'js>(ctx: &Ctx<'js>, display: bool) -> Result<Object<'js>> {
    let config = config(ctx)?;
    let user: Object = config.get("user")?;
    let opts = Object::new(ctx.clone())?;
    opts.set("colors", config.get::<_, Value>("colors")?)?;
    opts.set("breakLength", 80)?;
    if display
        && !config.get::<_, Coerced<bool>>("interactive")?.0
        && config.get::<_, Option<bool>>("inspectBatchFully")?.unwrap_or(true)
    {
        unlimited_options(&opts)?;
    } else {
        opts.set("depth", user.get::<_, Value>("inspectDepth")?)?;
    }
    opts.set("compact", user.get::<_, Value>("inspectCompact")?)?;
    Ok(opts)
}

fn print_options<'js>(ctx: &Ctx<'js>, json: bool) -> Result<Object<'js>> {
    let opts = options(ctx, false)?;
    if json {
        unlimited_options(&opts)?;
        opts.set("compact", false)?;
    }
    Ok(opts)
}

fn inspect<'js>(ctx: &Ctx<'js>, value: Value<'js>, options: Object<'js>) -> Result<String> {
    msh(ctx).get::<_, Function>("inspect")?.call((value, options))
}

fn inspect_for_display<'js>(ctx: Ctx<'js>, value: Value<'js>) -> Result<String> {
    inspect(&ctx, value, options(&ctx, true)?)
}

fn stripped_width(ctx: &Ctx<'_>, value: &str) -> Result<usize> {
    let strip: Function = msh(ctx).get("removeColors")?;
    let stripped: String = strip.call((value,))?;
    Ok(stripped.encode_utf16().count())
}

fn text_table(ctx: &Ctx<'_>, rows: Vec<[String; 2]>, align_right: bool) -> Result<String> {
    let mut widths = [0; 2];
    let mut measured = Vec::with_capacity(rows.len());
    for row in rows {
        let columns = [stripped_width(ctx, &row[0])?, stripped_width(ctx, &row[1])?];
        widths[0] = widths[0].max(columns[0]);
        widths[1] = widths[1].max(columns[1]);
        measured.push((row, columns));
    }
    Ok(measured
        .into_iter()
        .map(|([left, right], [lv, rv])| {
            let left_pad = " ".repeat(widths[0] - lv);
            let right_pad = " ".repeat(widths[1] - rv);
            let text = if align_right {
                format!("{left}{left_pad}  {right_pad}{right}")
            } else {
                format!("{left}{left_pad}  {right}{right_pad}")
            };
            text.trim_end_matches(js_whitespace).to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

fn format_bytes<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<String> {
    const SUFFIXES: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let number: Function = ctx.globals().get("Number")?;
    let bytes: f64 = number.call((value,))?;
    if bytes == 0.0 || bytes.is_nan() {
        return Ok("0 B".to_owned());
    }
    let exponent = (bytes.ln() / 1024_f64.ln()).floor();
    let exponent = if exponent.is_nan() { exponent } else { exponent.min(5.0) };
    let unit = if exponent.is_sign_negative() || exponent.is_nan() { "undefined" } else { SUFFIXES[exponent as usize] };
    let number: Object = ctx.globals().get("Number")?;
    let proto: Object = number.get("prototype")?;
    let fixed: Function = proto.get("toFixed")?;
    let amount: String = fixed.call((This(bytes / 1024_f64.powf(exponent)), 2))?;
    Ok(format!("{amount} {unit}"))
}

fn display_string(string: &rquickjs::String<'_>) -> Result<String> {
    string.to_string().or_else(|_| crate::shell_core::with_code_units(string, String::from_utf16_lossy))
}

fn simple<'js>(ctx: &Ctx<'js>, value: Value<'js>, opts: &Object<'js>) -> Result<String> {
    if let Some(string) = value.as_string() {
        return display_string(string);
    }
    if value.is_undefined() {
        return Ok(String::new());
    }
    inspect(ctx, value, opts.clone())
}

fn iteration<'js>(result: Object<'js>, opts: &Object<'js>) -> Result<String> {
    let docs: Array = result.get("documents")?;
    if docs.is_empty() {
        return Ok("no cursor".to_owned());
    }
    let mut text = inspect(result.ctx(), docs.into_value(), opts.clone())?;
    if result.get::<_, Coerced<bool>>("cursorHasMore")?.0 {
        text.push_str("\nType \"it\" for more");
    }
    Ok(text)
}

fn has_type<'js>(value: &Value<'js>, class: Object<'js>) -> bool {
    value.as_object().is_some_and(|object| object.is_instance_of(class))
}

fn show_collections<'js>(ctx: &Ctx<'js>, docs: Array<'js>, color: bool) -> Result<String> {
    let mut regular = Vec::new();
    let mut system = Vec::new();
    for collection in docs.iter::<Object>() {
        let collection = collection?;
        let name: String = collection.get("name")?;
        let badge: Coerced<String> = collection.get("badge")?;
        if name.starts_with("system.") || name.starts_with("enxcol_.") {
            system.push([tint(&name, 90, color), badge.0]);
        } else {
            regular.push([bold(&name, color), badge.0]);
        }
    }
    regular.extend(system);
    text_table(ctx, regular, false)
}

fn list_commands(value: Object<'_>, color: bool) -> Result<String> {
    let mut lines = Vec::new();
    for (name, command) in value.props::<String, Object>().collect::<Result<Vec<_>>>()? {
        let name = bold(&tint(&name, 33, color), color);
        let mut line = format!("{name}: ");
        for key in command.keys::<String>() {
            let key = key?;
            if key != "help" && command.get::<_, Coerced<bool>>(key.as_str())?.0 {
                line.push(' ');
                line.push_str(&bold(&key, color));
            }
        }
        if command.get::<_, Coerced<bool>>("help")?.0 {
            let help: Coerced<String> = command.get("help")?;
            line.push('\n');
            line.push_str(&tint(&help.0, 32, color));
        }
        lines.push(line);
    }
    Ok(lines.join("\n\n"))
}

fn show_profile<'js>(value: Object<'js>, opts: &Object<'js>) -> Result<String> {
    if value.get::<_, Value>("count")?.as_number() == Some(0.0) {
        return Ok("db.system.profile is empty.\nUse db.setProfilingLevel(2) will enable profiling.\nUse db.getCollection('system.profile').find() to show raw profile entries.".to_owned());
    }
    let mut rows = Vec::new();
    for entry in value.get::<_, Array>("result")?.iter::<Object>() {
        let entry = entry?;
        let op = entry.get::<_, Coerced<String>>("op")?.0;
        let ns = entry.get::<_, Coerced<String>>("ns")?.0;
        let millis = entry.get::<_, Coerced<String>>("millis")?.0;
        let stamp = entry.get::<_, Coerced<String>>("ts")?.0;
        let stamp = String::from_utf16_lossy(&stamp.encode_utf16().take(24).collect::<Vec<_>>());
        let mut row = format!("{op}\t{ns} {millis}ms {stamp}\n");
        for key in entry.keys::<String>() {
            let key = key?;
            if matches!(key.as_str(), "op" | "ns" | "millis" | "ts") {
                continue;
            }
            let item: Value = entry.get(key.as_str())?;
            row.push_str(&key);
            if !item.is_bool() {
                row.push(':');
                if item.is_null() || (item.is_object() && !item.is_function()) {
                    row.push_str(&simple(value.ctx(), item, opts)?);
                } else {
                    row.push_str(&item.get::<Coerced<String>>()?.0);
                }
            }
            row.push(' ');
        }
        rows.push(row);
    }
    Ok(rows.join("\n"))
}

pub fn show_banner(value: Value<'_>) -> Result<String> {
    if !value.get::<Coerced<bool>>()?.0 {
        return Ok(String::new());
    }
    let value: Object = value.get()?;
    let mut result = "------\n".to_owned();
    let header: Value = value.get("header")?;
    if header.get::<Coerced<bool>>()?.0 {
        result.push_str(&format!("   {}\n", header.get::<Coerced<String>>()?.0));
    }
    let content: String = value.get("content")?;
    for line in content.trim_matches(js_whitespace).split('\n') {
        result.push_str(&format!("   {line}\n"));
    }
    result.push_str("------\n");
    Ok(result)
}

fn typed<'js>(ctx: &Ctx<'js>, kind: Option<String>, value: Value<'js>, opts: &Object<'js>) -> Result<String> {
    match kind.as_deref() {
        Some("Help") => help::format_help(value.get()?),
        Some("ShowDatabasesResult") => {
            let color = color(ctx)?;
            let mut rows = Vec::new();
            for entry in value.get::<Array>()?.iter::<Object>() {
                let entry = entry?;
                let name: String = entry.get("name")?;
                rows.push([bold(&name, color), format_bytes(ctx, entry.get("sizeOnDisk")?)?]);
            }
            text_table(ctx, rows, true)
        }
        Some("ShowCollectionsResult") => show_collections(ctx, value.get()?, color(ctx)?),
        Some("StatsResult") => {
            let color = color(ctx)?;
            let mut lines = Vec::new();
            for entry in value.get::<Object>()?.props::<String, Value>() {
                let (key, value) = entry?;
                lines.push(format!("{}\n{}", bold(&tint(&key, 33, color), color), inspect(ctx, value, opts.clone())?));
            }
            Ok(lines.join("\n---\n"))
        }
        Some("ListCommandsResult") => list_commands(value.get()?, color(ctx)?),
        Some("ShowProfileResult") => show_profile(value.get()?, opts),
        Some("ShowBannerResult") => show_banner(value),
        _ => simple(ctx, value, opts),
    }
}

fn format_value<'js>(ctx: &Ctx<'js>, value: Value<'js>, opts: &Object<'js>, display: bool) -> Result<String> {
    let internals = msh(ctx);
    let errors: Object = internals.get("errors")?;
    if (display && value.is_error())
        || has_type(&value, errors.get("MongoshBaseError")?)
        || has_type(&value, errors.get("MongoError")?)
    {
        return internals.get::<_, Function>("formatError")?.call((value, display));
    }
    let iteration_type: Object = internals.get("CursorIterationResult")?;
    if has_type(&value, iteration_type.clone()) {
        return iteration(value.get()?, opts);
    }
    let printable: Value = help::printable(value.clone())?;
    if has_type(&printable, iteration_type) {
        let result: Object = printable.get()?;
        if has_type(&value, internals.get("AbstractCursor")?) {
            internals.set("currentCursor", value)?;
            if result.get::<_, Array>("documents")?.is_empty() {
                return Ok(String::new());
            }
        }
        return iteration(result, opts);
    }
    let kind = help::shell_type(&value)?.get()?;
    typed(ctx, kind, printable, opts)
}

pub fn format_result<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Option<String>> {
    if value.is_undefined() {
        return Ok(None);
    }
    let json: Value = config(ctx)?.get("json")?;
    if json.get::<Coerced<bool>>()?.0 {
        let internals = msh(ctx);
        if has_type(&value, internals.get("errorConstructor")?) {
            return crate::errors::format::json(ctx.clone(), value).map(Some);
        }
        let printable: Value = help::printable(value)?;
        let printable = if has_type(&printable, internals.get("CursorIterationResult")?) {
            printable.get::<Object>()?.get("documents")?
        } else {
            printable
        };
        if has_type(&printable, internals.get("Help")?) {
            return Ok(Some("undefined".into()));
        }
        let opts = Object::new(ctx.clone())?;
        opts.set("relaxed", json.as_string().is_some_and(|json| json.to_string().is_ok_and(|json| json == "relaxed")))?;
        let ejson: Object = internals.get("EJSON")?;
        let text: Option<String> = call(&ejson, "stringify", (printable, Value::new_null(ctx.clone()), 2, opts))?;
        Ok(Some(text.unwrap_or_else(|| "undefined".into())))
    } else {
        if let Some(string) = value.as_string() {
            if string.to_string().is_ok_and(|text| crate::errors::format::escape_controls(&text)) {
                return inspect(ctx, value, options(ctx, true)?).map(Some);
            }
            return display_string(string).map(Some);
        }
        if !value.is_object() {
            if let Some(text) = crate::inspect::format_scalar(&value, color(ctx)?)? {
                return Ok(Some(text));
            }
        }
        format_value(ctx, value, &options(ctx, true)?, true).map(Some)
    }
}

/// Emit an evaluation result and report whether it produced any text.
pub(crate) fn print_result<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> std::result::Result<bool, Value<'js>> {
    let formatted = format_result(ctx, value).map_err(|error| crate::engine::thrown_value(ctx, error))?;
    if let Some(text) = formatted {
        native::write_stdout(format_args!("{text}\n"));
        Ok(true)
    } else {
        Ok(false)
    }
}

fn write_values<'js>(values: Vec<Value<'js>>, mut render: impl FnMut(Value<'js>) -> Result<String>) -> Result<()> {
    let mut values = values.into_iter();
    let mut line = values.next().map(&mut render).transpose()?.unwrap_or_default();
    for value in values {
        line.push(' ');
        line.push_str(&render(value)?);
    }
    native::write_stdout(format_args!("{line}\n"));
    Ok(())
}

fn print_formatted<'js>(ctx: &Ctx<'js>, values: Vec<Value<'js>>, opts: Object<'js>) -> Result<()> {
    write_values(values, |value| format_value(ctx, value, &opts, false))
}

fn print_values<'js>(ctx: &Ctx<'js>, values: Vec<Value<'js>>, json: bool) -> Result<()> {
    if values.iter().all(|value| value.is_string() || value.is_undefined()) {
        return write_values(values, |value| value.as_string().map_or_else(|| Ok(String::new()), display_string));
    }
    print_formatted(ctx, values, print_options(ctx, json)?)
}

fn json_options<'js>(ctx: &Ctx<'js>, oneline: bool) -> Result<Object<'js>> {
    let opts = Object::new(ctx.clone())?;
    unlimited_options(&opts)?;
    if oneline {
        opts.set("breakLength", f64::INFINITY)?;
    } else {
        opts.set("compact", false)?;
    }
    Ok(opts)
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    internals.set("inspectForDisplay", Function::new(ctx.clone(), inspect_for_display)?)?;
    let commands: Object = internals.get("shellFunctions")?;
    let print = Function::new(ctx.clone(), |ctx: Ctx<'js>, Rest(values)| print_values(&ctx, values, false))?
        .with_name("print")?;
    commands.set("print", print.clone())?;
    commands.set(
        "printjson",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, Rest(values)| print_values(&ctx, values, true))?
            .with_name("printjson")?,
    )?;
    commands.set(
        "tojson",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, Rest(args)| {
            let oneline = argument(&ctx, &args, 2).get::<Coerced<bool>>()?.0;
            inspect(&ctx, argument(&ctx, &args, 0), json_options(&ctx, oneline)?)
        })?
        .with_name("tojson")?
        .with_length(3)?,
    )?;
    commands.set(
        "tojsononeline",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, Rest(args)| {
            inspect(&ctx, argument(&ctx, &args, 0), json_options(&ctx, true)?)
        })?
        .with_name("tojsononeline")?
        .with_length(1)?,
    )?;

    console::register(ctx, &internals)
}
