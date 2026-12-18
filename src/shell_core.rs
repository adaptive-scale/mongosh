//! Shared shell bindings and utilities.

use std::cmp::Ordering;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use rquickjs::{
    function::{Opt, This},
    object::Property,
    Array, Atom, Coerced, Constructor, Ctx, Error, Function, Object, Result, String as JsString, Symbol, TypedArray,
    Undefined, Value,
};

use crate::{engine::msh, native};

pub(crate) fn strict_equal<'js>(left: &Value<'js>, right: &Value<'js>) -> bool {
    // Rust Value equality compares handles. QuickJS compares string and
    // number values while retaining identity comparisons for JS objects.
    unsafe { rquickjs::qjs::JS_IsStrictEqual(left.ctx().as_raw().as_ptr(), left.as_raw(), right.as_raw()) }
}

fn js_string<'js>(ctx: &Ctx<'js>, value: Option<Value<'js>>) -> Result<JsString<'js>> {
    let string: Function = ctx.globals().get("String")?;
    string.call((value.unwrap_or_else(|| Value::new_undefined(ctx.clone())),))
}

pub(crate) fn code_units(value: JsString<'_>) -> Result<Vec<u16>> {
    if let Ok(text) = value.to_string() {
        return Ok(text.encode_utf16().collect());
    }
    // Rust strings cannot contain a lone surrogate. For binary operations,
    // get the exact UTF-16 code units when that prevents direct conversion.
    let ctx = value.ctx();
    let string: Object = ctx.globals().get("String")?;
    let prototype: Object = string.get("prototype")?;
    let char_code: Function = prototype.get("charCodeAt")?;
    let mut units = Vec::new();
    loop {
        let unit: f64 = char_code.call((This(value.clone()), units.len()))?;
        if unit.is_nan() {
            return Ok(units);
        }
        units.push(unit as u16);
    }
}

fn to_base64(bytes: TypedArray<'_, u8>) -> String {
    // No JS is invoked while the view is borrowed.
    STANDARD.encode(unsafe { bytes.as_bytes() }.unwrap_or_default())
}

pub(crate) fn from_base64(text: JsString<'_>) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut accumulator = 0u16;
    let mut bits = 0;
    for unit in code_units(text)? {
        let sextet = match u8::try_from(unit) {
            Ok(c @ b'A'..=b'Z') => c - b'A',
            Ok(c @ b'a'..=b'z') => c - b'a' + 26,
            Ok(c @ b'0'..=b'9') => c - b'0' + 52,
            Ok(b'+' | b'-') => 62,
            Ok(b'/' | b'_') => 63,
            _ => continue,
        };
        accumulator = (accumulator << 6) | u16::from(sextet);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((accumulator >> bits) as u8);
        }
    }
    Ok(output)
}

fn to_hex(bytes: TypedArray<'_, u8>) -> String {
    hex::encode(unsafe { bytes.as_bytes() }.unwrap_or_default())
}

pub(crate) fn from_hex(text: JsString<'_>) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for pair in code_units(text)?.chunks_exact(2) {
        let Some(high) = char::from_u32(u32::from(pair[0])).and_then(|ch| ch.to_digit(16)) else { break };
        let Some(low) = char::from_u32(u32::from(pair[1])).and_then(|ch| ch.to_digit(16)) else { break };
        bytes.push((high * 16 + low) as u8);
    }
    Ok(bytes)
}

pub(crate) fn latin1(text: JsString<'_>) -> Result<Vec<u8>> {
    Ok(code_units(text)?.into_iter().map(|unit| unit as u8).collect())
}

fn to_utf8(bytes: TypedArray<'_, u8>) -> String {
    String::from_utf8_lossy(unsafe { bytes.as_bytes() }.unwrap_or_default()).into_owned()
}

fn register_bytes<'js>(ctx: &Ctx<'js>, internals: &Object<'js>) -> Result<()> {
    let global = ctx.globals();
    let bytes = Object::new(ctx.clone())?;
    bytes.set("toBase64", Function::new(ctx.clone(), to_base64)?)?;
    bytes.set(
        "fromBase64",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, Opt(text)| {
            TypedArray::new(ctx.clone(), from_base64(js_string(&ctx, text)?)?)
        })?,
    )?;
    bytes.set("toHex", Function::new(ctx.clone(), to_hex)?)?;
    bytes.set(
        "fromHex",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, Opt(text)| {
            TypedArray::new(ctx.clone(), from_hex(js_string(&ctx, text)?)?)
        })?,
    )?;
    bytes.set("toUtf8", Function::new(ctx.clone(), to_utf8)?)?;
    bytes.set("fromLatin1", Function::new(ctx.clone(), |ctx: Ctx<'js>, text| TypedArray::new(ctx, latin1(text)?))?)?;
    global.set(
        "btoa",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, Opt(text)| {
            Ok::<_, Error>(STANDARD.encode(latin1(js_string(&ctx, text)?)?))
        })?,
    )?;
    global.set(
        "atob",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, Opt(text)| {
            Ok::<String, Error>(from_base64(js_string(&ctx, text)?)?.into_iter().map(char::from).collect())
        })?,
    )?;
    internals.set("bytes", bytes)
}

fn prototype<'js>(ctx: &Ctx<'js>, value: &Object<'js>) -> Result<Option<Object<'js>>> {
    let object: Object = ctx.globals().get("Object")?;
    let get: Function = object.get("getPrototypeOf")?;
    get.call((value.clone(),))
}

fn is_plain_object<'js>(ctx: Ctx<'js>, Opt(value): Opt<Value<'js>>) -> Result<bool> {
    let Some(value) = value.filter(|value| !value.is_function()).and_then(Value::into_object) else {
        return Ok(false);
    };
    let object: Object = ctx.globals().get("Object")?;
    let object_prototype: Object = object.get("prototype")?;
    Ok(prototype(&ctx, &value)?.is_none_or(|proto| proto == object_prototype))
}

fn mark_server_value<'js>(ctx: &Ctx<'js>, value: &Value<'js>, set: &Object<'js>) -> Result<()> {
    if let Some(array) = value.as_array() {
        add_to_set(set, value.clone())?;
        for item in array.iter::<Value>() {
            mark_server_value(ctx, &item?, set)?;
        }
    } else if let Some(value) = value.as_object().filter(|_| !value.is_function()) {
        let object: Object = ctx.globals().get("Object")?;
        let object_prototype: Object = object.get("prototype")?;
        if prototype(ctx, value)? == Some(object_prototype) {
            add_to_set(set, value.clone())?;
            for entry in value.props::<Atom, Value>() {
                mark_server_value(ctx, &entry?.1, set)?;
            }
        }
    }
    Ok(())
}

fn add_to_set<'js>(set: &Object<'js>, value: impl rquickjs::IntoJs<'js>) -> Result<()> {
    let add: Function = set.get("add")?;
    add.call((This(set.clone()), value))
}

fn mark_server<'js>(ctx: Ctx<'js>, value: Value<'js>, recursive: bool) -> Result<Value<'js>> {
    let internals = msh(&ctx);
    let config: Object = internals.get("config")?;
    if config.get::<_, Coerced<bool>>("deepInspect")?.0 {
        let set: Object = internals.get("serverValues")?;
        if recursive {
            mark_server_value(&ctx, &value, &set)?;
        } else {
            add_to_set(&set, value.clone())?;
        }
    }
    Ok(value)
}

pub fn thenable_to_promise<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Value<'js>> {
    let Some(object) = value.as_object() else { return Ok(value) };
    match object.get::<_, Value>("then") {
        Ok(then) if then.is_function() => {
            let promise: Object = ctx.globals().get("Promise")?;
            let resolve: Function = promise.get("resolve")?;
            resolve.call((This(promise), value))
        }
        Err(Error::Exception) => {
            let _ = ctx.catch();
            Ok(value)
        }
        Err(error) => Err(error),
        Ok(_) => Ok(value),
    }
}

// Approximate the name ordering of Node's localeCompare using punctuation,
// digits and lowercase letters as primary weights.
fn collation_rank(ch: char) -> u32 {
    const PUNCTUATION: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    if let Some(index) = PUNCTUATION.find(ch) {
        index as u32
    } else if ch.is_ascii_digit() {
        100 + ch as u32 - u32::from(b'0')
    } else {
        1000 + ch.to_lowercase().next().unwrap_or(ch) as u32
    }
}

fn locale_compare<'js>(ctx: Ctx<'js>, Opt(left): Opt<Value<'js>>, Opt(right): Opt<Value<'js>>) -> Result<i32> {
    let left = js_string(&ctx, left)?.to_string()?;
    let right = js_string(&ctx, right)?.to_string()?;
    let order = left.chars().map(collation_rank).cmp(right.chars().map(collation_rank));
    let order = if order == Ordering::Equal {
        left.chars()
            .zip(right.chars())
            .find_map(|(a, b)| {
                (a != b)
                    .then(|| if a.to_lowercase().eq(std::iter::once(a)) { Ordering::Less } else { Ordering::Greater })
            })
            .unwrap_or(Ordering::Equal)
    } else {
        order
    };
    Ok(order as i32)
}

fn hide<'js>(target: Object<'js>, props: Object<'js>) -> Result<Object<'js>> {
    let ctx = target.ctx();
    let object: Object = ctx.globals().get("Object")?;
    let define: Function = object.get("defineProperty")?;
    for key in props.keys::<Atom>() {
        let key = key?;
        let descriptor = Object::new(ctx.clone())?;
        descriptor.set("value", props.get::<_, Value>(key.clone())?)?;
        descriptor.set("enumerable", false)?;
        descriptor.set("writable", true)?;
        descriptor.set("configurable", true)?;
        define.call::<_, ()>((target.clone(), key.to_value()?, descriptor))?;
    }
    Ok(target)
}

fn write<'js>(ctx: Ctx<'js>, Opt(value): Opt<Value<'js>>) -> Result<()> {
    native::write_text(&js_string(&ctx, value)?.to_string()?, false);
    Ok(())
}

fn println<'js>(ctx: Ctx<'js>, Opt(value): Opt<Value<'js>>) -> Result<()> {
    native::write_text(&format!("{}\n", js_string(&ctx, value)?.to_string()?), false);
    Ok(())
}

fn warn_once<'js>(ctx: Ctx<'js>, Opt(value): Opt<Value<'js>>) -> Result<()> {
    let set: Object = msh(&ctx).get("warnings")?;
    let has: Function = set.get("has")?;
    let value = value.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    if !has.call::<_, bool>((This(set.clone()), value.clone()))? {
        add_to_set(&set, value.clone())?;
        println(ctx, Opt(Some(value)))?;
    }
    Ok(())
}

fn map_entries<'js>(ctx: Ctx<'js>, map: Object<'js>) -> Result<Array<'js>> {
    let entries: Function = map.get("entries")?;
    let iterator: Value = entries.call((This(map),))?;
    let array: Object = ctx.globals().get("Array")?;
    let from: Function = array.get("from")?;
    from.call((This(array), iterator))
}

fn register_config<'js>(ctx: &Ctx<'js>, internals: &Object<'js>) -> Result<()> {
    let user = Object::new(ctx.clone())?;
    user.set("displayBatchSize", 20)?;
    user.set("maxTimeMS", Value::new_null(ctx.clone()))?;
    user.set("inspectCompact", 3)?;
    user.set("inspectDepth", 6)?;
    user.set("historyLength", 1000)?;
    user.set("showStackTraces", false)?;
    user.set("redactHistory", "remove")?;
    user.set("enableTelemetry", false)?;
    user.set("editor", Value::new_null(ctx.clone()))?;
    let config = Object::new(ctx.clone())?;
    config.set("interactive", false)?;
    config.set("quiet", false)?;
    config.set("colors", false)?;
    config.set("isTTY", false)?;
    config.set("json", Value::new_null(ctx.clone()))?;
    config.set("deepInspect", Undefined)?;
    config.set("serverApi", Value::new_null(ctx.clone()))?;
    config.set("user", user)?;
    internals.set("config", config)
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let global = ctx.globals();
    let internals = Object::new(ctx.clone())?;
    global.prop("__msh", Property::from(internals.clone()))?;
    let native: Object = global.get("__native")?;
    internals.set("version", native.get::<_, Value>("version")?)?;
    internals.set("native", native)?;
    register_config(ctx, &internals)?;
    let intrinsics = Object::new(ctx.clone())?;
    for name in ["Date", "RegExp", "Map"] {
        intrinsics.set(name, global.get::<_, Value>(name)?)?;
    }
    intrinsics.set("mapEntries", Function::new(ctx.clone(), map_entries)?)?;
    internals.set("intrinsics", intrinsics)?;

    let symbol: Function = global.get("Symbol")?;
    let for_key: Function = symbol.get("for")?;
    let symbols = Object::new(ctx.clone())?;
    for (name, key) in [
        ("asPrintable", "@@mongosh.asPrintable"),
        ("shellApiType", "@@mongosh.shellApiType"),
        ("inspectCustom", "nodejs.util.inspect.custom"),
    ] {
        symbols.set(name, for_key.call::<_, Symbol>((key,))?)?;
    }
    internals.set("symbols", symbols)?;
    let weak_set: Constructor = global.get("WeakSet")?;
    internals.set("serverValues", weak_set.construct::<_, Object>(())?)?;
    let set: Constructor = global.get("Set")?;
    internals.prop("warnings", Property::from(set.construct::<_, Object>(())?))?;

    macro_rules! def {
        ($($name:literal => $func:expr),* $(,)?) => {
            $(internals.set($name, Function::new(ctx.clone(), $func)?)?;)*
        };
    }
    def! {
        "write" => write,
        "println" => println,
        "warnOnce" => warn_once,
        "deprecated" => |ctx: Ctx<'js>, Opt(text)| {
            let text = format!("DeprecationWarning: {}", js_string(&ctx, text)?.to_string()?);
            let value = JsString::from_str(ctx.clone(), &text)?.into_value();
            warn_once(ctx, Opt(Some(value)))
        },
        "fromServer" => |ctx, value| mark_server(ctx, value, true),
        "serverContainer" => |ctx, value| mark_server(ctx, value, false),
        "isPlainObject" => is_plain_object,
        "localeCompare" => locale_compare,
        "hide" => hide,
    }
    register_bytes(ctx, &internals)
}

#[cfg(test)]
mod tests {
    use crate::engine::{eval_user, Engine};

    #[test]
    fn binary_text_helpers_preserve_utf16_units_and_lenient_base64() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r#"[btoa('\u0101\ud800'), atob('Z!m_\n='), atob('Z')].map(
                    s => Array.from(s, c => c.charCodeAt(0)).join(',')
                ).join(';')"#,
                "<test>",
            )
            .unwrap();
            assert_eq!(result.get::<String>().unwrap(), "65,81,65,61;102,111;");
        });
    }

    #[test]
    fn completion_assimilates_thenables() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(&ctx, "({ then(resolve) { setImmediate(resolve, 42); } })", "<test>").unwrap();
            assert_eq!(result.as_int(), Some(42));
            let result = eval_user(&ctx, "({ get then() { throw 42; }, ordinary: true })", "<test>").unwrap();
            assert!(result.as_object().unwrap().get::<_, bool>("ordinary").unwrap());
        });
    }
}
