//! BSON object IDs, numeric wrappers, and document-oriented scalar types.

use std::{str::FromStr, sync::LazyLock};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use mongodb::bson::{oid::ObjectId, Decimal128};
use regex::Regex;
use rquickjs::{
    function::{Opt, Rest, This},
    object::{Accessor, Filter},
    Atom, Coerced, Constructor, Ctx, Error, Function, Object, Result, TypedArray, Value,
};

use super::{
    argument, assert_arg, bson_error, call, class, constructor, describe, invalid_input, js_string, method, nullish,
    option, show, static_method, tagged,
};
use crate::engine::msh;

fn object_id<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let input = argument(&ctx, &args, 0);
    assert_arg(&ctx, &input, &["undefined", "string", "number", "object"], 0, "ObjectId")?;
    let views: Object = ctx.globals().get("ArrayBuffer")?;
    let mut id = input.clone();
    if let Some(obj) = input.as_object().filter(|_| !input.is_function()) {
        if obj.contains_key("id")? {
            id = obj.get("id")?;
            if !id.is_string() && !call::<bool>(&views, "isView", (id.clone(),))? {
                return Err(bson_error(&ctx, "Argument passed in must have an id that is of type string or Buffer"));
            }
            if obj.get::<_, Value>("toHexString")?.is_function() {
                let hex: Value = call(obj, "toHexString", ())?;
                let bytes = msh(&ctx).get::<_, Object>("bytes")?;
                id = call(&bytes, "fromHex", (hex,))?;
            }
        }
    }

    let buffer = if nullish(&id) || id.is_number() {
        let mut bytes = ObjectId::new().bytes();
        if let Some(number) = id.as_number() {
            let seconds = Value::new_float(ctx.clone(), number.floor()).get::<Coerced<i32>>()?.0 as u32;
            bytes[..4].copy_from_slice(&seconds.to_be_bytes());
        }
        TypedArray::new_copy(ctx.clone(), bytes)?
    } else if let Some(text) = id.as_string() {
        let id = ObjectId::parse_str(text.to_string()?).map_err(|_| {
            bson_error(&ctx, "input must be a 24 character hex string, 12 byte Uint8Array, or an integer")
        })?;
        TypedArray::new_copy(ctx.clone(), id.bytes())?
    } else if call::<bool>(&views, "isView", (id.clone(),))?
        && id.as_object().is_some_and(|view| view.get::<_, u32>("byteLength").ok() == Some(12))
    {
        call(&ctx.globals().get("Uint8Array")?, "from", (id.clone(),))?
    } else {
        return Err(bson_error(&ctx, "Argument passed in does not match the accepted types"));
    };
    let object = tagged(&ctx, "buffer", buffer)?;
    if id.is_string() && oid_cache_enabled(&ctx)?.get::<Coerced<bool>>()?.0 {
        let cache: Object = msh(&ctx).get("objectIdHexCache")?;
        call::<Value>(&cache, "set", (object.clone(), id))?;
    }
    Ok(object)
}

fn oid_cache_enabled<'js>(ctx: &Ctx<'js>) -> Result<Value<'js>> {
    constructor(ctx, "ObjectId")?.get("cacheHexString")
}

fn oid_buffer_hex(oid: &Object<'_>) -> Result<String> {
    let buffer: TypedArray<u8> = oid.get("buffer")?;
    Ok(hex::encode(unsafe { buffer.as_bytes() }.unwrap_or_default()))
}

fn oid_hex(This(oid): This<Object<'_>>) -> Result<String> {
    let ctx = oid.ctx();
    if !oid_cache_enabled(ctx)?.get::<Coerced<bool>>()?.0 {
        return oid_buffer_hex(&oid);
    }
    let cache: Object = msh(ctx).get("objectIdHexCache")?;
    if let Some(hex) = call::<Option<String>>(&cache, "get", (oid.clone(),))? {
        return Ok(hex);
    }
    let hex = oid_buffer_hex(&oid)?;
    call::<Value>(&cache, "set", (oid, hex.as_str()))?;
    Ok(hex)
}

fn oid_serialize<'js>(
    This(oid): This<Object<'js>>,
    destination: Object<'js>,
    Coerced(offset): Coerced<f64>,
) -> Result<i32> {
    let buffer: Object = oid.get("buffer")?;
    for index in 0..12 {
        let position = offset + f64::from(index);
        let key = Atom::from_value(oid.ctx().clone(), &Value::new_float(oid.ctx().clone(), position))?;
        destination.set(key, buffer.get::<_, Value>(index)?)?;
    }
    Ok(12)
}

fn oid_string<'js>(This(oid): This<Object<'js>>, Opt(encoding): Opt<Value<'js>>) -> Result<String> {
    if encoding.and_then(|value| value.as_string().and_then(|value| value.to_string().ok())).as_deref()
        == Some("base64")
    {
        let buffer: TypedArray<u8> = oid.get("buffer")?;
        Ok(STANDARD.encode(unsafe { buffer.as_bytes() }.unwrap_or_default()))
    } else {
        oid_hex(This(oid))
    }
}

fn oid_equals<'js>(This(oid): This<Object<'js>>, Opt(other): Opt<Value<'js>>) -> Result<bool> {
    let Some(other) = other.filter(|value| !nullish(value)) else { return Ok(false) };
    let ctx = oid.ctx();
    let hex = oid_hex(This(oid.clone()))?;
    if let Some(text) = other.as_string() {
        return Ok(text.to_string()?.to_lowercase() == hex);
    }
    if let Some(other) = other.as_object().filter(|_| !other.is_function()) {
        if other.is_instance_of(constructor(ctx, "ObjectId")?) {
            return Ok(oid_hex(This(other.clone()))? == hex);
        }
        if other.get::<_, Value>("toHexString")?.is_function() {
            let text = js_string(ctx, call(other, "toHexString", ())?)?;
            return Ok(text.to_lowercase() == hex);
        }
    }
    Ok(false)
}

fn oid_timestamp<'js>(This(oid): This<Object<'js>>) -> Result<Object<'js>> {
    let buffer: TypedArray<u8> = oid.get("buffer")?;
    let data = unsafe { buffer.as_bytes() }.unwrap_or_default();
    let mut bytes = [0; 4];
    let len = data.len().min(4);
    bytes[..len].copy_from_slice(&data[..len]);
    let ms = f64::from(u32::from_be_bytes(bytes)) * 1000.0;
    oid.ctx().globals().get::<_, Constructor>("Date")?.construct((ms,))
}

fn oid_from_time<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let time = argument(&ctx, &args, 0).get::<Coerced<f64>>()?.0;
    let seconds = Value::new_float(ctx.clone(), time.floor()).get::<Coerced<i32>>()?.0 as u32;
    constructor(&ctx, "ObjectId")?.construct((format!("{seconds:08x}0000000000000000"),))
}

fn oid_from_hex<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0);
    if !value
        .as_string()
        .is_some_and(|s| s.to_string().is_ok_and(|s| s.len() == 24 && s.bytes().all(|b| b.is_ascii_hexdigit())))
    {
        return Err(bson_error(&ctx, "hex string must be 24 characters"));
    }
    constructor(&ctx, "ObjectId")?.construct((value,))
}

fn register_object_id<'js>(bson: &Object<'js>) -> Result<()> {
    let ctx = bson.ctx();
    let weak_map: Constructor = ctx.globals().get("WeakMap")?;
    msh(ctx).set("objectIdHexCache", weak_map.construct::<_, Object>(())?)?;
    let proto = Object::new(ctx.clone())?;
    let ctor = class(bson, "ObjectId", 1, proto.clone(), object_id)?;
    describe(&proto, "ObjectId", |This(oid): This<Object<'js>>, Rest(args)| {
        let hex: String = call(&oid, "toHexString", ())?;
        Ok::<_, Error>(format!("ObjectId({})", show(oid.ctx(), hex, &argument(oid.ctx(), &args, 1))?))
    })?;
    proto.prop(
        "id",
        Accessor::from(|This(oid): This<Object<'js>>| oid.get::<_, Value>("buffer"))
            .set(|This(oid): This<Object<'js>>, value: Value<'js>| -> Result<()> {
                oid.set("buffer", value)?;
                if oid_cache_enabled(oid.ctx())?.get::<Coerced<bool>>()?.0 {
                    let cache: Object = msh(oid.ctx()).get("objectIdHexCache")?;
                    call::<Value>(&cache, "set", (oid.clone(), oid_buffer_hex(&oid)?))?;
                }
                Ok(())
            })
            .configurable(),
    )?;
    method(&proto, "isCached", 0, |This(oid): This<Object<'js>>| {
        let enabled = oid_cache_enabled(oid.ctx())?;
        if !enabled.get::<Coerced<bool>>()?.0 {
            return Ok(enabled);
        }
        let cache: Object = msh(oid.ctx()).get("objectIdHexCache")?;
        call(&cache, "has", (oid,))
    })?;
    method(&proto, "serializeInto", 2, oid_serialize)?;
    method(&proto, "toHexString", 0, oid_hex)?;
    method(&proto, "toString", 1, oid_string)?;
    method(&proto, "toJSON", 0, oid_hex)?;
    method(&proto, "equals", 1, oid_equals)?;
    method(&proto, "getTimestamp", 0, oid_timestamp)?;
    method(&proto, "toExtendedJSON", 0, |This(oid): This<Object<'js>>| {
        let hex = oid_hex(This(oid.clone()))?;
        tagged(oid.ctx(), "$oid", hex)
    })?;
    static_method(&ctor, "createFromTime", 1, oid_from_time)?;
    static_method(&ctor, "createFromHexString", 1, oid_from_hex)?;
    static_method(&ctor, "createFromBase64", 1, |ctx: Ctx<'js>, Rest(args)| {
        let input = argument(&ctx, &args, 0);
        if !input.as_string().is_some_and(|text| text.to_string().is_ok_and(|text| text.encode_utf16().count() == 16)) {
            return Err(bson_error(&ctx, "base64 string must be 16 characters"));
        }
        let data: Value = call(&msh(&ctx).get("bytes")?, "fromBase64", (input,))?;
        constructor(&ctx, "ObjectId")?.construct::<_, Object>((data,))
    })?;
    static_method(&ctor, "generate", 1, |ctx: Ctx<'js>, Rest(args)| {
        let oid: Object = constructor(&ctx, "ObjectId")?.construct((argument(&ctx, &args, 0),))?;
        oid.get::<_, Value>("buffer")
    })?;
    static_method(&ctor, "isValid", 1, |ctx: Ctx<'js>, Rest(args)| {
        let id = argument(&ctx, &args, 0);
        if nullish(&id) {
            return Ok(false);
        }
        match constructor(&ctx, "ObjectId")?.construct::<_, Object>((id,)) {
            Ok(_) => Ok(true),
            Err(Error::Exception) => {
                let _ = ctx.catch();
                Ok(false)
            }
            Err(error) => Err(error),
        }
    })?;
    Ok(())
}

fn numeric<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>, int: bool) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0);
    let number: Object = ctx.globals().get("Number")?;
    let value = if value.as_object().is_some_and(|object| object.is_instance_of(number)) {
        call(value.as_object().expect("number object"), "valueOf", ())?
    } else {
        value
    };
    let value: Coerced<f64> = value.get()?;
    let value = Value::new_float(ctx.clone(), value.0);
    if int {
        tagged(&ctx, "value", value.get::<Coerced<i32>>()?.0)
    } else {
        tagged(&ctx, "value", value)
    }
}

fn number_value<'js>(This(object): This<Object<'js>>) -> Result<Value<'js>> {
    object.get("value")
}

fn number_to_string<'js>(This(object): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let ctx = object.ctx();
    let number: Object = ctx.globals().get("Number")?;
    let prototype: Object = number.get("prototype")?;
    let to_string: Function = prototype.get("toString")?;
    to_string.call((This(object.get::<_, Value>("value")?), argument(ctx, &args, 0)))
}

fn number_from_string<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>, int: bool) -> Result<Object<'js>> {
    static INTEGER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[+-]?[0-9]+$").unwrap());
    let input = js_string(&ctx, argument(&ctx, &args, 0))?;
    let text = input.trim_matches(|ch: char| (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}');
    let kind = if int { "Int32" } else { "Double" };
    if int && !INTEGER.is_match(text) {
        return Err(bson_error(&ctx, format!("Input: '{input}' is not a valid Int32 string")));
    }
    let number: Function = ctx.globals().get("Number")?;
    let value: f64 = number.call((text,))?;
    if int && !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value) {
        return Err(bson_error(
            &ctx,
            format!("Input: '{input}' is smaller than the minimum value for Int32 or larger than the maximum"),
        ));
    }
    if !int && (text.is_empty() || value.is_nan() && text != "NaN") {
        return Err(bson_error(&ctx, format!("Input: '{input}' is not a valid Double string")));
    }
    constructor(&ctx, kind)?.construct((Value::new_float(ctx, value),))
}

fn number_extended_json<'js>(
    This(object): This<Object<'js>>,
    Rest(args): Rest<Value<'js>>,
    int: bool,
) -> Result<Value<'js>> {
    let ctx = object.ctx();
    let opts = argument(ctx, &args, 0);
    let value: Value = object.get("value")?;
    let n = value.get::<Coerced<f64>>()?.0;
    if option(&opts, "legacy")? || option(&opts, "relaxed")? && (int || n.is_finite()) {
        return Ok(value);
    }
    let text = if !int && n == 0.0 && n.is_sign_negative() {
        "-0.0".to_owned()
    } else if !int && n.fract() == 0.0 {
        let proto: Object = ctx.globals().get::<_, Object>("Number")?.get("prototype")?;
        proto.get::<_, Function>("toFixed")?.call((This(value), 1))?
    } else {
        value.get::<Coerced<String>>()?.0
    };
    tagged(ctx, if int { "$numberInt" } else { "$numberDouble" }, text).map(Object::into_value)
}

fn register_numbers<'js>(bson: &Object<'js>) -> Result<()> {
    for (name, int) in [("Int32", true), ("Double", false)] {
        let proto = Object::new(bson.ctx().clone())?;
        let ctor = class(bson, name, 1, proto.clone(), move |ctx, args| numeric(ctx, args, int))?;
        describe(&proto, name, move |This(object): This<Object<'js>>, Rest(args)| {
            let ctx = object.ctx();
            let value: Value = object.get("value")?;
            let shown = show(ctx, value, &argument(ctx, &args, 1))?;
            Ok::<_, Error>(format!("{name}({shown})"))
        })?;
        method(&proto, "valueOf", 0, number_value)?;
        method(&proto, "toJSON", 0, number_value)?;
        method(&proto, "toString", 1, number_to_string)?;
        method(&proto, "toExtendedJSON", 1, move |this, args| number_extended_json(this, args, int))?;
        static_method(&ctor, "fromString", 1, move |ctx, args| number_from_string(ctx, args, int))?;
    }
    Ok(())
}

fn decimal_bytes<'js>(ctx: &Ctx<'js>, input: &str) -> Result<TypedArray<'js, u8>> {
    let parsed =
        Decimal128::from_str(input).map_err(|_| bson_error(ctx, format!("{input} not a valid Decimal128 string")))?;
    TypedArray::new_copy(ctx.clone(), parsed.bytes())
}

fn decimal<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let input = argument(&ctx, &args, 0);
    let bytes = if let Some(input) = input.as_string() {
        decimal_bytes(&ctx, &input.to_string()?)?
    } else if let Some(bytes) = input.as_object().and_then(Object::as_typed_array::<u8>) {
        if bytes.len() != 16 {
            return Err(bson_error(&ctx, "Decimal128 must take a Buffer of 16 bytes"));
        }
        bytes.clone()
    } else {
        return Err(bson_error(&ctx, "Decimal128 must take a Buffer or string"));
    };
    tagged(&ctx, "bytes", bytes)
}

fn decimal_from_string<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let text = js_string(&ctx, argument(&ctx, &args, 0))?;
    constructor(&ctx, "Decimal128")?.construct((decimal_bytes(&ctx, &text)?,))
}

fn decimal_with_rounding<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    const MIN_EXPONENT: i32 = -6176;
    const MAX_EXPONENT: i32 = 6111;
    const PRECISION: usize = 34;
    static FINITE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([+-]?)([0-9]+|[0-9]*\.[0-9]*)?([eE])?([+-]?)([0-9]*)$").unwrap());

    let input = argument(&ctx, &args, 0);
    let text = js_string(&ctx, input)?;
    let invalid = || bson_error(&ctx, format!("{text} not a valid Decimal128 string"));
    let reason = |reason| bson_error(&ctx, format!("\"{text}\" is not a valid Decimal128 string - {reason}"));
    let make = |normalized: &str| constructor(&ctx, "Decimal128")?.construct((decimal_bytes(&ctx, normalized)?,));
    if text.len() >= 7000 {
        return Err(invalid());
    }
    if matches!(text.trim_start_matches(['+', '-']).to_ascii_lowercase().as_str(), "nan" | "inf" | "infinity") {
        return make(&text);
    }
    let parts = FINITE.captures(&text).ok_or_else(invalid)?;
    let sign = &parts[1];
    let base = parts.get(2).map(|part| part.as_str()).unwrap_or_default();
    let exponent_digits = &parts[5];
    let has_exponent = parts.get(3).is_some();
    if has_exponent && exponent_digits.is_empty() {
        return Err(reason("missing exponent power"));
    }
    if has_exponent && base.is_empty() {
        return Err(reason("missing exponent base"));
    }
    if !has_exponent && (!parts[4].is_empty() || !exponent_digits.is_empty()) {
        return Err(reason("missing e before exponent"));
    }
    let (whole, fractional) = base.split_once('.').unwrap_or((base, ""));
    if whole.is_empty() && fractional.is_empty() {
        return Err(invalid());
    }
    let coefficient = format!("{whole}{fractional}");
    let digits = coefficient.trim_start_matches('0');
    let power = format!("{}{exponent_digits}", &parts[4]).parse::<i32>().unwrap_or_else(|_| {
        if !has_exponent {
            0
        } else if &parts[4] == "-" {
            i32::MIN
        } else {
            i32::MAX
        }
    });
    let mut exponent = power.saturating_sub(fractional.len() as i32);
    // The BSON parser clamps extremely negative exponents before shifting the coefficient.
    if exponent < -(1 << 14) {
        exponent = MIN_EXPONENT;
    }
    if digits.is_empty() {
        return make(&format!("{sign}0E{}", exponent.clamp(MIN_EXPONENT, MAX_EXPONENT)));
    }
    let stored = digits.len().min(PRECISION);
    if exponent > MAX_EXPONENT {
        if exponent > MAX_EXPONENT + (PRECISION - stored) as i32 {
            return Err(reason("overflow"));
        }
        return make(&format!("{sign}{digits}E{exponent}"));
    }

    // The BSON parser uses offsets into the original text to find the digits
    // it rounds away, including a radix-point offset even before the point.
    let raw_digits = text.as_bytes();
    let start = sign.len() + coefficient.len() - digits.len() + usize::from(base.contains('.'));
    let mut significant = digits.len();
    while significant > 1 && raw_digits.get(start + significant - 1) == Some(&b'0') {
        significant -= 1;
    }
    exponent += (digits.len() - stored) as i32;
    if exponent > MAX_EXPONENT {
        return Err(reason("overflow"));
    }
    let shift = MIN_EXPONENT.saturating_sub(exponent).max(0) as usize;
    let kept = stored.saturating_sub(shift);
    exponent = exponent.max(MIN_EXPONENT);
    if kept == 0 {
        let coefficient = if significant < stored { "0" } else { &digits[..1] };
        return make(&format!("{sign}{coefficient}E{exponent}"));
    }
    let mut coefficient: u128 = digits[..kept].parse().expect("at most 34 decimal digits");
    if kept < significant {
        let next = raw_digits.get(start + kept).copied().filter(u8::is_ascii_digit).unwrap_or(b'0');
        let tail = raw_digits.get((start + kept + 1)..(sign.len() + base.len())).unwrap_or_default();
        if next > b'5'
            || (next == b'5' && (coefficient % 2 == 1 || tail.iter().any(|digit| (b'1'..=b'9').contains(digit))))
        {
            coefficient += 1;
            if coefficient >= 10u128.pow(kept as u32) {
                if exponent == MAX_EXPONENT {
                    return make(&format!("{sign}Infinity"));
                }
                coefficient /= 10;
                exponent += 1;
            }
        }
    }
    make(&format!("{sign}{coefficient}E{exponent}"))
}

fn decimal_string(This(object): This<Object<'_>>) -> Result<String> {
    let bytes: TypedArray<u8> = object.get("bytes")?;
    let bytes = unsafe { bytes.as_bytes() }
        .and_then(|bytes| <[u8; 16]>::try_from(bytes).ok())
        .ok_or_else(|| bson_error(object.ctx(), "invalid Decimal128"))?;
    Ok(Decimal128::from_bytes(bytes).to_string())
}

fn decimal_json(This(object): This<Object<'_>>) -> Result<Object<'_>> {
    let string: Value = call(&object, "toString", ())?;
    tagged(object.ctx(), "$numberDecimal", string)
}

fn register_decimal<'js>(bson: &Object<'js>) -> Result<()> {
    let prototype = Object::new(bson.ctx().clone())?;
    let ctor = class(bson, "Decimal128", 1, prototype.clone(), decimal)?;
    describe(&prototype, "Decimal128", |This(object): This<Object<'js>>, Rest(args)| {
        let ctx = object.ctx();
        let text: Value = call(&object, "toString", ())?;
        Ok::<_, Error>(format!("Decimal128({})", show(ctx, text, &argument(ctx, &args, 1))?))
    })?;
    method(&prototype, "toString", 0, decimal_string)?;
    method(&prototype, "toJSON", 0, decimal_json)?;
    method(&prototype, "toExtendedJSON", 0, decimal_json)?;
    static_method(&ctor, "fromString", 1, decimal_from_string)?;
    static_method(&ctor, "fromStringWithRounding", 1, decimal_with_rounding).map(drop)
}

fn register_boundary<'js>(bson: &Object<'js>, name: &'static str, key: &'static str) -> Result<()> {
    let prototype = Object::new(bson.ctx().clone())?;
    let ctor = class(bson, name, 0, prototype.clone(), |ctx: Ctx<'js>| Object::new(ctx))?;
    describe(&prototype, name, move || format!("{name}()"))?;
    method(&prototype, "toExtendedJSON", 0, move |ctx: Ctx<'js>| tagged(&ctx, key, 1))?;
    static_method(&ctor, "toBSON", 0, move |ctx: Ctx<'js>| constructor(&ctx, name)?.construct::<_, Object>(()))?;
    Ok(())
}

fn bson_regex<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let pattern = argument(&ctx, &args, 0);
    let options = argument(&ctx, &args, 1);
    let mut flags: Vec<_> = if nullish(&options) { Vec::new() } else { js_string(&ctx, options)?.chars().collect() };
    flags.sort_unstable();
    let options: String = flags.iter().collect();
    let pattern_text = js_string(&ctx, pattern.clone())?;
    if pattern_text.contains('\0') || options.contains('\0') {
        let (kind, input) = if pattern_text.contains('\0') {
            ("patterns", pattern)
        } else {
            ("options", rquickjs::String::from_str(ctx.clone(), &options)?.into_value())
        };
        let json: Object = ctx.globals().get("JSON")?;
        let text: Coerced<String> = call(&json, "stringify", (input,))?;
        return Err(bson_error(&ctx, format!("BSON Regex {kind} cannot contain null bytes, found: {}", text.0)));
    }
    for flag in flags {
        if !"imxlsu".contains(flag) {
            return Err(bson_error(&ctx, format!("The regular expression option [{flag}] is not supported")));
        }
    }
    let regex = Object::new(ctx)?;
    regex.set("pattern", pattern)?;
    regex.set("options", options)?;
    Ok(regex)
}

fn register_regex<'js>(bson: &Object<'js>) -> Result<()> {
    let prototype = Object::new(bson.ctx().clone())?;
    let ctor = class(bson, "BSONRegExp", 2, prototype.clone(), bson_regex)?;
    static_method(&ctor, "parseOptions", 1, |ctx: Ctx<'js>, Rest(args)| -> Result<String> {
        let flags = argument(&ctx, &args, 0);
        if !flags.get::<Coerced<bool>>()?.0 {
            return Ok(String::new());
        }
        let flags =
            flags.as_string().ok_or_else(|| rquickjs::Exception::throw_type(&ctx, "e.split is not a function"))?;
        let mut flags: Vec<_> = flags.to_string()?.chars().collect();
        flags.sort_unstable();
        Ok(flags.into_iter().collect::<String>())
    })?;
    describe(&prototype, "BSONRegExp", |This(regex): This<Object<'js>>, Rest(args)| {
        let ctx = regex.ctx();
        let opts = argument(ctx, &args, 1);
        let pattern = show(ctx, js_string(ctx, regex.get("pattern")?)?, &opts)?;
        let options = show(ctx, js_string(ctx, regex.get("options")?)?, &opts)?;
        Ok::<_, Error>(format!("BSONRegExp({pattern}, {options})"))
    })?;
    method(&prototype, "toExtendedJSON", 1, |This(regex): This<Object<'js>>, Rest(args)| {
        let ctx = regex.ctx();
        let opts = argument(ctx, &args, 0);
        let pattern: Value = regex.get("pattern")?;
        let flags: Value = regex.get("options")?;
        if option(&opts, "legacy")? {
            let out = tagged(ctx, "$regex", pattern)?;
            out.set("$options", flags)?;
            Ok(out)
        } else {
            let re = tagged(ctx, "pattern", pattern)?;
            re.set("options", flags)?;
            tagged(ctx, "$regularExpression", re)
        }
    })?;
    Ok(())
}

fn register_symbol<'js>(bson: &Object<'js>) -> Result<()> {
    let prototype = Object::new(bson.ctx().clone())?;
    class(bson, "BSONSymbol", 1, prototype.clone(), |ctx: Ctx<'js>, Rest(args)| {
        tagged(&ctx, "value", argument(&ctx, &args, 0))
    })?;
    describe(&prototype, "BSONSymbol", |This(symbol): This<Object<'js>>, Rest(args)| {
        let ctx = symbol.ctx();
        Ok::<_, Error>(format!(
            "BSONSymbol({})",
            show(ctx, symbol.get::<_, Value>("value")?, &argument(ctx, &args, 1))?
        ))
    })?;
    for name in ["valueOf", "toString", "toJSON"] {
        method(&prototype, name, 0, number_value)?;
    }
    method(&prototype, "toExtendedJSON", 0, |This(symbol): This<Object<'js>>| {
        tagged(symbol.ctx(), "$symbol", symbol.get::<_, Value>("value")?)
    })?;
    Ok(())
}

fn new_code<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let code = argument(&ctx, &args, 0);
    let scope = argument(&ctx, &args, 1);
    assert_arg(&ctx, &code, &["string", "function", "undefined"], 0, "Code")?;
    assert_arg(&ctx, &scope, &["object", "undefined"], 1, "Code")?;
    let code = if code.is_undefined() {
        String::new()
    } else if let Some(receiver) = code.as_object() {
        call(receiver, "toString", ())?
    } else {
        code.get()?
    };
    let object = tagged(&ctx, "code", code)?;
    object.set("scope", if scope.is_undefined() { Value::new_null(ctx) } else { scope })?;
    Ok(object)
}

fn code_json<'js>(This(code): This<Object<'js>>, extended: bool) -> Result<Object<'js>> {
    let key = if extended { "$code" } else { "code" };
    let out = tagged(code.ctx(), key, code.get::<_, Value>("code")?)?;
    let scope: Value = code.get("scope")?;
    if (extended && scope.get::<Coerced<bool>>()?.0) || (!extended && !nullish(&scope)) {
        out.set(if extended { "$scope" } else { "scope" }, scope)?;
    }
    Ok(out)
}

fn register_code<'js>(bson: &Object<'js>) -> Result<()> {
    let prototype = Object::new(bson.ctx().clone())?;
    class(bson, "Code", 0, prototype.clone(), new_code)?;
    describe(&prototype, "Code", |This(code): This<Object<'js>>, Rest(args)| {
        let ctx = code.ctx();
        let opts = argument(ctx, &args, 1);
        let text = show(ctx, js_string(ctx, code.get("code")?)?, &opts)?;
        let scope: Value = code.get("scope")?;
        let scope = if nullish(&scope) { String::new() } else { format!(", {}", show(ctx, scope, &opts)?) };
        Ok::<_, Error>(format!("Code({text}{scope})"))
    })?;
    method(&prototype, "toJSON", 0, |this| code_json(this, false))?;
    method(&prototype, "toExtendedJSON", 0, |this| code_json(this, true))?;
    Ok(())
}

fn dbref<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let mut collection = argument(&ctx, &args, 0);
    let id = argument(&ctx, &args, 1);
    let mut db = argument(&ctx, &args, 2);
    let fields = argument(&ctx, &args, 3);
    assert_arg(&ctx, &collection, &["string"], 0, "DBRef")?;
    assert_arg(&ctx, &db, &["string", "undefined"], 2, "DBRef")?;
    assert_arg(&ctx, &fields, &["object", "undefined"], 3, "DBRef")?;
    let name = js_string(&ctx, collection.clone())?;
    if let Some((database, coll)) = name.split_once('.').filter(|(_, coll)| !coll.contains('.')) {
        db = rquickjs::String::from_str(ctx.clone(), database)?.into_value();
        collection = rquickjs::String::from_str(ctx.clone(), coll)?.into_value();
    }
    let out = tagged(&ctx, "collection", collection)?;
    out.set("oid", id)?;
    out.set("db", db)?;
    out.set("fields", if fields.get::<Coerced<bool>>()?.0 { fields } else { Object::new(ctx)?.into_value() })?;
    Ok(out)
}

fn dbref_json<'js>(This(object): This<Object<'js>>, extended: bool) -> Result<Object<'js>> {
    let ctx = object.ctx();
    let out = tagged(ctx, "$ref", object.get::<_, Value>("collection")?)?;
    out.set("$id", object.get::<_, Value>("oid")?)?;
    let db: Value = object.get("db")?;
    let object_class: Object = ctx.globals().get("Object")?;
    if extended && db.get::<Coerced<bool>>()?.0 {
        out.set("$db", db.clone())?;
    }
    call::<Value>(&object_class, "assign", (out.clone(), object.get::<_, Value>("fields")?))?;
    if !extended && !nullish(&db) {
        out.set("$db", db)?;
    }
    Ok(out)
}

fn register_dbref<'js>(bson: &Object<'js>) -> Result<()> {
    let proto = Object::new(bson.ctx().clone())?;
    class(bson, "DBRef", 4, proto.clone(), dbref)?;
    proto.prop(
        "namespace",
        Accessor::from(|This(value): This<Object<'js>>| value.get::<_, Value>("collection"))
            .set(|This(value): This<Object<'js>>, field: Value<'js>| value.set("collection", field))
            .configurable(),
    )?;
    describe(&proto, "DBRef", |This(reference): This<Object<'js>>, Rest(args)| {
        let ctx = reference.ctx();
        let opts = argument(ctx, &args, 1);
        let collection = show(ctx, js_string(ctx, reference.get("collection")?)?, &opts)?;
        let id = show(ctx, reference.get::<_, Value>("oid")?, &opts)?;
        let mut components = vec![collection, id];
        let db: Value = reference.get("db")?;
        if db.get::<Coerced<bool>>()?.0 {
            components.push(show(ctx, js_string(ctx, db)?, &opts)?);
        }
        if let Some(fields) = reference.get::<_, Value>("fields")?.into_object() {
            if fields.own_keys::<Atom>(Filter::new().string().enum_only()).next().is_some() {
                components.push(show(ctx, fields, &opts)?);
            }
        }
        Ok::<_, Error>(format!("DBRef({})", components.join(", ")))
    })?;
    method(&proto, "toJSON", 0, |this| dbref_json(this, false))?;
    method(&proto, "toExtendedJSON", 0, |this| dbref_json(this, true))?;
    Ok(())
}

pub fn iso_date<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    static ISO_DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?<Y>[0-9]{4})-?(?<M>[0-9]{2})-?(?<D>[0-9]{2})",
            r"(?:[T ](?<h>[0-9]{2})(?::?(?<m>[0-9]{2})(?::?(?<s>[0-9]{2})(?:\.(?<ms>[0-9]+))?)?)?",
            r"(?<tz>Z|[+-][0-9]{2}:?(?:[0-9]{2})?)?)?$"
        ))
        .unwrap()
    });
    static OFFSET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([+-])([0-9]{2}):?([0-9]{2})$").unwrap());
    let input = argument(&ctx, &args, 0);
    let date: Constructor = ctx.globals().get("Date")?;
    if input.is_undefined() {
        return date.construct(());
    }
    let Some(text) = input.as_string() else { return date.construct((input,)) };
    let text = text.to_string()?;
    if let Some(parts) = ISO_DATE.captures(&text) {
        let n = |name| parts.name(name).and_then(|text| text.as_str().parse::<i32>().ok()).unwrap_or_default();
        let (year, month, day, hour, minute, seconds) = (n("Y"), n("M"), n("D"), n("h"), n("m"), n("s"));
        if (1..=12).contains(&month) && (1..=31).contains(&day) && hour <= 24 && minute <= 59 && seconds <= 59 {
            let fraction = parts.name("ms").map(|part| part.as_str()).unwrap_or_default();
            let ms = fraction
                .bytes()
                .chain(std::iter::repeat(b'0'))
                .take(3)
                .fold(0, |ms, digit| ms * 10 + i32::from(digit - b'0'));
            let value: Object = date.construct((0,))?;
            call::<Value>(&value, "setUTCFullYear", (year, month - 1, day))?;
            call::<Value>(&value, "setUTCHours", (hour, minute, seconds, ms))?;
            let mut time: f64 = call(&value, "getTime", ())?;
            if let Some(tz) = parts.name("tz").filter(|text| text.as_str() != "Z") {
                if let Some(offset) = OFFSET.captures(tz.as_str()) {
                    let hours = offset[2].parse::<i32>().unwrap_or_default();
                    let minutes = offset[3].parse::<i32>().unwrap_or_default();
                    let direction = if &offset[1] == "-" { 1 } else { -1 };
                    time += f64::from(direction * (hours * 60 + minutes) * 60_000);
                } else {
                    time = f64::NAN;
                }
            }
            if (-62_167_219_200_000.0..=253_402_300_799_999.0).contains(&time) {
                return date.construct((time,));
            }
        }
    }
    let json: Object = ctx.globals().get("JSON")?;
    let text: String = call(&json, "stringify", (input,))?;
    Err(invalid_input(&ctx, format!("{text} is not a valid ISODate")))
}

pub fn register(bson: &Object<'_>) -> Result<()> {
    register_object_id(bson)?;
    register_numbers(bson)?;
    register_decimal(bson)?;
    register_boundary(bson, "MinKey", "$minKey")?;
    register_boundary(bson, "MaxKey", "$maxKey")?;
    register_regex(bson)?;
    register_symbol(bson)?;
    register_code(bson)?;
    register_dbref(bson)?;
    let ctx = bson.ctx();
    let function = Function::new(ctx.clone(), iso_date)?.with_name("ISODate")?.with_length(1)?.with_constructor(true);
    let prototype = Object::new(ctx.clone())?;
    prototype.prop("constructor", rquickjs::object::Property::from(function.clone()).writable().configurable())?;
    function.prop("prototype", rquickjs::object::Property::from(prototype).writable())?;
    msh(ctx).set("ISODate", function)
}
