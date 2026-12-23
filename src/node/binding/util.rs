//! `internalBinding('util')` and `internalBinding('types')`.

use std::time::Duration;

use rquickjs::{
    function::Opt, object::Filter, promise::PromiseState, qjs, Array, Ctx, Exception, IntoJs, Object, Promise, Result,
    Value,
};

use super::functions;
use crate::js::class_name;

const ONLY_ENUMERABLE: i32 = 2;

fn is_class(value: &Value<'_>, names: &[&str]) -> bool {
    class_name(value).is_some_and(|name| names.contains(&name.as_str()))
}

/// Module namespaces share the class name of plain objects. They are the only
/// ones with a constant "Module" tag and no prototype.
fn is_module_namespace(value: &Value<'_>) -> Result<bool> {
    let Some(object) = value.as_object().filter(|object| !object.is_proxy()) else { return Ok(false) };
    if !is_class(value, &["Object"]) || object.get_prototype().is_some() {
        return Ok(false);
    }
    let symbols: Object = object.ctx().globals().get("Symbol")?;
    let tag = symbols.get::<_, Value>("toStringTag")?;
    Ok(match crate::js::properties::own_property(object, &tag)? {
        Some(property) => {
            !property.enumerable
                && property.value.as_string().is_some_and(|tag| tag.to_string().is_ok_and(|tag| tag == "Module"))
        }
        None => false,
    })
}

pub(super) fn types<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    const BOXED: &[&str] = &["Number", "String", "Boolean", "BigInt", "Symbol"];
    let classes: &[(&str, &[&str])] = &[
        ("isDate", &["Date"]),
        ("isArgumentsObject", &["Arguments"]),
        ("isBigIntObject", &["BigInt"]),
        ("isBooleanObject", &["Boolean"]),
        ("isNumberObject", &["Number"]),
        ("isStringObject", &["String"]),
        ("isSymbolObject", &["Symbol"]),
        ("isBoxedPrimitive", BOXED),
        ("isNativeError", &["Error"]),
        ("isRegExp", &["RegExp"]),
        ("isAsyncFunction", &["AsyncFunction", "AsyncGeneratorFunction"]),
        ("isGeneratorFunction", &["GeneratorFunction", "AsyncGeneratorFunction"]),
        ("isGeneratorObject", &["Generator", "AsyncGenerator"]),
        ("isPromise", &["Promise"]),
        ("isMap", &["Map"]),
        ("isSet", &["Set"]),
        ("isMapIterator", &["Map Iterator"]),
        ("isSetIterator", &["Set Iterator"]),
        ("isWeakMap", &["WeakMap"]),
        ("isWeakSet", &["WeakSet"]),
        ("isArrayBuffer", &["ArrayBuffer"]),
        ("isDataView", &["DataView"]),
        ("isSharedArrayBuffer", &["SharedArrayBuffer"]),
        ("isAnyArrayBuffer", &["ArrayBuffer", "SharedArrayBuffer"]),
    ];
    for &(name, classes) in classes {
        functions!(ctx, binding; name => move |value: Opt<Value<'js>>| {
            value.0.is_some_and(|value| value.is_object() && is_class(&value, classes))
        };);
    }
    functions!(ctx, binding;
        "isExternal" => |_value: Opt<Value<'js>>| false;
        "isProxy" => |value: Opt<Value<'js>>| value.0.is_some_and(|value| value.is_proxy());
        "isModuleNamespaceObject" => |value: Opt<Value<'js>>| value.0.map_or(Ok(false), |value| is_module_namespace(&value));
    );
    Ok(())
}

fn promise_details<'js>(ctx: Ctx<'js>, promise: Promise<'js>) -> Result<Array<'js>> {
    let details = Array::new(ctx.clone())?;
    details.set(
        0,
        match promise.state() {
            PromiseState::Pending => 0,
            PromiseState::Resolved => 1,
            PromiseState::Rejected => 2,
        },
    )?;
    match promise.result::<Value>() {
        None => {}
        Some(Ok(value)) => details.set(1, value)?,
        // Reading the result of a rejected promise throws its reason.
        Some(Err(_)) => details.set(1, ctx.catch())?,
    }
    Ok(details)
}

fn proxy_details<'js>(ctx: Ctx<'js>, value: Value<'js>, full: Opt<bool>) -> Result<Value<'js>> {
    if !value.is_proxy() {
        return Ok(Value::new_undefined(ctx));
    }
    let part = |read: unsafe extern "C" fn(*mut qjs::JSContext, qjs::JSValue) -> qjs::JSValue| {
        // SAFETY: the proxy is alive, and the call returns a new reference. It throws
        // for a revoked proxy, which Node.js reports as null.
        let part = unsafe { Value::from_raw(ctx.clone(), read(ctx.as_raw().as_ptr(), value.as_raw())) };
        if part.is_exception() {
            ctx.catch();
            return Value::new_null(ctx.clone());
        }
        part
    };
    let target = part(qjs::JS_GetProxyTarget);
    if full.0 == Some(false) {
        return Ok(target);
    }
    vec![target, part(qjs::JS_GetProxyHandler)].into_js(&ctx)
}

/// Whether a property key is an array index in canonical form.
fn is_index(key: &str) -> bool {
    key.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && (key == "0" || !key.starts_with('0'))
        && key.parse::<u32>().is_ok_and(|index| index != u32::MAX)
}

fn non_index_properties<'js>(object: Object<'js>, filter: i32) -> Result<Vec<Value<'js>>> {
    let keys = Filter::new().string().symbol();
    let keys = if filter == ONLY_ENUMERABLE { keys.enum_only() } else { keys };
    let mut output = Vec::new();
    for key in object.own_keys::<Value>(keys) {
        let key = key?;
        let index = key.as_string().is_some_and(|key| key.to_string().is_ok_and(|key| is_index(&key)));
        if !index {
            output.push(key);
        }
    }
    Ok(output)
}

/// Parse the contents of a `.env` file.
fn parse_env<'js>(ctx: Ctx<'js>, content: String) -> Result<Object<'js>> {
    let output = Object::new(ctx)?;
    let content = content.replace("\r\n", "\n");
    let mut rest = content.as_str();
    while !rest.is_empty() {
        let line_end = rest.find('\n').unwrap_or(rest.len());
        let line = &rest[..line_end];
        let after_line = rest.get(line_end + 1..).unwrap_or_default();
        let Some(equals) = line.find('=').filter(|_| !line.trim_start().starts_with('#')) else {
            rest = after_line;
            continue;
        };
        let key = line[..equals].trim();
        let key = key.strip_prefix("export ").unwrap_or(key).trim();
        let value = rest[equals + 1..].trim_start_matches([' ', '\t']);
        rest = after_line;
        if key.is_empty() {
            continue;
        }
        let quote = value.chars().next().filter(|quote| matches!(quote, '"' | '\'' | '`'));
        // A quoted value may span lines.
        let quoted =
            quote.and_then(|quote| value[1..].find(quote).map(|end| (quote, &value[1..=end], &value[end + 2..])));
        if let Some((quote, text, tail)) = quoted {
            let text = if quote == '"' { text.replace("\\n", "\n") } else { text.to_owned() };
            output.set(key, text)?;
            rest = tail.find('\n').map_or("", |end| &tail[end + 1..]);
        } else {
            let line = value.split('\n').next().unwrap_or_default();
            output.set(key, line.split('#').next().unwrap_or_default().trim())?;
        }
    }
    Ok(output)
}

fn handle_type(ctx: Ctx<'_>, fd: i32) -> Result<i32> {
    // The order of the names in Node's `internal/util`.
    const TTY: i32 = 1;
    const FILE: i32 = 3;
    const PIPE: i32 = 4;
    const UNKNOWN: i32 = 5;
    if fd < 0 {
        return Err(Exception::throw_range(&ctx, "Invalid file descriptor"));
    }
    #[cfg(unix)]
    {
        // SAFETY: zeros are valid in a plain structure of numbers.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: the call only inspects a descriptor.
        if unsafe { libc::isatty(fd) } == 1 {
            return Ok(TTY);
        }
        // SAFETY: the call only writes to the structure.
        if unsafe { libc::fstat(fd, &mut stat) } != 0 {
            return Ok(UNKNOWN);
        }
        Ok(match stat.st_mode & libc::S_IFMT {
            libc::S_IFREG | libc::S_IFCHR => FILE,
            libc::S_IFIFO | libc::S_IFSOCK => PIPE,
            _ => UNKNOWN,
        })
    }
    #[cfg(not(unix))]
    {
        let _ = (PIPE, UNKNOWN);
        Ok(if super::fs::files::is_terminal(fd) { TTY } else { FILE })
    }
}

pub(super) fn util<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    functions!(ctx, binding;
        "getPromiseDetails" => promise_details;
        "getProxyDetails" => proxy_details;
        "getOwnNonIndexProperties" => non_index_properties;
        "getConstructorName" => |value: Value<'js>| class_name(&value).unwrap_or_default();
        "getExternalValue" => |_value: Value<'js>| 0;
        "guessHandleType" => handle_type;
        "parseEnv" => parse_env;
        "sleep" => |ctx: Ctx<'js>, milliseconds: u32| {
            crate::runtime::sleep_for(&ctx, Duration::from_millis(milliseconds.into()))
        };
    );
    Ok(())
}
