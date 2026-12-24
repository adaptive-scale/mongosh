//! Console methods built on the shell's print and inspection policies.

use rquickjs::{function::Rest, Coerced, Constructor, Ctx, Function, Object, Result, Value};

use super::{call, inspect, print_values, simple};
use crate::{
    js::{install, js_state, object, state, Builtin, Param},
    process,
};

fn node_inspect_options<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let opts = object!(ctx; "depth" => 2, "nodeDates" => true);
    Ok(opts)
}

fn console_debug<'js>(ctx: Ctx<'js>, Rest(values): Rest<Value<'js>>) -> Result<()> {
    let opts = node_inspect_options(&ctx)?;
    let mut args = values.into_iter().peekable();
    let Some(first) = args.next() else {
        process::write_text("\n", false);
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
    process::write_text(&format!("{output}\n"), false);
    Ok(())
}

fn debug_substitution<'js>(ctx: &Ctx<'js>, token: char, value: Value<'js>, opts: &Object<'js>) -> Result<String> {
    match token {
        'c' => Ok(String::new()),
        's' if !value.is_object() => {
            if value.is_big_int() {
                inspect(ctx, value, opts.clone())
            } else {
                let string: Function = Builtin::String.get(ctx)?;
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

/// The label that the timers and counters use when a script gives none.
fn label_or_default<'js>(label: Value<'js>) -> Result<Value<'js>> {
    if label.is_undefined() {
        Ok(rquickjs::String::from_str(label.ctx().clone(), "default")?.into_value())
    } else {
        Ok(label)
    }
}

fn now(ctx: &Ctx<'_>) -> Result<f64> {
    call(&Builtin::Date.get(ctx)?, "now", ())
}

fn console_time<'js>(ctx: Ctx<'js>, Param(label): Param<'js>) -> Result<()> {
    let map: Object = state::<ConsoleState>(&ctx).timers.clone();
    call::<Value>(&map, "set", (label_or_default(label)?, now(&ctx)?))?;
    Ok(())
}

fn console_time_log<'js>(ctx: Ctx<'js>, Param(label): Param<'js>, Rest(data): Rest<Value<'js>>) -> Result<()> {
    let map: Object = state::<ConsoleState>(&ctx).timers.clone();
    let label = label_or_default(label)?;
    if call::<bool>(&map, "has", (label.clone(),))? {
        let at: f64 = call(&map, "get", (label.clone(),))?;
        let label: Coerced<String> = label.get()?;
        let message = rquickjs::String::from_str(ctx.clone(), &format!("{}: {}ms", label.0, now(&ctx)? - at))?;
        let values = std::iter::once(message.into_value()).chain(data).collect();
        print_values(&ctx, values, false)?;
    }
    Ok(())
}

fn console_time_end<'js>(ctx: Ctx<'js>, Param(label): Param<'js>) -> Result<()> {
    let label = label_or_default(label)?;
    let console = state::<ConsoleState>(&ctx).console.clone();
    call::<Value>(&console, "timeLog", (label.clone(),))?;
    call::<bool>(&state::<ConsoleState>(&ctx).timers, "delete", (label,))?;
    Ok(())
}

fn console_count<'js>(ctx: Ctx<'js>, Param(label): Param<'js>) -> Result<()> {
    let counts: Object = state::<ConsoleState>(&ctx).counts.clone();
    let label = label_or_default(label)?;
    let count = call::<Option<f64>>(&counts, "get", (label.clone(),))?.unwrap_or_default() + 1.0;
    call::<Value>(&counts, "set", (label.clone(), count))?;
    process::write_text(&format!("{}: {count}\n", label.get::<Coerced<String>>()?.0), false);
    Ok(())
}

fn console_count_reset<'js>(ctx: Ctx<'js>, Param(label): Param<'js>) -> Result<()> {
    call::<bool>(&state::<ConsoleState>(&ctx).counts, "delete", (label_or_default(label)?,))?;
    Ok(())
}

struct ConsoleState<'js> {
    console: Object<'js>,
    timers: Object<'js>,
    counts: Object<'js>,
}

js_state!(ConsoleState);

/// Build the `console` global.
pub(in crate::shell) fn register<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let console = Object::new(ctx.clone())?;
    let map: Constructor = Builtin::Map.get(ctx)?;
    for name in ["log", "info", "warn", "error", "trace"] {
        console
            .set(name, Function::new(ctx.clone(), |ctx: Ctx<'js>, Rest(values)| print_values(&ctx, values, false))?)?;
    }
    macro_rules! def {
        ($($name:literal($length:literal) => $method:expr;)+) => {
            $(console.set($name, Function::new(ctx.clone(), $method)?.with_length($length)?)?;)+
        };
    }
    def! {
        "debug"(0) => console_debug;
        "dir"(2) => |ctx: Ctx<'js>, Param(value): Param<'js>, Param(options): Param<'js>| {
            let opts = node_inspect_options(&ctx)?;
            opts.set("customInspect", false)?;
            let object: Object = Builtin::Object.get(&ctx)?;
            call::<Value>(&object, "assign", (opts.clone(), options))?;
            let text = inspect(&ctx, value, opts)?;
            process::write_text(&format!("{text}\n"), false);
            Ok::<_, rquickjs::Error>(())
        };
        "table"(1) => super::table::console_table;
        "assert"(1) => |ctx: Ctx<'js>, Param(condition): Param<'js>, Rest(mut values): Rest<Value<'js>>| {
            if !condition.get::<Coerced<bool>>()?.0 {
                let prefix = if values.first().is_some_and(Value::is_string) { "Assertion failed:" } else { "Assertion failed" };
                values.insert(0, rquickjs::String::from_str(ctx.clone(), prefix)?.into_value());
                print_values(&ctx, values, false)?;
            }
            Ok::<_, rquickjs::Error>(())
        };
        "clear"(0) => |ctx: Ctx<'js>| {
            if crate::settings::startup(&ctx).tty {
                process::write_text("\x1b[2J\x1b[3J\x1b[H", false);
            }
            Ok::<_, rquickjs::Error>(())
        };
        "time"(0) => console_time;
        "timeLog"(0) => console_time_log;
        "timeEnd"(0) => console_time_end;
        "count"(0) => console_count;
        "countReset"(0) => console_count_reset;
        "group"(0) => |ctx: Ctx<'js>, Rest(values): Rest<Value<'js>>| {
            if !values.is_empty() {
                print_values(&ctx, values, false)?;
            }
            Ok::<_, rquickjs::Error>(())
        };
        "groupEnd"(0) => || ();
    }
    let state = ConsoleState { console: console.clone(), timers: map.construct(())?, counts: map.construct(())? };
    install(ctx, state)?;
    Ok(console)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_registers_a_label_until_time_end() {
        crate::engine::Engine::new().unwrap().context().with(|ctx| {
            let state = state::<ConsoleState>(&ctx);
            let (console, timers) = (state.console.clone(), state.timers.clone());
            let result: Value = call(&console, "time", ("trial",)).unwrap();
            assert!(result.is_undefined());
            assert!(call::<bool>(&timers, "has", ("trial",)).unwrap());
            call::<()>(&console, "timeEnd", ("trial",)).unwrap();
            assert!(!call::<bool>(&timers, "has", ("trial",)).unwrap());
        });
    }
}
