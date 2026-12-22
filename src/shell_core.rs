//! Shared shell bindings and utilities.

use std::cmp::Ordering;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use rquickjs::{
    function::{Opt, This},
    object::Property,
    Array, Constructor, Ctx, Error, Function, Object, Result, String as JsString, Symbol, Undefined, Value,
};

pub(crate) fn js_string<'js>(ctx: &Ctx<'js>, value: Option<Value<'js>>) -> Result<JsString<'js>> {
    let string: Function = ctx.globals().get("String")?;
    string.call((value.unwrap_or_else(|| Value::new_undefined(ctx.clone())),))
}

pub(crate) fn with_code_units<T>(value: &JsString<'_>, read: impl FnOnce(&[u16]) -> T) -> Result<T> {
    use rquickjs::qjs;
    use std::{ptr::NonNull, slice};

    struct Buffer<'a, 'js> {
        ctx: &'a Ctx<'js>,
        data: NonNull<u16>,
    }

    impl Drop for Buffer<'_, '_> {
        fn drop(&mut self) {
            // This buffer holds the reference acquired by QuickJS below.
            unsafe { qjs::JS_FreeCStringUTF16(self.ctx.as_raw().as_ptr(), self.data.as_ptr()) };
        }
    }

    let ctx = value.ctx();
    let mut len = 0;
    // The string and its context are alive. QuickJS returns immutable UTF-16
    // storage and retains it until JS_FreeCStringUTF16, including lone surrogates.
    let data = unsafe { qjs::JS_ToCStringLenUTF16(ctx.as_raw().as_ptr(), &mut len, value.as_raw()) };
    let data = NonNull::new(data.cast_mut()).ok_or(Error::Exception)?;
    let buffer = Buffer { ctx, data };
    let units = unsafe { slice::from_raw_parts(buffer.data.as_ptr(), len as usize) };
    Ok(read(units))
}

/// Read a string for display, replacing each lone surrogate.
pub(crate) fn display_text(value: &JsString<'_>) -> Result<String> {
    value.to_string().or_else(|_| with_code_units(value, String::from_utf16_lossy))
}

pub(crate) fn code_units(value: JsString<'_>) -> Result<Vec<u16>> {
    with_code_units(&value, <[u16]>::to_vec)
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

pub(crate) fn locale_compare(left: &str, right: &str) -> Ordering {
    let order = left.chars().map(collation_rank).cmp(right.chars().map(collation_rank));
    order.then_with(|| {
        left.chars()
            .zip(right.chars())
            .find_map(|(a, b)| {
                (a != b)
                    .then(|| if a.to_lowercase().eq(std::iter::once(a)) { Ordering::Less } else { Ordering::Greater })
            })
            .unwrap_or(Ordering::Equal)
    })
}

fn map_entries<'js>(ctx: Ctx<'js>, map: Object<'js>) -> Result<Array<'js>> {
    let entries: Function = map.get("entries")?;
    let iterator: Value = entries.call((This(map),))?;
    let array: Object = ctx.globals().get("Array")?;
    let from: Function = array.get("from")?;
    from.call((This(array), iterator))
}

fn register_config<'js>(ctx: &Ctx<'js>, internals: &Object<'js>) -> Result<()> {
    let user = crate::shell::config::default_settings(ctx)?;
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
    let object: Object = global.get("Object")?;
    let object_prototype: Object = object.get("prototype")?;
    intrinsics.set("objectPrototype", object_prototype.clone())?;
    intrinsics.set("objectHasOwnProperty", object_prototype.get::<_, Function>("hasOwnProperty")?)?;
    intrinsics.set("objectGetPrototypeOf", object.get::<_, Function>("getPrototypeOf")?)?;
    intrinsics.set("objectAssign", object.get::<_, Function>("assign")?)?;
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
    global.set("btoa", Function::new(ctx.clone(), btoa)?.with_name("btoa")?.with_length(1)?)?;
    global.set("atob", Function::new(ctx.clone(), atob)?.with_name("atob")?.with_length(1)?)
}

#[cfg(test)]
mod tests {
    use super::{from_base64, JsString};
    use crate::engine::{eval_user, Engine};

    #[test]
    fn base64_input_is_read_as_leniently_as_in_node() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let decode = |text| from_base64(JsString::from_str(ctx.clone(), text).unwrap()).unwrap();
            assert_eq!(decode("Z!m_\n="), [102, 111]);
            assert!(decode("Z").is_empty());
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
