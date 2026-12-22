//! BSON binary data, UUIDs, and vector subtypes.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use mongodb::bson::{spec::BinarySubtype, Binary, Uuid};
use rquickjs::{
    function::{Rest, This},
    object::Accessor,
    Coerced, Constructor, Ctx, Error, Exception, Function, Object, Result, TypedArray, Value,
};

use super::{
    argument, bson_error, call, class, constructor, describe, js_string, method, nullish, option, show, static_method,
    tagged, typeof_name,
};
use crate::{engine::msh, shell_core};

mod vector;
use vector::{pack_bits, unpack_bits, vector_array, vector_from_array, FLOAT32, INT8, PACKED};

const VECTOR: i32 = 9;
const UUID_SUBTYPE: i32 = 4;

fn as_view<'js>(ctx: &Ctx<'js>, input: &Object<'js>) -> Result<TypedArray<'js, u8>> {
    let ctor = constructor(ctx, "Buffer")?;
    let buffer: Value = input.get("buffer")?;
    let offset: Value = input.get("byteOffset")?;
    let length: Value = input.get("byteLength")?;
    // Uint8Array would turn a missing buffer and length into an empty view.
    if length.is_undefined() {
        let error: Object = ctx.globals().get::<_, Constructor>("RangeError")?.construct((
            "The value of \"size\" is out of range. It must be >= 0 && <= 9007199254740991. Received NaN",
        ))?;
        error.set("code", "ERR_OUT_OF_RANGE")?;
        return Err(ctx.throw(error.into_value()));
    }
    ctor.construct((buffer, offset, length))
}

fn to_buffer<'js>(ctx: &Ctx<'js>, input: Value<'js>) -> Result<TypedArray<'js, u8>> {
    if let Some(object) = input.as_object() {
        let ctor = constructor(ctx, "Buffer")?;
        if object.is_instance_of(ctor.clone()) {
            return input.get();
        }
        let buffers: Object = ctx.globals().get("ArrayBuffer")?;
        if object.is_instance_of(buffers.clone()) {
            return ctor.construct((input,));
        }
        if call::<bool>(&buffers, "isView", (input.clone(),))? {
            return as_view(ctx, object);
        }
        if input.is_array() {
            return call(&ctor, "from", (input,));
        }
    }
    let message = if input.is_string() {
        "Binary can only be constructed from Uint8Array or number[]"
    } else {
        "Cannot create Buffer from the passed potentialBuffer."
    };
    Err(bson_error(ctx, message))
}

fn binary<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let input = argument(&ctx, &args, 0);
    let subtype = argument(&ctx, &args, 1);
    let ctor = constructor(&ctx, "Binary")?;
    let empty = nullish(&input);
    let data: TypedArray<u8> = if empty {
        constructor(&ctx, "Buffer")?.construct((ctor.get::<_, Value>("BUFFER_SIZE")?,))?
    } else {
        to_buffer(&ctx, input)?
    };
    let position = if empty { 0 } else { data.len() };
    let binary = tagged(&ctx, "buffer", data)?;
    let subtype = if nullish(&subtype) { ctor.get("BSON_BINARY_SUBTYPE_DEFAULT")? } else { subtype };
    binary.set("sub_type", subtype.get::<Coerced<i32>>()?.0 as u8)?;
    binary.set("position", position)?;
    Ok(binary)
}

fn buffer<'js>(binary: &Object<'js>) -> Result<Object<'js>> {
    binary.get("buffer")
}

fn content<'js>(binary: &Object<'js>) -> Result<TypedArray<'js, u8>> {
    call(&buffer(binary)?, "subarray", (0, binary.get::<_, Value>("position")?))
}

fn bytes(data: &TypedArray<'_, u8>) -> Vec<u8> {
    // Nothing within the copy invokes JavaScript or detaches the underlying buffer.
    unsafe { data.as_bytes() }.unwrap_or_default().to_vec()
}

fn subtype(binary: &Object<'_>) -> Result<Option<i32>> {
    let value: Value = binary.get("sub_type")?;
    Ok(value
        .as_number()
        .filter(|n| n.fract() == 0.0 && *n >= i32::MIN as f64 && *n <= i32::MAX as f64)
        .map(|n| n as i32))
}

fn binary_render<'js>(This(binary): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let ctx = binary.ctx();
    let opts = argument(ctx, &args, 1);
    let data = bytes(&content(&binary)?);
    match subtype(&binary)? {
        Some(VECTOR) => {
            if let Some((method, ctor)) = match data.first().copied() {
                Some(INT8) => Some(("toInt8Array", "Int8Array")),
                Some(FLOAT32) => Some(("toFloat32Array", "Float32Array")),
                Some(PACKED) => Some(("toPackedBits", "Uint8Array")),
                _ => None,
            } {
                let list: Value = call(&binary, method, ())?;
                let array: Object = ctx.globals().get("Array")?;
                let list: Value = call(&array, "from", (list,))?;
                let options = tagged(ctx, "maxArrayLength", f64::INFINITY)?;
                options.set("breakLength", f64::INFINITY)?;
                let text: String = msh(ctx).get::<_, Function>("inspect")?.call((list, options))?;
                return Ok(if method == "toPackedBits" {
                    match data.get(1).copied() {
                        Some(0) => format!("Binary.fromPackedBits(new {ctor}({text}))"),
                        Some(padding) => format!("Binary.fromPackedBits(new {ctor}({text}), {padding})"),
                        None => format!("Binary.fromPackedBits(new {ctor}({text}), undefined)"),
                    }
                } else {
                    format!("Binary.from{ctor}(new {ctor}({text}))")
                });
            }
        }
        Some(5) => return Ok(format!("MD5({})", show(ctx, hex::encode(data), &opts)?)),
        Some(UUID_SUBTYPE) if data.len() == 16 => {
            return Ok(format!("UUID({})", show(ctx, dashed(&hex::encode(data)), &opts)?));
        }
        _ => {}
    }
    let base64 = show(ctx, STANDARD.encode(data), &opts)?;
    let kind = show(ctx, binary.get::<_, Value>("sub_type")?, &opts)?;
    Ok(format!("Binary.createFromBase64({base64}, {kind})"))
}

fn grow<'js>(binary: &Object<'js>, amount: usize) -> Result<Object<'js>> {
    let ctx = binary.ctx();
    let grown: Object = constructor(ctx, "Buffer")?.construct((amount,))?;
    call::<Value>(&grown, "set", (buffer(binary)?, 0))?;
    binary.set("buffer", grown.clone())?;
    Ok(grown)
}

fn put<'js>(This(binary): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let ctx = binary.ctx();
    let mut value = argument(ctx, &args, 0);
    if let Some(text) = value.as_string() {
        let units = shell_core::code_units(text.clone())?;
        if units.len() != 1 {
            return Err(bson_error(ctx, "only accepts single character String"));
        }
        value = Value::new_int(ctx.clone(), i32::from(units[0]));
    } else if !value.is_number() {
        let object: Object = ctx.globals().get::<_, Function>("Object")?.call((value,))?;
        if object.get::<_, Value>("length")?.as_number() != Some(1.0) {
            return Err(bson_error(ctx, "only accepts single character Uint8Array or Array"));
        }
        value = object.get(0)?;
    }
    let number = value.get::<Coerced<f64>>()?.0;
    if number < 0.0 || number > 255.0 {
        return Err(bson_error(ctx, "only accepts number in a valid unsigned byte range 0-255"));
    }
    let mut buffer = buffer(&binary)?;
    let position = binary.get::<_, Coerced<f64>>("position")?.0;
    if buffer.get::<_, Coerced<f64>>("byteLength")?.0 <= position {
        let size: usize = constructor(ctx, "Binary")?.get("BUFFER_SIZE")?;
        let length: usize = buffer.get("length")?;
        buffer = grow(&binary, size.saturating_add(length))?;
    }
    binary.set("position", position + 1.0)?;
    buffer.set(rquickjs::Atom::from_f64(ctx.clone(), position)?, value)
}

fn write<'js>(This(binary): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let ctx = binary.ctx();
    let sequence = argument(ctx, &args, 0);
    let position = binary.get::<_, Coerced<f64>>("position")?.0;
    let offset = argument(ctx, &args, 1).as_number().unwrap_or(position);
    if sequence.is_string() {
        return Err(bson_error(ctx, "input cannot be string"));
    }
    if nullish(&sequence) {
        let name = if sequence.is_null() { "null" } else { "undefined" };
        return Err(Exception::throw_type(ctx, &format!("Cannot read properties of {name} (reading 'length')")));
    }
    let input: Object = ctx.globals().get::<_, Function>("Object")?.call((sequence,))?;
    let input_length = input.get::<_, Coerced<f64>>("length")?.0;
    let buffer = buffer(&binary)?;
    let length: usize = buffer.get("byteLength")?;
    let end = offset + input_length;
    let target =
        if (length as f64) < end { grow(&binary, length.saturating_add(input_length as usize))? } else { buffer };
    let buffers: Object = ctx.globals().get("ArrayBuffer")?;
    if call::<bool>(&buffers, "isView", (input.clone(),))? {
        let data = as_view(ctx, &input)?;
        call::<Value>(&target, "set", (data, offset))?;
        if end > position {
            binary.set("position", end)?;
        }
    }
    Ok(())
}

fn read<'js>(This(binary): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = binary.ctx();
    let start = argument(ctx, &args, 0);
    let length = argument(ctx, &args, 1).get::<Coerced<f64>>()?.0;
    let position = binary.get::<_, Coerced<f64>>("position")?.0;
    let length = if length > 0.0 { length } else { position };
    let end = start.get::<Coerced<f64>>()?.0 + length;
    call(&buffer(&binary)?, "subarray", (start, if end > position { position } else { end }))
}

fn value<'js>(This(binary): This<Object<'js>>) -> Result<Value<'js>> {
    let buffer = buffer(&binary)?;
    let length: Value = buffer.get("length")?;
    let position: Value = binary.get("position")?;
    if length.as_number() == position.as_number() {
        Ok(buffer.into_value())
    } else {
        call(&buffer, "subarray", (0, position))
    }
}

fn binary_string<'js>(This(binary): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let data = bytes(&content(&binary)?);
    let encoding = argument(binary.ctx(), &args, 0);
    let encoding = encoding.as_string().map(|value| value.to_string()).transpose()?;
    Ok(match encoding.as_deref() {
        Some("hex") => hex::encode(data),
        Some("base64") => STANDARD.encode(data),
        _ => String::from_utf8_lossy(&data).into_owned(),
    })
}

fn binary_json(This(binary): This<Object<'_>>) -> Result<String> {
    Ok(STANDARD.encode(bytes(&content(&binary)?)))
}

fn binary_to_uuid(This(binary): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = binary.ctx();
    if subtype(&binary)? != Some(UUID_SUBTYPE) {
        let subtype: Value = binary.get("sub_type")?;
        let kind = typeof_name(&subtype);
        let subtype = js_string(ctx, subtype)?;
        return Err(bson_error(ctx, format!("Binary sub_type \"{subtype}\" ({kind}) is not supported for converting to UUID. Only 0x04 is currently supported.")));
    }
    constructor(ctx, "UUID")?.construct((content(&binary)?,))
}

fn binary_ejson<'js>(This(binary): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = binary.ctx();
    let opts = argument(ctx, &args, 0);
    let base64 = STANDARD.encode(bytes(&binary.get("buffer")?));
    let number: Function = ctx.globals().get("Number")?;
    let value: f64 = number.call((binary.get::<_, Value>("sub_type")?,))?;
    let proto: Object = number.get("prototype")?;
    let mut subtype: String = proto.get::<_, Function>("toString")?.call((This(value), 16))?;
    if subtype.len() < 2 {
        subtype.insert(0, '0');
    }
    if option(&opts, "legacy")? {
        let out = tagged(ctx, "$binary", base64)?;
        out.set("$type", subtype)?;
        Ok(out)
    } else {
        let data = tagged(ctx, "base64", base64)?;
        data.set("subType", subtype)?;
        tagged(ctx, "$binary", data)
    }
}

fn decode<'js>(ctx: &Ctx<'js>, input: Value<'js>, base64: bool) -> Result<TypedArray<'js, u8>> {
    if let Some(text) = input.as_string() {
        let bytes = if base64 { shell_core::from_base64(text.clone())? } else { shell_core::from_hex(text.clone())? };
        return TypedArray::new(ctx.clone(), bytes);
    }
    let buffer = constructor(ctx, "Buffer")?;
    if let Some(object) = input.as_object() {
        let arrays: Object = ctx.globals().get("ArrayBuffer")?;
        if object.is_instance_of(arrays.clone()) {
            return buffer.construct((input,));
        }
        let length: Value = object.get("length")?;
        if !length.is_undefined() || call::<bool>(&arrays, "isView", (input.clone(),))? {
            return if length.is_number() { call(&buffer, "from", (input,)) } else { buffer.construct((0,)) };
        }
        let kind: Value = object.get("type")?;
        if kind.as_string().is_some_and(|kind| kind.to_string().is_ok_and(|kind| kind == "Buffer")) {
            let data: Value = object.get("data")?;
            if data.is_array() {
                return call(&buffer, "from", (data,));
            }
        }
    }
    let received = if nullish(&input) {
        js_string(ctx, input)?
    } else if let Some(object) = input.as_object().filter(|_| !input.is_function()) {
        let name = object
            .get::<_, Option<Object>>("constructor")?
            .map(|constructor| constructor.get::<_, Option<String>>("name"))
            .transpose()?
            .flatten()
            .unwrap_or_else(|| "Object".to_owned());
        format!("an instance of {name}")
    } else {
        format!("type {} ({})", typeof_name(&input), js_string(ctx, input)?)
    };
    let error = ctx.globals().get::<_, Constructor>("TypeError")?.construct::<_, Object>((format!(
        "The first argument must be of type string or an instance of Buffer, ArrayBuffer, or Array or an Array-like Object. Received {received}"
    ),))?;
    error.set("code", "ERR_INVALID_ARG_TYPE")?;
    Err(ctx.throw(error.into_value()))
}

pub fn decoded_binary<'js>(ctx: &Ctx<'js>, input: Value<'js>, kind: Value<'js>, base64: bool) -> Result<Object<'js>> {
    constructor(ctx, "Binary")?.construct((decode(ctx, input, base64)?, kind))
}

pub fn register_binary<'js>(bson: &Object<'js>) -> Result<Object<'js>> {
    let ctx = bson.ctx();
    let proto = Object::new(ctx.clone())?;
    let ctor = class(bson, "Binary", 2, proto.clone(), binary)?;
    describe(&proto, "Binary", binary_render)?;
    for (name, value) in [
        ("BSON_BINARY_SUBTYPE_DEFAULT", 0),
        ("BUFFER_SIZE", 256),
        ("SUBTYPE_DEFAULT", 0),
        ("SUBTYPE_FUNCTION", 1),
        ("SUBTYPE_BYTE_ARRAY", 2),
        ("SUBTYPE_UUID_OLD", 3),
        ("SUBTYPE_UUID", UUID_SUBTYPE),
        ("SUBTYPE_MD5", 5),
        ("SUBTYPE_ENCRYPTED", 6),
        ("SUBTYPE_COLUMN", 7),
        ("SUBTYPE_SENSITIVE", 8),
        ("SUBTYPE_VECTOR", VECTOR),
        ("SUBTYPE_USER_DEFINED", 128),
    ] {
        ctor.set(name, value)?;
    }
    let vector_type = tagged(ctx, "Int8", INT8)?;
    vector_type.set("Float32", FLOAT32)?;
    vector_type.set("PackedBit", PACKED)?;
    call::<Value>(&ctx.globals().get("Object")?, "freeze", (vector_type.clone(),))?;
    ctor.set("VECTOR_TYPE", vector_type)?;
    method(&proto, "put", 1, put)?;
    method(&proto, "write", 2, write)?;
    method(&proto, "read", 2, read)?;
    method(&proto, "value", 0, value)?;
    method(&proto, "length", 0, |This(binary): This<Object<'js>>| binary.get::<_, Value>("position"))?;
    method(&proto, "toJSON", 0, binary_json)?;
    method(&proto, "toString", 1, binary_string)?;
    method(&proto, "toUUID", 0, binary_to_uuid)?;
    method(&proto, "toExtendedJSON", 1, binary_ejson)?;
    for (name, kind) in [("toInt8Array", INT8), ("toFloat32Array", FLOAT32), ("toPackedBits", PACKED)] {
        method(&proto, name, 0, move |This(binary)| vector_array(binary, kind))?;
    }
    method(&proto, "toBits", 0, unpack_bits)?;
    for (name, base64) in [("createFromHexString", false), ("createFromBase64", true)] {
        static_method(&ctor, name, 2, move |ctx: Ctx<'js>, Rest(args)| {
            decoded_binary(&ctx, argument(&ctx, &args, 0), argument(&ctx, &args, 1), base64)
        })?;
    }
    for (name, kind) in [("fromInt8Array", INT8), ("fromFloat32Array", FLOAT32), ("fromPackedBits", PACKED)] {
        static_method(&ctor, name, 1, move |ctx, args| vector_from_array(ctx, args, kind))?;
    }
    static_method(&ctor, "fromBits", 1, pack_bits)?;
    Ok(ctor)
}

fn dashed(hex: &str) -> String {
    let part = |start, end| hex.get(start..hex.len().min(end)).unwrap_or_default();
    format!("{}-{}-{}-{}-{}", part(0, 8), part(8, 12), part(12, 16), part(16, 20), part(20, 32))
}

pub(crate) fn valid_uuid(text: &str) -> bool {
    if text.len() == 32 {
        return text.bytes().all(|byte| byte.is_ascii_hexdigit());
    }
    text.len() == 36
        && text.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

pub fn uuid_bytes(ctx: Ctx<'_>) -> Result<TypedArray<'_, u8>> {
    TypedArray::new_copy(ctx, Uuid::new().bytes())
}

fn uuid<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let input = argument(&ctx, &args, 0);
    let data = if nullish(&input) {
        Some(uuid_bytes(ctx.clone())?)
    } else if let Some(input) = input.as_string() {
        let text = input.to_string()?;
        if valid_uuid(&text) {
            let bytes = hex::decode(text.replace('-', "")).expect("validated UUID hex");
            Some(TypedArray::new(ctx.clone(), bytes)?)
        } else {
            None
        }
    } else if let Some(input) = input.as_object() {
        if input.is_instance_of(constructor(&ctx, "UUID")?) {
            let buffer: TypedArray<u8> = input.get("buffer")?;
            Some(TypedArray::new(ctx.clone(), bytes(&buffer))?)
        } else if let Some(buffer) = input.as_typed_array::<u8>().filter(|input| input.len() == 16) {
            Some(TypedArray::new(ctx.clone(), bytes(buffer))?)
        } else {
            None
        }
    } else {
        None
    };
    let data = data.ok_or_else(|| bson_error(&ctx, "Argument passed in UUID constructor must be a UUID, a 16 byte Buffer or a 32/36 character hex string (dashes excluded/included, format: xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx)."))?;
    let value = tagged(&ctx, "buffer", data)?;
    value.set("sub_type", UUID_SUBTYPE)?;
    value.set("position", 16)?;
    Ok(value)
}

fn uuid_hex<'js>(This(uuid): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let option = argument(uuid.ctx(), &args, 0);
    let buffer: TypedArray<u8> = uuid.get("buffer")?;
    let hex = hex::encode(bytes(&buffer));
    Ok(if option.is_undefined() || option.get::<Coerced<bool>>()?.0 { dashed(&hex) } else { hex })
}

fn uuid_string<'js>(This(uuid): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let encoding = argument(uuid.ctx(), &args, 0);
    let encoding = encoding.as_string().map(|value| value.to_string()).transpose()?;
    let buffer: TypedArray<u8> = uuid.get("buffer")?;
    match encoding.as_deref() {
        Some("hex") => Ok(hex::encode(bytes(&buffer))),
        Some("base64") => Ok(STANDARD.encode(bytes(&buffer))),
        _ => call(&uuid, "toHexString", ()),
    }
}

fn uuid_equals<'js>(This(uuid): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<bool> {
    let ctx = uuid.ctx();
    let other = argument(ctx, &args, 0);
    if !other.get::<Coerced<bool>>()?.0 {
        return Ok(false);
    }
    let ctor = constructor(ctx, "UUID")?;
    let other = if other.as_object().is_some_and(|object| object.is_instance_of(ctor.clone())) {
        other.get()?
    } else {
        match ctor.construct::<_, Object>((other,)) {
            Ok(other) => other,
            Err(Error::Exception) => {
                let _ = ctx.catch();
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
    };
    let left: TypedArray<u8> = uuid.get("buffer")?;
    let right: TypedArray<u8> = other.get("buffer")?;
    Ok(bytes(&left) == bytes(&right))
}

fn uuid_is_valid<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<bool> {
    let input = argument(&ctx, &args, 0);
    if let Some(text) = input.as_string() {
        return Ok(valid_uuid(&text.to_string()?));
    }
    let Some(input) = input.as_object() else { return Ok(false) };
    if let Some(buffer) = input.as_typed_array::<u8>() {
        return Ok(buffer.len() == 16);
    }
    let tag = input.get::<_, Value>("_bsontype")?;
    if tag.as_string().is_some_and(|tag| tag.to_string().is_ok_and(|tag| tag == "Binary"))
        && subtype(input)? == Some(UUID_SUBTYPE)
    {
        return Ok(input.get::<_, Object>("buffer")?.get::<_, u32>("byteLength")? == 16);
    }
    Ok(false)
}

pub fn register_uuid<'js>(bson: &Object<'js>, binary: &Object<'js>) -> Result<()> {
    let proto = Object::new_proto(bson.ctx().clone(), Some(&binary.get("prototype")?))?;
    let ctor = class(bson, "UUID", 1, proto.clone(), uuid)?;
    proto.prop(
        "id",
        Accessor::from(|This(uuid): This<Object<'js>>| uuid.get::<_, Value>("buffer"))
            .set(|This(uuid): This<Object<'js>>, value: Value<'js>| uuid.set("buffer", value))
            .configurable(),
    )?;
    method(&proto, "toHexString", 0, uuid_hex)?;
    method(&proto, "toString", 1, uuid_string)?;
    method(&proto, "toJSON", 0, |This(uuid): This<Object<'js>>| call::<Value>(&uuid, "toHexString", ()))?;
    method(&proto, "equals", 1, uuid_equals)?;
    method(&proto, "toBinary", 0, |This(uuid): This<Object<'js>>| {
        constructor(uuid.ctx(), "Binary")?.construct::<_, Object>((uuid.get::<_, Value>("buffer")?, UUID_SUBTYPE))
    })?;
    static_method(&ctor, "generate", 0, uuid_bytes)?;
    static_method(&ctor, "isValid", 1, uuid_is_valid)?;
    static_method(&ctor, "createFromHexString", 1, |ctx: Ctx<'js>, Rest(args)| {
        let text = js_string(&ctx, argument(&ctx, &args, 0))?.replace('-', "");
        let text = rquickjs::String::from_str(ctx.clone(), &text)?;
        constructor(&ctx, "UUID")?.construct::<_, Object>((TypedArray::new(ctx.clone(), shell_core::from_hex(text)?)?,))
    })?;
    static_method(&ctor, "createFromBase64", 1, |ctx: Ctx<'js>, Rest(args)| {
        constructor(&ctx, "UUID")?.construct::<_, Object>((decode(&ctx, argument(&ctx, &args, 0), true)?,))
    })?;
    Ok(())
}
pub(crate) fn from_bson<'js>(ctx: &Ctx<'js>, value: &Binary) -> Result<Value<'js>> {
    from_bytes(ctx, value.subtype, &value.bytes)
}

pub(crate) fn from_bytes<'js>(ctx: &Ctx<'js>, subtype: BinarySubtype, bytes: &[u8]) -> Result<Value<'js>> {
    let length = bytes.len();
    let bytes = TypedArray::<u8>::new_copy(ctx.clone(), bytes)?;
    if subtype == BinarySubtype::Uuid && length == 16 {
        constructor(ctx, "UUID")?.construct((bytes,))
    } else {
        constructor(ctx, "Binary")?.construct((bytes, u8::from(subtype)))
    }
}

pub(crate) fn to_bson(value: &Object<'_>) -> Result<Binary> {
    let buffer: Object = value.get("buffer")?;
    let subtype: i32 = value.get("sub_type")?;
    let position: Value = value.get("position")?;
    let mut bytes = uint8_bytes(&buffer).unwrap_or_default();
    if let Some(position) = position.as_number() {
        bytes.truncate(position.max(0.0) as usize);
    }
    Ok(Binary { subtype: BinarySubtype::from(subtype as u8), bytes })
}

fn read_uint8_bytes<T>(value: &Object<'_>, read: impl FnOnce(&[u8]) -> T) -> Option<T> {
    let array = value.as_typed_array::<u8>()?;
    // The view stays alive, and the length/copy operation cannot run JavaScript
    // while the buffer is borrowed.
    Some(read(unsafe { array.as_bytes() }.unwrap_or_default()))
}

pub(crate) fn uint8_len(value: &Object<'_>) -> Option<usize> {
    read_uint8_bytes(value, <[u8]>::len)
}

pub(crate) fn uint8_bytes(value: &Object<'_>) -> Option<Vec<u8>> {
    read_uint8_bytes(value, <[u8]>::to_vec)
}
