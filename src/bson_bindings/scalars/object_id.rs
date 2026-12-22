use base64::{engine::general_purpose::STANDARD, Engine as _};
use mongodb::bson::oid::ObjectId;
use rquickjs::{
    function::{Opt, Rest, This},
    object::Accessor,
    Atom, Coerced, Constructor, Ctx, Error, Exception, Function, IntoJs, Object, Result, TypedArray, Value,
};

use super::super::{
    argument, binary, bson_error, call, class, constructor, describe, js_string, method, nullish, show, static_method,
    tagged,
};
use crate::{
    bson_bindings::BsonState,
    errors::{validate_argument, ArgumentType as Arg},
    js::{js_state, state, Builtin},
    shell_core,
};

const OBJECT_ID_BYTES: usize = 12;

fn object_id<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let input = argument(&ctx, &args, 0);
    validate_argument(&input, &[Arg::Undefined, Arg::String, Arg::Number, Arg::Object], 0, "ObjectId")?;
    let views: Object = Builtin::ArrayBuffer.get(&ctx)?;
    let mut id = input.clone();
    if let Some(obj) = input.as_object().filter(|_| !input.is_function()) {
        if obj.contains_key("id")? {
            id = obj.get("id")?;
            if !id.is_string() && !call::<bool>(&views, "isView", (id.clone(),))? {
                return Err(bson_error(&ctx, "Argument passed in must have an id that is of type string or Buffer"));
            }
            if obj.get::<_, Value>("toHexString")?.is_function() {
                let hex: Value = call(obj, "toHexString", ())?;
                let bytes = shell_core::from_hex(shell_core::js_string(&ctx, Some(hex))?)?;
                id = TypedArray::new(ctx.clone(), bytes)?.into_value();
            }
        }
    }

    let buffer = if nullish(&id) || id.is_number() {
        let mut bytes = ObjectId::new().bytes();
        let number = match id.as_number() {
            Some(number) => number,
            None => {
                let date = Builtin::Date.get(&ctx)?;
                call::<Coerced<f64>>(&date, "now", ())?.0 / 1000.0
            }
        };
        let seconds = Value::new_float(ctx.clone(), number.floor()).get::<Coerced<i32>>()?.0 as u32;
        bytes[..4].copy_from_slice(&seconds.to_be_bytes());
        TypedArray::new_copy(ctx.clone(), bytes)?
    } else if let Some(text) = id.as_string() {
        let id = ObjectId::parse_str(text.to_string()?).map_err(|_| {
            bson_error(&ctx, "input must be a 24 character hex string, 12 byte Uint8Array, or an integer")
        })?;
        TypedArray::new_copy(ctx.clone(), id.bytes())?
    } else if let Some(view) = id.as_object().filter(|view| view.get::<_, u32>("byteLength").ok() == Some(12)) {
        if !call::<bool>(&views, "isView", (view.clone(),))? {
            return Err(bson_error(&ctx, "Argument passed in does not match the accepted types"));
        }
        call(&Builtin::Uint8Array.get(&ctx)?, "from", (binary::as_view(&ctx, view)?,))?
    } else {
        return Err(bson_error(&ctx, "Argument passed in does not match the accepted types"));
    };
    let object = tagged(&ctx, "buffer", buffer)?;
    if id.is_string() && oid_cache_enabled(&ctx)?.get::<Coerced<bool>>()?.0 {
        HexCache::remember(&object, id)?;
    }
    Ok(object)
}

fn oid_cache_enabled<'js>(ctx: &Ctx<'js>) -> Result<Value<'js>> {
    constructor(ctx, "ObjectId")?.get("cacheHexString")
}

fn oid_buffer_hex(oid: &Object<'_>) -> Result<String> {
    let buffer: TypedArray<u8> = buffer(oid)?;
    Ok(hex::encode(unsafe { buffer.as_bytes() }.unwrap_or_default()))
}

fn oid_hex(This(oid): This<Object<'_>>) -> Result<String> {
    let ctx = oid.ctx();
    if !oid_cache_enabled(ctx)?.get::<Coerced<bool>>()?.0 {
        return oid_buffer_hex(&oid);
    }
    let cache = HexCache::texts(ctx);
    if let Some(hex) = call::<Option<String>>(&cache, "get", (oid.clone(),))? {
        return Ok(hex);
    }
    let hex = oid_buffer_hex(&oid)?;
    HexCache::remember(&oid, hex.as_str())?;
    Ok(hex)
}

fn oid_serialize<'js>(
    This(oid): This<Object<'js>>,
    destination: Object<'js>,
    Rest(args): Rest<Value<'js>>,
) -> Result<i32> {
    let ctx = oid.ctx();
    let keys = byte_keys(argument(ctx, &args, 0))?;
    let buffer: Object = buffer(&oid)?;
    for (index, key) in keys.enumerate() {
        destination.set(key?, buffer.get::<_, Value>(index as u32)?)?;
    }
    Ok(OBJECT_ID_BYTES as i32)
}

/// The hexadecimal text of identifiers whose class has `cacheHexString` set.
pub(crate) struct HexCache<'js> {
    texts: Object<'js>,
    /// JavaScript addition, which decides what an unusual offset means.
    add: Function<'js>,
}

js_state!(HexCache);

impl<'js> HexCache<'js> {
    pub(in crate::bson_bindings) fn new(ctx: &Ctx<'js>) -> Result<Self> {
        Ok(Self {
            texts: Builtin::WeakMap.get::<Constructor>(ctx)?.construct(())?,
            add: ctx.eval("(offset, index) => offset + index")?,
        })
    }

    fn texts(ctx: &Ctx<'js>) -> Object<'js> {
        state::<BsonState>(ctx).object_ids.texts.clone()
    }

    fn remember(oid: &Object<'js>, hex: impl IntoJs<'js>) -> Result<()> {
        call::<Value>(&Self::texts(oid.ctx()), "set", (oid.clone(), hex)).map(drop)
    }
}

fn byte_keys<'js>(offset: Value<'js>) -> Result<impl Iterator<Item = Result<Atom<'js>>>> {
    let ctx = offset.ctx().clone();
    let add = state::<BsonState>(&ctx).object_ids.add.clone();
    // The first access uses the offset itself. Subsequent accesses apply JS addition.
    Ok((0..OBJECT_ID_BYTES).map(move |index| {
        let position = if index == 0 { offset.clone() } else { add.call((offset.clone(), index))? };
        Atom::from_value(ctx.clone(), &position)
    }))
}

fn oid_set_from_hex<'js>(This(oid): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let ctx = oid.ctx();
    let input = argument(ctx, &args, 0);
    let Some(text) = input.as_string() else {
        return Err(if nullish(&input) {
            crate::errors::nullish_property(&input, "charCodeAt")
        } else {
            Exception::throw_type(ctx, "e.charCodeAt is not a function")
        });
    };
    let units = crate::shell_core::code_units(text.clone())?;
    let mut bytes = [0u8; OBJECT_ID_BYTES];
    for (index, unit) in units.into_iter().take(2 * OBJECT_ID_BYTES).enumerate() {
        let nibble = char::from_u32(u32::from(unit)).and_then(|ch| ch.to_digit(16)).unwrap_or_default() as u8;
        bytes[index / 2] |= nibble << if index % 2 == 0 { 4 } else { 0 };
    }
    oid_replace_bytes(&oid, bytes)
}

fn oid_set_from_bytes<'js>(This(oid): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let ctx = oid.ctx();
    let input = argument(ctx, &args, 0);
    let offset = argument(ctx, &args, 1);
    let offset = if offset.is_undefined() { Value::new_int(ctx.clone(), 0) } else { offset };
    if nullish(&input) {
        let position = offset.get::<Coerced<String>>()?.0;
        return Err(crate::errors::nullish_property(&input, &position));
    }
    let keys = byte_keys(offset)?;
    let input: Object = Builtin::Object.get::<Function>(ctx)?.call((input,))?;
    let mut bytes = [0u8; OBJECT_ID_BYTES];
    for (byte, key) in bytes.iter_mut().zip(keys) {
        *byte = input.get::<_, Coerced<i32>>(key?)?.0 as u8;
    }
    oid_replace_bytes(&oid, bytes)
}

fn oid_replace_bytes(oid: &Object<'_>, bytes: [u8; OBJECT_ID_BYTES]) -> Result<()> {
    let ctx = oid.ctx();
    oid.set("buffer", TypedArray::new_copy(ctx.clone(), bytes)?)?;
    if oid_cache_enabled(ctx)?.get::<Coerced<bool>>()?.0 {
        HexCache::remember(oid, hex::encode(bytes))?;
    }
    Ok(())
}

fn oid_string<'js>(This(oid): This<Object<'js>>, Opt(encoding): Opt<Value<'js>>) -> Result<String> {
    if encoding.and_then(|value| value.as_string().and_then(|value| value.to_string().ok())).as_deref()
        == Some("base64")
    {
        let buffer: TypedArray<u8> = buffer(&oid)?;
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
    let buffer: TypedArray<u8> = buffer(&oid)?;
    let data = unsafe { buffer.as_bytes() }.unwrap_or_default();
    let mut bytes = [0; 4];
    let len = data.len().min(4);
    bytes[..len].copy_from_slice(&data[..len]);
    let ms = f64::from(u32::from_be_bytes(bytes)) * 1000.0;
    Builtin::Date.get::<Constructor>(oid.ctx())?.construct((ms,))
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

pub(super) fn register<'js>(bson: &Object<'js>) -> Result<()> {
    let ctx = bson.ctx();
    let proto = Object::new(ctx.clone())?;
    let ctor = class(bson, "ObjectId", 1, proto.clone(), object_id)?;
    describe(&proto, "ObjectId", |This(oid): This<Object<'js>>, Rest(args)| {
        let hex: String = call(&oid, "toHexString", ())?;
        Ok::<_, Error>(format!("ObjectId({})", show(oid.ctx(), hex, &argument(oid.ctx(), &args, 1))?))
    })?;
    proto.prop(
        "id",
        Accessor::from(|This(oid): This<Object<'js>>| buffer::<Value>(&oid))
            .set(|This(oid): This<Object<'js>>, value: Value<'js>| -> Result<()> {
                oid.set("buffer", value)?;
                if oid_cache_enabled(oid.ctx())?.get::<Coerced<bool>>()?.0 {
                    HexCache::remember(&oid, oid_buffer_hex(&oid)?)?;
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
        call(&HexCache::texts(oid.ctx()), "has", (oid,))
    })?;
    method(&proto, "serializeInto", 2, oid_serialize)?;
    method(&proto, "setFromBytes", 1, oid_set_from_bytes)?;
    method(&proto, "setFromHex", 1, oid_set_from_hex)?;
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
        let bytes = shell_core::from_base64(shell_core::js_string(&ctx, Some(input))?)?;
        let data = TypedArray::new(ctx.clone(), bytes)?;
        constructor(&ctx, "ObjectId")?.construct::<_, Object>((data,))
    })?;
    static_method(&ctor, "generate", 1, |ctx: Ctx<'js>, Rest(args)| {
        let oid: Object = constructor(&ctx, "ObjectId")?.construct((argument(&ctx, &args, 0),))?;
        buffer::<Value>(&oid)
    })?;
    static_method(&ctor, "isValid", 1, |ctx: Ctx<'js>, Rest(args)| {
        let id = argument(&ctx, &args, 0);
        if nullish(&id) || id.is_number() {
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

pub(crate) fn to_bson(value: &Object<'_>) -> Result<ObjectId> {
    let buffer: Object = buffer(value)?;
    let bytes = buffer
        .as_typed_array::<u8>()
        .and_then(|buffer| unsafe { buffer.as_bytes() }.and_then(|bytes| <[u8; 12]>::try_from(bytes).ok()))
        .ok_or_else(|| bson_error(value.ctx(), "invalid ObjectId"))?;
    Ok(ObjectId::from_bytes(bytes))
}

fn buffer<'js, T: rquickjs::FromJs<'js>>(value: &Object<'js>) -> Result<T> {
    value.get("buffer")
}
