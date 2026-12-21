//! Shared shell bindings and utilities.

use std::cmp::Ordering;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use rquickjs::{
    function::{Opt, This},
    object::Property,
    Array, Constructor, Ctx, Error, Function, Object, Result, String as JsString, Symbol, TypedArray, Undefined, Value,
};

use crate::{engine::msh, native};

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
    let units = code_units(text)?;
    let (pairs, _) = units.as_chunks::<2>();
    for pair in pairs {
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

fn base64_input<'js>(ctx: &Ctx<'js>, input: Option<Value<'js>>) -> Result<JsString<'js>> {
    if input.is_none() {
        return Err(web_text_error(ctx, "TypeError", "ERR_MISSING_ARGS", "The \"input\" argument must be specified"));
    }
    js_string(ctx, input)
}

fn web_text_error<'js>(ctx: &Ctx<'js>, name: &str, code: impl rquickjs::IntoJs<'js>, message: &str) -> Error {
    let result = (|| {
        let ctor: Constructor = ctx.globals().get(if name == "TypeError" { "TypeError" } else { "Error" })?;
        let error: Object = ctor.construct((message,))?;
        error.prop("name", Property::from(name).configurable())?;
        error.set("code", code)?;
        Ok::<_, Error>(error)
    })();
    result.map_or_else(|error| error, |error| ctx.throw(error.into_value()))
}

fn btoa<'js>(ctx: Ctx<'js>, Opt(input): Opt<Value<'js>>) -> Result<String> {
    let units = code_units(base64_input(&ctx, input)?)?;
    let bytes = units
        .into_iter()
        .map(u8::try_from)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| web_text_error(&ctx, "InvalidCharacterError", 5, "Invalid character"))?;
    Ok(STANDARD.encode(bytes))
}

fn atob<'js>(ctx: Ctx<'js>, Opt(input): Opt<Value<'js>>) -> Result<String> {
    let units = code_units(base64_input(&ctx, input)?)?;
    let invalid = || web_text_error(&ctx, "InvalidCharacterError", 5, "Invalid character");
    let mut bytes =
        units.into_iter().map(u8::try_from).collect::<std::result::Result<Vec<_>, _>>().map_err(|_| invalid())?;
    bytes.retain(|byte| !matches!(byte, b'\t' | b'\n' | b'\x0c' | b'\r' | b' '));
    if bytes.len() % 4 == 0 {
        for _ in 0..2 {
            if bytes.last() == Some(&b'=') {
                bytes.pop();
            }
        }
    }
    if !bytes.iter().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/')) {
        return Err(invalid());
    }
    if bytes.len() % 4 == 1 {
        return Err(web_text_error(
            &ctx,
            "InvalidCharacterError",
            5,
            "The string to be decoded is not correctly encoded.",
        ));
    }
    let alphabet = std::str::from_utf8(&bytes).expect("validated ASCII");
    let text = JsString::from_str(ctx, alphabet)?;
    Ok(from_base64(text)?.into_iter().map(char::from).collect())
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
    global.set("btoa", Function::new(ctx.clone(), btoa)?.with_name("btoa")?.with_length(1)?)?;
    global.set("atob", Function::new(ctx.clone(), atob)?.with_name("atob")?.with_length(1)?)?;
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

fn add_to_set<'js>(set: &Object<'js>, value: impl rquickjs::IntoJs<'js>) -> Result<()> {
    let add: Function = set.get("add")?;
    add.call((This(set.clone()), value))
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
    ctx.eval::<(), _>(include_str!("script_intrinsics.js"))?;
    let global = ctx.globals();
    let internals = Object::new(ctx.clone())?;
    global.prop("__msh", Property::from(internals.clone()))?;
    internals.set("version", env!("CARGO_PKG_VERSION"))?;
    register_config(ctx, &internals)?;
    let intrinsics = Object::new(ctx.clone())?;
    for name in ["Date", "RegExp", "Map"] {
        intrinsics.set(name, global.get::<_, Value>(name)?)?;
    }
    intrinsics.set("mapEntries", Function::new(ctx.clone(), map_entries)?)?;
    // BSON regexes behave like RegExp objects from the driver's realm. Keep
    // native regex slots and methods while giving decoded values their own prototype.
    let server_regexp: Function = ctx.eval(
        r#"
        ((NativeRegExp) => {
            function RegExp(pattern, flags) {
                return Reflect.construct(NativeRegExp, [pattern, flags], new.target || RegExp);
            }
            const descriptors = Object.getOwnPropertyDescriptors(NativeRegExp.prototype);
            delete descriptors.constructor;
            Object.defineProperties(RegExp.prototype, descriptors);
            return RegExp;
        })(RegExp)
    "#,
    )?;
    intrinsics.set("serverRegExp", server_regexp)?;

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
        "isPlainObject" => is_plain_object,
        "localeCompare" => locale_compare,
    }
    register_bytes(ctx, &internals)
}

#[cfg(test)]
mod tests {
    use crate::engine::{eval_user, msh, Engine};

    #[test]
    fn binary_text_helpers_preserve_utf16_units_and_lenient_base64() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let helpers: rquickjs::Object = msh(&ctx).get("bytes").unwrap();
            ctx.globals().set("binaryHelpers", helpers).unwrap();
            let result = eval_user(
                &ctx,
                r#"[binaryHelpers.fromLatin1('\u0101\ud800'), binaryHelpers.fromBase64('Z!m_\n='),
                    binaryHelpers.fromBase64('Z')].map(s => Array.from(s).join(',')).join(';')"#,
                "<test>",
            )
            .unwrap();
            assert_eq!(result.get::<String>().unwrap(), "1,0;102,111;");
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
