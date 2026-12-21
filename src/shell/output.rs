//! Shell result rendering, print helpers, and the console object.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Function, IntoJs, Object, Result, Value,
};

use super::{argument, call, js_whitespace};
use crate::{engine::msh, help, native};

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
    for key in ["depth", "maxArrayLength", "maxStringLength"] {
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
    if display && !config.get::<_, Coerced<bool>>("interactive")?.0 {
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

fn simple<'js>(ctx: &Ctx<'js>, value: Value<'js>, opts: &Object<'js>) -> Result<String> {
    if let Some(string) = value.as_string() {
        return match string.to_string() {
            Ok(text) => Ok(text),
            Err(_) => Ok(String::from_utf16_lossy(&crate::shell_core::code_units(string.clone())?)),
        };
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
    if has_type(&value, ctx.globals().get("Error")?) {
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
        let printable: Value = help::printable(value)?;
        let printable = if has_type(&printable, internals.get("CursorIterationResult")?) {
            printable.get::<Object>()?.get("documents")?
        } else if has_type(&printable, internals.get("Help")?) {
            help::format_help(printable.get()?)?.into_js(ctx)?
        } else {
            printable
        };
        let opts = Object::new(ctx.clone())?;
        opts.set("relaxed", json.as_string().is_some_and(|json| json.to_string().is_ok_and(|json| json == "relaxed")))?;
        let ejson: Object = internals.get("EJSON")?;
        call(&ejson, "stringify", (printable, Value::new_null(ctx.clone()), 2, opts))
    } else {
        format_value(ctx, value, &options(ctx, true)?, true).map(Some)
    }
}

fn print_values<'js>(ctx: &Ctx<'js>, values: Vec<Value<'js>>, opts: Object<'js>) -> Result<()> {
    let lines = values.into_iter().map(|value| format_value(ctx, value, &opts, false)).collect::<Result<Vec<_>>>()?;
    native::write_text(&format!("{}\n", lines.join(" ")), false);
    Ok(())
}

fn node_inspect_options<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let opts = Object::new(ctx.clone())?;
    opts.set("depth", 2)?;
    opts.set("nodeDates", true)?;
    Ok(opts)
}

fn console_debug<'js>(ctx: Ctx<'js>, Rest(values): Rest<Value<'js>>) -> Result<()> {
    let opts = node_inspect_options(&ctx)?;
    let mut args = values.into_iter().peekable();
    let Some(first) = args.next() else {
        native::write_text("\n", false);
        return Ok(());
    };
    let mut output = if first.is_string() && args.peek().is_some() {
        let format = simple(&ctx, first, &opts)?;
        let mut chars = format.chars().peekable();
        let mut output = String::new();
        while let Some(ch) = chars.next() {
            if ch != '%' {
                output.push(ch);
                continue;
            }
            match chars.peek().copied() {
                Some('%') => {
                    chars.next();
                    output.push('%');
                }
                Some(token @ ('s' | 'o' | 'O' | 'd' | 'i' | 'f' | 'j' | 'c')) if args.peek().is_some() => {
                    chars.next();
                    let value = args.next().expect("checked above");
                    output.push_str(&debug_substitution(&ctx, token, value, &opts)?);
                }
                _ => output.push('%'),
            }
        }
        output
    } else {
        simple(&ctx, first, &opts)?
    };
    for arg in args {
        output.push(' ');
        output.push_str(&simple(&ctx, arg, &opts)?);
    }
    native::write_text(&format!("{output}\n"), false);
    Ok(())
}

fn debug_substitution<'js>(ctx: &Ctx<'js>, token: char, value: Value<'js>, opts: &Object<'js>) -> Result<String> {
    match token {
        'c' => Ok(String::new()),
        's' if !value.is_object() => {
            if value.is_big_int() {
                inspect(ctx, value, opts.clone())
            } else {
                let string: Function = ctx.globals().get("String")?;
                let text: Value = string.call((value,))?;
                simple(ctx, text, opts)
            }
        }
        'd' | 'i' | 'f' => {
            if value.is_symbol() {
                return Ok("NaN".to_owned());
            }
            if value.is_big_int() && token != 'f' {
                return inspect(ctx, value, opts.clone());
            }
            let function: Function = ctx.globals().get(match token {
                'd' => "Number",
                'i' => "parseInt",
                _ => "parseFloat",
            })?;
            inspect(ctx, function.call((value,))?, opts.clone())
        }
        'j' => match ctx.json_stringify(value) {
            Ok(Some(text)) => text.to_string(),
            Ok(None) => Ok("undefined".to_owned()),
            Err(rquickjs::Error::Exception) => {
                let error = ctx.catch();
                let message = error.as_object().and_then(|object| object.get::<_, String>("message").ok());
                if message.is_some_and(|text| text.to_ascii_lowercase().contains("circular")) {
                    Ok("[Circular]".to_owned())
                } else {
                    Err(ctx.throw(error))
                }
            }
            Err(error) => Err(error),
        },
        'o' | 's' => {
            let opts = node_inspect_options(ctx)?;
            opts.set("depth", if token == 'o' { 4 } else { 0 })?;
            opts.set("showHidden", token == 'o')?;
            inspect(ctx, value, opts)
        }
        _ => inspect(ctx, value, opts.clone()),
    }
}
fn label<'js>(ctx: &Ctx<'js>, args: &[Value<'js>]) -> Result<Value<'js>> {
    let label = argument(ctx, args, 0);
    if label.is_undefined() {
        Ok(rquickjs::String::from_str(ctx.clone(), "default")?.into_value())
    } else {
        Ok(label)
    }
}

fn now(ctx: &Ctx<'_>) -> Result<f64> {
    call(&ctx.globals().get("Date")?, "now", ())
}

fn console_time<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let map: Object = msh(&ctx).get("consoleTimers")?;
    call(&map, "set", (label(&ctx, &args)?, now(&ctx)?))
}

fn console_time_log<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let map: Object = msh(&ctx).get("consoleTimers")?;
    let label = label(&ctx, &args)?;
    if call::<bool>(&map, "has", (label.clone(),))? {
        let at: f64 = call(&map, "get", (label.clone(),))?;
        let label: Coerced<String> = label.get()?;
        let message = rquickjs::String::from_str(ctx.clone(), &format!("{}: {}ms", label.0, now(&ctx)? - at))?;
        let values = std::iter::once(message.into_value()).chain(args.into_iter().skip(1)).collect();
        print_values(&ctx, values, print_options(&ctx, false)?)?;
    }
    Ok(())
}

fn console_time_end<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let label = label(&ctx, &args)?;
    let internals = msh(&ctx);
    let console: Object = internals.get("outputConsole")?;
    call::<Value>(&console, "timeLog", (label.clone(),))?;
    call::<bool>(&internals.get("consoleTimers")?, "delete", (label,))?;
    Ok(())
}

fn console_count<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let counts: Object = msh(&ctx).get("consoleCounts")?;
    let label = label(&ctx, &args)?;
    let count = call::<Option<f64>>(&counts, "get", (label.clone(),))?.unwrap_or_default() + 1.0;
    call::<Value>(&counts, "set", (label.clone(), count))?;
    native::write_text(&format!("{}: {count}\n", label.get::<Coerced<String>>()?.0), false);
    Ok(())
}

fn console_count_reset<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<bool> {
    call(&msh(&ctx).get("consoleCounts")?, "delete", (label(&ctx, &args)?,))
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
    let print = Function::new(ctx.clone(), |ctx: Ctx<'js>, Rest(values)| {
        print_values(&ctx, values, print_options(&ctx, false)?)
    })?
    .with_name("print")?;
    commands.set("print", print.clone())?;
    commands.set(
        "printjson",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, Rest(values)| {
            print_values(&ctx, values, print_options(&ctx, true)?)
        })?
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

    let console = Object::new(ctx.clone())?;
    let map: Constructor = ctx.globals().get("Map")?;
    internals.prop("consoleTimers", Property::from(map.construct::<_, Object>(())?))?;
    internals.prop("consoleCounts", Property::from(map.construct::<_, Object>(())?))?;
    for name in ["log", "info", "warn", "error", "trace"] {
        console.set(
            name,
            Function::new(ctx.clone(), |ctx: Ctx<'js>, Rest(values)| {
                print_values(&ctx, values, print_options(&ctx, false)?)
            })?,
        )?;
    }
    macro_rules! def {
        ($($name:literal($length:literal) => $method:expr;)+) => {
            $(console.set($name, Function::new(ctx.clone(), $method)?.with_length($length)?)?;)+
        };
    }
    def! {
        "debug"(0) => console_debug;
        "dir"(2) => |ctx: Ctx<'js>, Rest(args)| {
            let opts = node_inspect_options(&ctx)?;
            opts.set("customInspect", false)?;
            let object: Object = ctx.globals().get("Object")?;
            call::<Value>(&object, "assign", (opts.clone(), argument(&ctx, &args, 1)))?;
            let text = inspect(&ctx, argument(&ctx, &args, 0), opts)?;
            native::write_text(&format!("{text}\n"), false);
            Ok::<_, rquickjs::Error>(())
        };
        "table"(1) => |ctx: Ctx<'js>, Rest(args)| print_values(&ctx, vec![argument(&ctx, &args, 0)], print_options(&ctx, false)?);
        "assert"(1) => |ctx: Ctx<'js>, Rest(args)| {
            if !argument(&ctx, &args, 0).get::<Coerced<bool>>()?.0 {
                let prefix = rquickjs::String::from_str(ctx.clone(), "Assertion failed")?.into_value();
                let values = std::iter::once(prefix).chain(args.into_iter().skip(1)).collect();
                print_values(&ctx, values, print_options(&ctx, false)?)?;
            }
            Ok::<_, rquickjs::Error>(())
        };
        "clear"(0) => || native::write_text("\x1b[2J\x1b[3J\x1b[H", false);
        "time"(0) => console_time;
        "timeLog"(0) => console_time_log;
        "timeEnd"(0) => console_time_end;
        "count"(0) => console_count;
        "countReset"(0) => console_count_reset;
        "group"(0) => |ctx: Ctx<'js>, Rest(values): Rest<Value<'js>>| {
            if !values.is_empty() {
                print_values(&ctx, values, print_options(&ctx, false)?)?;
            }
            Ok::<_, rquickjs::Error>(())
        };
        "groupEnd"(0) => || ();
    }
    internals.prop("outputConsole", Property::from(console))
}
