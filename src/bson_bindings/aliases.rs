//! Shell-specific BSON constructor names and argument conventions.

use rquickjs::{
    function::{IntoJsFunc, Rest},
    object::Property,
    Coerced, Ctx, Function, Object, Result, TypedArray, Value,
};

use super::{argument, assert_arg, binary, call, constructor, js_string, nullish, tagged};
use crate::{engine::msh, native, shell_core};

fn number_long<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0);
    let value = if nullish(&value) { rquickjs::String::from_str(ctx.clone(), "0")?.into_value() } else { value };
    assert_arg(&ctx, &value, &["string", "number", "bson:Long", "bson:Int32"], 0, "NumberLong")?;
    let ctor = constructor(&ctx, "Long")?;
    let ctor = ctor.as_inner().as_inner();
    if value.is_number() {
        number_warning("NumberLong");
        return call(ctor, "fromNumber", (value,));
    }
    let value = match value.as_object() {
        Some(object) => call(object, "toString", ())?,
        None => value,
    };
    call(ctor, "fromString", (value,))
}

fn number_warning(name: &str) {
    native::write_text(
        &format!("Warning: {name}: specifying a number as argument is deprecated and may lead to loss of precision, pass a string instead\n"),
        false,
    );
}

fn number_int<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0);
    let value = if nullish(&value) { rquickjs::String::from_str(ctx.clone(), "0")?.into_value() } else { value };
    assert_arg(&ctx, &value, &["string", "number", "bson:Long", "bson:Int32"], 0, "NumberInt")?;
    let input = value.get::<Coerced<String>>()?.0;
    let number: Value = ctx.globals().get::<_, Function>("parseInt")?.call((input, 10))?;
    constructor(&ctx, "Int32")?.construct((number,))
}

fn number_decimal<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0);
    let value = if value.is_undefined() { rquickjs::String::from_str(ctx.clone(), "0")?.into_value() } else { value };
    assert_arg(&ctx, &value, &["string", "number", "bson:Long", "bson:Int32", "bson:Decimal128"], 0, "NumberDecimal")?;
    let ctor = constructor(&ctx, "Decimal128")?;
    let ctor = ctor.as_inner().as_inner();
    let text: Value = if value.is_number() {
        number_warning("NumberDecimal");
        ctx.globals().get::<_, Function>("String")?.call((value,))?
    } else if let Some(object) = value.as_object() {
        call(object, "toString", ())?
    } else {
        value
    };
    call(ctor, "fromString", (text,))
}

fn timestamp<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let t = argument(&ctx, &args, 0);
    let i = argument(&ctx, &args, 1);
    assert_arg(&ctx, &t, &["number", "object", "undefined"], 0, "Timestamp")?;
    assert_arg(&ctx, &i, &["number", "undefined"], 1, "Timestamp")?;
    let ctor = constructor(&ctx, "Timestamp")?;
    if let Some(object) = t.as_object() {
        if object.contains_key("t")? && object.contains_key("i")? {
            let parts = tagged(&ctx, "t", object.get::<_, Value>("t")?)?;
            parts.set("i", object.get::<_, Value>("i")?)?;
            return ctor.construct((parts,));
        }
        return ctor.construct((t,));
    }
    let zero = Value::new_int(ctx.clone(), 0);
    let parts = tagged(&ctx, "t", if nullish(&t) { zero.clone() } else { t })?;
    parts.set("i", if nullish(&i) { zero } else { i })?;
    ctor.construct((parts,))
}

fn uuid<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let hex = argument(&ctx, &args, 0);
    let ctor = constructor(&ctx, "Binary")?;
    if hex.is_undefined() {
        return ctor.construct((binary::uuid_bytes(ctx)?, 4));
    }
    assert_arg(&ctx, &hex, &["string"], 0, "UUID")?;
    let text = js_string(&ctx, hex)?.replace('-', "");
    let text = rquickjs::String::from_str(ctx.clone(), &text)?;
    ctor.construct((TypedArray::new(ctx.clone(), shell_core::from_hex(text)?)?, 4))
}

fn md5<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let hex = argument(&ctx, &args, 0);
    assert_arg(&ctx, &hex, &["string"], 0, "MD5")?;
    binary::decoded_binary(&ctx, hex, Value::new_int(ctx.clone(), 5), false)
}

fn bin_data<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>, base64: bool) -> Result<Object<'js>> {
    let kind = argument(&ctx, &args, 0);
    let text = argument(&ctx, &args, 1);
    let name = if base64 { "BinData" } else { "HexData" };
    assert_arg(&ctx, &kind, &["number"], 0, name)?;
    assert_arg(&ctx, &text, &["string"], 1, name)?;
    binary::decoded_binary(&ctx, text, kind, base64)
}

fn legacy_uuid<'js>(
    ctx: Ctx<'js>,
    Rest(args): Rest<Value<'js>>,
    name: &str,
    order: Option<[usize; 16]>,
) -> Result<Object<'js>> {
    let hex = argument(&ctx, &args, 0);
    let hex = if hex.is_undefined() {
        let data = binary::uuid_bytes(ctx.clone())?;
        let bytes = unsafe { data.as_bytes() }.unwrap_or_default();
        hex::encode(bytes)
    } else {
        assert_arg(&ctx, &hex, &["string"], 0, name)?;
        hex.get::<String>()?.replace(['{', '}', '-'], "")
    };
    let hex = if let Some(order) = order {
        order
            .into_iter()
            .map(|pos| hex.get(pos * 2..hex.len().min(pos * 2 + 2)).unwrap_or_default())
            .collect::<String>()
    } else {
        hex
    };
    let text = rquickjs::String::from_str(ctx.clone(), &hex)?.into_value();
    binary::decoded_binary(&ctx, text, Value::new_int(ctx.clone(), 3), false)
}

fn bsonsize<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<f64> {
    let document = argument(&ctx, &args, 0);
    assert_arg(&ctx, &document, &["object"], 0, "bsonsize")?;
    native::bson_size(&ctx, &document)
}

fn alias<'js, P, F>(ctx: &Ctx<'js>, name: &str, length: usize, class: Option<&str>, binding: F) -> Result<Function<'js>>
where
    F: IntoJsFunc<'js, P> + 'js,
{
    let function = Function::new(ctx.clone(), binding)?.with_name(name)?.with_length(length)?.with_constructor(true);
    if let Some(class) = class {
        let proto: Object = constructor(ctx, class)?.get("prototype")?;
        function.prop("prototype", Property::from(proto).writable())?;
    } else {
        let proto = Object::new(ctx.clone())?;
        proto.prop("constructor", Property::from(function.clone()).writable().configurable())?;
        function.prop("prototype", Property::from(proto).writable())?;
    }
    Ok(function)
}

pub fn register<'js>(ctx: &Ctx<'js>, types: &Object<'js>) -> Result<()> {
    let global = ctx.globals();
    for name in [
        "Long",
        "Int32",
        "Double",
        "Decimal128",
        "Binary",
        "MinKey",
        "MaxKey",
        "BSONRegExp",
        "BSONSymbol",
        "Code",
        "DBRef",
    ] {
        global.set(name, types.get::<_, Function>(name)?)?;
    }
    let oid = alias(ctx, "ObjectId", 1, Some("ObjectId"), |ctx, Rest(args)| {
        constructor(&ctx, "ObjectId")?.construct::<_, Object>((argument(&ctx, &args, 0),))
    })?;
    let source = constructor(ctx, "ObjectId")?;
    for name in ["generate", "isValid", "createFromTime", "createFromHexString", "createFromBase64"] {
        oid.set(name, source.get::<_, Value>(name)?)?;
    }
    global.set("ObjectId", oid)?;
    let time = alias(ctx, "Timestamp", 2, Some("Timestamp"), timestamp)?;
    let source = constructor(ctx, "Timestamp")?;
    for name in ["fromBits", "fromInt", "fromNumber", "fromString", "MAX_VALUE"] {
        time.set(name, source.get::<_, Value>(name)?)?;
    }
    global.set("Timestamp", time)?;
    let uuid = alias(ctx, "UUID", 1, Some("UUID"), uuid)?;
    // The shell's UUID wrapper uses Binary.prototype for instanceof checks.
    let binary_proto: Object = constructor(ctx, "Binary")?.get("prototype")?;
    uuid.prop("prototype", Property::from(binary_proto).writable())?;
    let source = constructor(ctx, "UUID")?;
    for name in ["generate", "isValid", "createFromHexString", "createFromBase64"] {
        uuid.set(name, source.get::<_, Value>(name)?)?;
    }
    global.set("UUID", uuid)?;
    global.set("NumberLong", alias(ctx, "NumberLong", 0, Some("Long"), number_long)?)?;
    global.set("NumberInt", alias(ctx, "NumberInt", 0, Some("Int32"), number_int)?)?;
    global.set("NumberDecimal", alias(ctx, "NumberDecimal", 0, Some("Decimal128"), number_decimal)?)?;
    global.set("ISODate", msh(ctx).get::<_, Function>("ISODate")?)?;
    global.set("MD5", alias(ctx, "MD5", 1, None, md5)?)?;
    global.set("HexData", alias(ctx, "HexData", 2, None, |ctx, args| bin_data(ctx, args, false))?)?;
    global.set("BinData", alias(ctx, "BinData", 2, None, |ctx, args| bin_data(ctx, args, true))?)?;
    for (name, order) in [
        ("LegacyJavaUUID", Some([7, 6, 5, 4, 3, 2, 1, 0, 15, 14, 13, 12, 11, 10, 9, 8])),
        ("LegacyCSharpUUID", Some([3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15])),
        ("LegacyPythonUUID", None),
    ] {
        global.set(name, alias(ctx, "", 1, None, move |ctx, args| legacy_uuid(ctx, args, name, order))?)?;
    }
    global.set("bsonsize", alias(ctx, "bsonsize", 1, None, bsonsize)?)?;

    let aliases = Object::new(ctx.clone())?;
    for (name, class) in [
        ("ObjectId", "ObjectId"),
        ("NumberLong", "Long"),
        ("NumberInt", "Int32"),
        ("NumberDecimal", "Decimal128"),
        ("Timestamp", "Timestamp"),
        ("UUID", "Binary"),
        ("MD5", "Binary"),
        ("HexData", "Binary"),
        ("BinData", "Binary"),
    ] {
        aliases.set(name, class)?;
    }
    msh(ctx).set("bsonAliases", aliases)
}
