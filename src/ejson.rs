//! Extended JSON conversion for the shell's JavaScript values.

use rquickjs::{
    function::{FuncArg, IntoArgs, Rest, This},
    object::Property,
    Array, Atom, Coerced, Constructor, Ctx, Exception, Function, Object, Result, Value,
};

use crate::js::{call, instance_of, nullish, stack::StackBudget, truthy};
use crate::{
    bson_bindings::{self, bson_error, Kind},
    engine::msh,
};

const INT64_LIMIT: f64 = 9_223_372_036_854_775_808.0;

fn undefined<'js>(ctx: &Ctx<'js>, value: Option<&Value<'js>>) -> Value<'js> {
    value.cloned().unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}

fn bson<'js>(ctx: &Ctx<'js>, name: &str) -> Result<Object<'js>> {
    msh(ctx).get::<_, Object>("bson")?.get(name)
}

fn construct<'js>(ctx: &Ctx<'js>, name: &str, args: impl IntoArgs<'js>) -> Result<Value<'js>> {
    bson_bindings::constructor(ctx, name)?.construct(args)
}

fn assign_options<'js>(ctx: &Ctx<'js>, input: Value<'js>, parsing: bool, use_strict: bool) -> Result<Object<'js>> {
    let opts = Object::new(ctx.clone())?;
    opts.set("relaxed", true)?;
    opts.set("legacy", false)?;
    if parsing {
        opts.set("useBigInt64", false)?;
    }
    let object: Object = ctx.globals().get("Object")?;
    let assign: Function = object.get("assign")?;
    assign.call::<_, ()>((opts.clone(), input))?;
    if use_strict {
        if let Some(strict) = opts.get::<_, Value>("strict")?.as_bool() {
            opts.set("relaxed", !strict)?;
        }
    }
    Ok(opts)
}

fn tagged<'js>(ctx: &Ctx<'js>, key: &str, value: impl rquickjs::IntoJs<'js>) -> Result<Value<'js>> {
    let out = Object::new(ctx.clone())?;
    out.set(key, value)?;
    Ok(out.into_value())
}

fn ejson_number_tag(value: f64) -> &'static str {
    if value.fract() == 0.0 && !(value == 0.0 && value.is_sign_negative()) {
        if (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value) {
            return "$numberInt";
        }
        if (-INT64_LIMIT..=INT64_LIMIT).contains(&value) {
            return "$numberLong";
        }
    }
    "$numberDouble"
}

fn serialize_date<'js>(date: &Object<'js>, opts: &Object<'js>) -> Result<Value<'js>> {
    let ctx = date.ctx();
    let time: Value = call(date, "getTime", ())?;
    let ms = time.get::<Coerced<f64>>()?.0;
    let relaxed = opts.get::<_, Coerced<bool>>("relaxed")?.0 && ms > -1.0 && ms < 253_402_318_800_000.0;
    let legacy = opts.get::<_, Coerced<bool>>("legacy")?.0;
    if !relaxed && !legacy {
        let Coerced(text): Coerced<String> = time.get()?;
        return tagged(ctx, "$date", tagged(ctx, "$numberLong", text)?);
    }
    if relaxed && legacy {
        return tagged(ctx, "$date", time);
    }
    if ms.is_nan() {
        return Err(Exception::throw_range(ctx, "Invalid time value"));
    }
    let fraction: Value = call(date, "getUTCMilliseconds", ())?;
    let mut iso: String = call(date, "toISOString", ())?;
    if fraction.as_number() == Some(0.0) && iso.len() >= 5 {
        let boundary = iso.len() - 5;
        if iso.is_char_boundary(boundary) {
            iso.truncate(boundary);
            iso.push('Z');
        }
    }
    tagged(ctx, "$date", iso)
}

fn serialize_value<'js>(
    ctx: &Ctx<'js>,
    value: Value<'js>,
    opts: &Object<'js>,
    seen: &mut Vec<(Value<'js>, String)>,
    key: String,
) -> Result<Value<'js>> {
    StackBudget::check(ctx)?;
    // Bound a deep acyclic tree before allocating a second copy of it.
    if seen.len() > 1024 {
        return Err(Exception::throw_range(ctx, "Maximum call stack size exceeded"));
    }
    if value.is_undefined() {
        return Ok(Value::new_null(ctx.clone()));
    }
    if let Some(n) = value.as_number() {
        if !n.is_finite() || !opts.get::<_, Coerced<bool>>("relaxed")?.0 {
            let text =
                if n == 0.0 && n.is_sign_negative() { "-0.0".to_owned() } else { value.get::<Coerced<String>>()?.0 };
            return tagged(ctx, ejson_number_tag(n), text);
        }
        if n == 0.0 && n.is_sign_negative() {
            return Ok(Value::new_int(ctx.clone(), 0));
        }
    }
    if value.is_big_int() {
        let bigint: Object = ctx.globals().get("BigInt")?;
        let signed: Value = call(&bigint, "asIntN", (64, value))?;
        return if opts.get::<_, Coerced<bool>>("relaxed")?.0 {
            ctx.globals().get::<_, Function>("Number")?.call((signed,))
        } else {
            tagged(ctx, "$numberLong", signed.get::<Coerced<String>>()?.0)
        };
    }
    let Some(object) = value.as_object().filter(|_| !value.is_function()) else { return Ok(value) };
    if object.is_array() {
        return with_ancestor(ctx, seen, &value, key, |seen| {
            let out = Array::new(ctx.clone())?;
            let length: u32 = object.get("length")?;
            out.as_object().set("length", length)?;
            for index in 0..length {
                if object.contains_key(index)? {
                    out.set(
                        index as usize,
                        serialize_value(ctx, object.get(index)?, opts, seen, format!("index {index}"))?,
                    )?;
                }
            }
            Ok(out.into_value())
        });
    }
    let date: Object = ctx.globals().get("Date")?;
    if instance_of(object, &date)? {
        return serialize_date(object, opts);
    }
    let regexp: Object = ctx.globals().get("RegExp")?;
    let intrinsics = crate::js::Intrinsics::get(ctx)?;
    if instance_of(object, &regexp)? || instance_of(object, &intrinsics.server_regexp()?)? {
        let flags: String = object.get("flags")?;
        let expression = construct(ctx, "BSONRegExp", (object.get::<_, Value>("source")?, flags))?;
        return call(expression.as_object().expect("BSONRegExp is an object"), "toExtendedJSON", (opts.clone(),));
    }
    if let Some(kind) = object.get::<_, Value>("_bsontype")?.as_string() {
        let to_extended: Value = object.get("toExtendedJSON")?;
        if let Some(to_extended) = to_extended.into_function() {
            return with_ancestor(ctx, seen, &value, key, |seen| match Kind::from_tag(&kind.to_string()?) {
                Some(Kind::Code) if object.get::<_, Coerced<bool>>("scope")?.0 => {
                    let out = Object::new(ctx.clone())?;
                    out.set("$code", object.get::<_, Value>("code")?)?;
                    out.set("$scope", serialize_value(ctx, object.get("scope")?, opts, seen, "scope".into())?)?;
                    Ok(out.into_value())
                }
                Some(Kind::DBRef) => serialize_dbref(object, opts, seen),
                _ => to_extended.call((This(object.clone()), opts.clone())),
            });
        }
    }
    with_ancestor(ctx, seen, &value, key, |seen| {
        let out = Object::new(ctx.clone())?;
        if instance_of(object, &intrinsics.map()?)? {
            let entries: Array = intrinsics.map_entries()?.call((object.clone(),))?;
            for pair in entries.iter::<Array>() {
                let pair = pair?;
                let key: Value = pair.get(0)?;
                if !key.is_string() {
                    return Err(bson_error(ctx, "Can only serialize maps with string keys"));
                }
                let label = key.get::<Coerced<String>>()?.0;
                let key = Atom::from_value(ctx.clone(), &key)?;
                let value = serialize_value(ctx, pair.get(1)?, opts, seen, label)?;
                out.prop(key, Property::from(value).writable().enumerable().configurable())?;
            }
        } else {
            for key in object.keys::<Atom>() {
                let key = key?;
                let value = serialize_value(ctx, object.get(key.clone())?, opts, seen, key.to_string()?)?;
                out.prop(key, Property::from(value).writable().enumerable().configurable())?;
            }
        }
        Ok(out.into_value())
    })
}

fn with_ancestor<'js, T>(
    ctx: &Ctx<'js>,
    seen: &mut Vec<(Value<'js>, String)>,
    value: &Value<'js>,
    key: String,
    visit: impl FnOnce(&mut Vec<(Value<'js>, String)>) -> Result<T>,
) -> Result<T> {
    check_cycle(ctx, value, seen, &key)?;
    seen.push((value.clone(), key));
    let result = visit(seen);
    seen.pop();
    result
}

fn check_cycle<'js>(ctx: &Ctx<'js>, value: &Value<'js>, seen: &[(Value<'js>, String)], key: &str) -> Result<()> {
    let Some(cycle_start) = seen.iter().position(|(ancestor, _)| ancestor == value) else { return Ok(()) };
    let mut path = String::new();
    let mut start = 0;
    let mut end = 0;
    for (index, label) in seen.iter().map(|(_, label)| label.as_str()).chain(std::iter::once(key)).enumerate() {
        let center = 2 * path.encode_utf16().count() + label.encode_utf16().count();
        if index == cycle_start {
            start = center;
        }
        end = center;
        path.push_str(label);
        if index < seen.len() {
            path.push_str(" -> ");
        }
    }
    let indent = " ".repeat(start / 2);
    let link = "-".repeat((end.saturating_sub(start) / 2).saturating_sub(1));
    Err(bson_error(ctx, &format!("Converting circular structure to EJSON:\n    {path}\n    {indent}\\{link}/")))
}

fn serialize_dbref<'js>(
    object: &Object<'js>,
    opts: &Object<'js>,
    seen: &mut Vec<(Value<'js>, String)>,
) -> Result<Value<'js>> {
    let ctx = object.ctx();
    let out = Object::new(ctx.clone())?;
    out.set("$ref", object.get::<_, Value>("collection")?)?;
    out.set("$id", serialize_value(ctx, object.get("oid")?, opts, seen, "oid".into())?)?;
    let db: Value = object.get("db")?;
    if truthy(&db)? {
        out.set("$db", db)?;
    }
    if let Some(fields) = object.get::<_, Value>("fields")?.into_object() {
        for entry in fields.props::<Atom, Value>() {
            let (key, value) = entry?;
            let label = key.to_string()?;
            out.set(key, serialize_value(ctx, value, opts, seen, label)?)?;
        }
    }
    Ok(out.into_value())
}

fn serialize<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let marker = 0;
    let _budget = StackBudget::enter(&marker);
    let opts = assign_options(&ctx, undefined(&ctx, args.get(1)), false, false)?;
    serialize_value(&ctx, undefined(&ctx, args.first()), &opts, &mut Vec::new(), "(root)".into())
}

fn parse_date<'js>(ctx: &Ctx<'js>, mut value: Value<'js>) -> Result<Value<'js>> {
    let validate = value.is_string();
    if !value.is_number() && !validate {
        let is_long: bool = call(&bson(ctx, "Long")?, "isLong", (value.clone(),))?;
        if is_long {
            value = call(value.as_object().expect("Long is an object"), "toNumber", ())?;
        } else if let Some(obj) = value.as_object().filter(|_| !value.is_function()) {
            if !obj.contains_key("$numberLong")? {
                return Err(bson_error(ctx, "Unrecognized type for EJSON date: object"));
            }
            let number: Function = ctx.globals().get("Number")?;
            value = number.call((obj.get::<_, Value>("$numberLong")?,))?;
        } else if value.is_big_int() {
            value = ctx.globals().get::<_, Function>("Number")?.call((value,))?;
        } else {
            let kind = if value.is_null() {
                "object"
            } else if value.is_bool() {
                "boolean"
            } else {
                value.type_name()
            };
            return Err(bson_error(ctx, format!("Unrecognized type for EJSON date: {kind}")));
        }
    }
    let date: Constructor = ctx.globals().get("Date")?;
    let date: Object = date.construct((value.clone(),))?;
    if validate && call::<f64>(&date, "getTime", ())?.is_nan() {
        return Err(bson_error(ctx, format!("Unable to parse `{}` as a Date", value.get::<String>()?)));
    }
    Ok(date.into_value())
}

fn codec<'js>(
    ctx: &Ctx<'js>,
    doc: &Object<'js>,
    key: &str,
    value: Value<'js>,
    opts: &Object<'js>,
) -> Result<Option<Value<'js>>> {
    let relaxed = opts.get::<_, Coerced<bool>>("relaxed")?.0;
    let legacy = opts.get::<_, Coerced<bool>>("legacy")?.0;
    let value = match key {
        "$oid" => construct(ctx, "ObjectId", (value,))?,
        "$binary" => {
            let (data, subtype) = if value.is_string() {
                (value, doc.get::<_, Value>("$type")?)
            } else if let Some(binary) = value.as_object() {
                (binary.get("base64")?, binary.get("subType")?)
            } else {
                (Value::new_undefined(ctx.clone()), Value::new_undefined(ctx.clone()))
            };
            let subtype = if truthy(&subtype)? {
                ctx.globals().get::<_, Function>("parseInt")?.call((subtype, 16))?
            } else {
                Value::new_int(ctx.clone(), 0)
            };
            let binary = bson(ctx, "Binary")?;
            let value: Object = binary.get::<_, Function>("createFromBase64")?.call((This(binary), data, subtype))?;
            if value.get::<_, i32>("sub_type")? == 4 {
                call(&value, "toUUID", ())?
            } else {
                value.into_value()
            }
        }
        "$uuid" => construct(ctx, "UUID", (value,))?,
        "$numberDecimal" => call(&bson(ctx, "Decimal128")?, "fromString", (value,))?,
        "$numberDouble" => {
            let parsed: Value = ctx.globals().get::<_, Function>("parseFloat")?.call((value,))?;
            if relaxed || legacy {
                parsed
            } else {
                construct(ctx, "Double", (parsed,))?
            }
        }
        "$numberInt" if relaxed || legacy => ctx.globals().get::<_, Function>("parseInt")?.call((value, 10))?,
        "$numberInt" => construct(ctx, "Int32", (value,))?,
        "$numberLong" => {
            let long: Object = call(&bson(ctx, "Long")?, "fromString", (value,))?;
            if opts.get::<_, Coerced<bool>>("useBigInt64")?.0 {
                call(&long, "toBigInt", ())?
            } else if relaxed {
                call(&long, "toNumber", ())?
            } else {
                long.into_value()
            }
        }
        "$minKey" => construct(ctx, "MinKey", ())?,
        "$maxKey" => construct(ctx, "MaxKey", ())?,
        "$regex" => {
            let regex = bson(ctx, "BSONRegExp")?;
            let options: Value = doc.get("$options")?;
            let options = if regex.get::<_, Coerced<bool>>("parseOptions")?.0 {
                call(&regex, "parseOptions", (options,))?
            } else {
                options
            };
            construct(ctx, "BSONRegExp", (value, options))?
        }
        "$regularExpression" => {
            construct(ctx, "BSONRegExp", (get_field(&value, "pattern")?, get_field(&value, "options")?))?
        }
        "$symbol" => construct(ctx, "BSONSymbol", (value,))?,
        "$timestamp" => bson_bindings::timestamp::from_parts(ctx, get_field(&value, "t")?, get_field(&value, "i")?)?,
        _ => return Ok(None),
    };
    Ok(Some(value))
}

fn get_field<'js>(value: &Value<'js>, key: &str) -> Result<Value<'js>> {
    match value.as_object() {
        Some(object) => object.get(key),
        None => Ok(Value::new_undefined(value.ctx().clone())),
    }
}

fn dbref_like(object: &Object<'_>) -> Result<bool> {
    Ok(!nullish(&object.get::<_, Value>("$id")?)
        && object.get::<_, Value>("$ref")?.is_string()
        && (!object.contains_key("$db")? || object.get::<_, Value>("$db")?.is_string()))
}

fn deserialize_value<'js>(ctx: &Ctx<'js>, value: Value<'js>, opts: &Object<'js>) -> Result<Value<'js>> {
    StackBudget::check(ctx)?;
    if let Some(number) = value.as_number() {
        if opts.get::<_, Coerced<bool>>("relaxed")?.0 || opts.get::<_, Coerced<bool>>("legacy")?.0 {
            return Ok(value);
        }
        return match ejson_number_tag(number) {
            "$numberInt" => construct(ctx, "Int32", (value,)),
            "$numberLong" => call(&bson(ctx, "Long")?, "fromNumber", (value,)),
            _ => construct(ctx, "Double", (value,)),
        };
    }
    let Some(obj) = value.as_object().filter(|_| !value.is_function()) else { return Ok(value) };
    if obj.get::<_, Coerced<bool>>("$undefined")?.0 {
        return Ok(Value::new_null(ctx.clone()));
    }
    for key in obj.keys::<String>() {
        let key = key?;
        if key.starts_with('$') {
            let value: Value = obj.get(key.as_str())?;
            if !nullish(&value) {
                if let Some(decoded) = codec(ctx, obj, &key, value, opts)? {
                    return Ok(decoded);
                }
            }
        }
    }
    let date: Value = obj.get("$date")?;
    if !nullish(&date) {
        return parse_date(ctx, date);
    }
    let code: Value = obj.get("$code")?;
    if !nullish(&code) {
        let mut scope: Value = obj.get("$scope")?;
        if truthy(&scope)? {
            scope = deserialize_value(ctx, scope, opts)?;
        }
        return construct(ctx, "Code", (code, scope));
    }
    let pointer: Value = obj.get("$dbPointer")?;
    if dbref_like(obj)? || truthy(&pointer)? {
        let ptr = if obj.get::<_, Coerced<bool>>("$ref")?.0 { value.clone() } else { pointer };
        if let Some(reference) = ptr.as_object() {
            if instance_of(reference, &bson(ctx, "DBRef")?)? {
                return Ok(ptr);
            }
            let fields = Object::new(ctx.clone())?;
            for entry in reference.props::<String, Value>() {
                let (name, field) = entry?;
                match name.as_str() {
                    "$ref" | "$id" | "$db" => continue,
                    name if name.starts_with('$') => return Ok(value),
                    _ => fields.prop(name, Property::from(field).writable().enumerable().configurable())?,
                }
            }
            return construct(
                ctx,
                "DBRef",
                (
                    reference.get::<_, Value>("$ref")?,
                    reference.get::<_, Value>("$id")?,
                    reference.get::<_, Value>("$db")?,
                    fields,
                ),
            );
        }
    }
    Ok(value)
}

fn reviver<'js>(
    ctx: Ctx<'js>,
    FuncArg(function): FuncArg<Function<'js>>,
    key: rquickjs::String<'js>,
    value: Value<'js>,
) -> Result<Value<'js>> {
    if key.to_string().is_ok_and(|key| key.contains('\0')) {
        let json: Object = ctx.globals().get("JSON")?;
        let quoted: String = call(&json, "stringify", (key,))?;
        return Err(bson_error(&ctx, format!("BSON Document field names cannot contain null bytes, found: {quoted}")));
    }
    deserialize_value(&ctx, value, &function.get("options")?)
}

fn parse_value<'js>(ctx: &Ctx<'js>, text: Value<'js>, options: Value<'js>) -> Result<Value<'js>> {
    let marker = 0;
    let _budget = StackBudget::enter(&marker);
    let json: Object = ctx.globals().get("JSON")?;
    let callback = Function::new(ctx.clone(), reviver)?;
    callback.prop("options", Property::from(assign_options(ctx, options, true, true)?))?;
    json.get::<_, Function>("parse")?.call((This(json), text, callback))
}

fn parse<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    parse_value(&ctx, undefined(&ctx, args.first()), undefined(&ctx, args.get(1)))
}

fn deserialize<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let json: Object = ctx.globals().get("JSON")?;
    let text = call(&json, "stringify", (undefined(&ctx, args.first()),))?;
    parse_value(&ctx, text, undefined(&ctx, args.get(1)))
}

fn stringify<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let marker = 0;
    let _budget = StackBudget::enter(&marker);
    let mut replacer = undefined(&ctx, args.get(1));
    let mut space = undefined(&ctx, args.get(2));
    let mut options = undefined(&ctx, args.get(3));
    if space.is_object() && !space.is_function() {
        options = space;
        space = Value::new_int(ctx.clone(), 0);
    }
    if replacer.is_object() && !replacer.is_array() && !replacer.is_function() {
        options = replacer;
        replacer = Value::new_undefined(ctx.clone());
        space = Value::new_int(ctx.clone(), 0);
    }
    let opts = assign_options(&ctx, options, false, true)?;
    let value = serialize_value(&ctx, undefined(&ctx, args.first()), &opts, &mut Vec::new(), "(root)".into())?;
    let json: Object = ctx.globals().get("JSON")?;
    json.get::<_, Function>("stringify")?.call((This(json), value, replacer, space))
}

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    let global = ctx.globals();
    let object: Object = global.get("Object")?;
    let api = Object::new_proto(ctx.clone(), None)?;
    api.set("parse", Function::new(ctx.clone(), parse)?.with_name("parse")?.with_length(2)?)?;
    api.set("stringify", Function::new(ctx.clone(), stringify)?.with_name("stringify")?.with_length(4)?)?;
    api.set("serialize", Function::new(ctx.clone(), serialize)?.with_name("serialize")?.with_length(2)?)?;
    api.set("deserialize", Function::new(ctx.clone(), deserialize)?.with_name("deserialize")?.with_length(2)?)?;
    object.get::<_, Function>("freeze")?.call::<_, ()>((api.clone(),))?;
    msh(ctx).set("EJSON", api.clone())?;
    global.set("EJSON", api)
}

#[cfg(test)]
mod tests {
    use crate::engine::{eval_user, Engine};

    #[test]
    fn canonical_ejson_preserves_numeric_types_and_signed_bigints() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r#"EJSON.stringify({ small: 4, negativeZero: -0, big: 18446744073709551615n }, { strict: true })"#,
                "<test>",
            )
            .unwrap();
            assert_eq!(
                result.get::<String>().unwrap(),
                r#"{"small":{"$numberInt":"4"},"negativeZero":{"$numberDouble":"-0.0"},"big":{"$numberLong":"-1"}}"#,
            );
            let result =
                eval_user(&ctx, r#"EJSON.parse('{"$numberLong":"-1"}', { useBigInt64: true }) === -1n"#, "<test>")
                    .unwrap();
            assert_eq!(result.as_bool(), Some(true));
        });
    }

    #[test]
    fn ejson_rejects_cycles_and_preserves_a_proto_key() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result =
                eval_user(&ctx, r#"EJSON.stringify(EJSON.parse('{"__proto__":{"a":1},"value":2}'))"#, "<test>")
                    .unwrap();
            assert_eq!(result.get::<String>().unwrap(), r#"{"__proto__":{"a":1},"value":2}"#);
            let error =
                eval_user(&ctx, "const cycle = []; cycle.push(cycle); EJSON.serialize(cycle)", "<test>").unwrap_err();
            let error = error.as_object().unwrap();
            assert_eq!(error.get::<_, String>("name").unwrap(), "BSONError");
            assert_eq!(
                error.get::<_, String>("message").unwrap(),
                "Converting circular structure to EJSON:\n    (root) -> index 0\n       \\---------/"
            );
        });
    }
}
