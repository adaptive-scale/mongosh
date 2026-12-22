//! Parse JSON and reconstruct BSON values from Extended JSON tags.

use rquickjs::{
    function::{FuncArg, Rest, This},
    object::Property,
    Coerced, Constructor, Ctx, Function, Object, Result, Value,
};

use crate::{
    bson_bindings::{self, bson_error},
    engine::msh,
    js::{argument, call, instance_of, nullish, property as get_field, stack::StackBudget, truthy},
};

use super::{construct, ejson_number_tag, OptionMode};

fn bson<'js>(ctx: &Ctx<'js>, name: &str) -> Result<Object<'js>> {
    msh(ctx).get::<_, Object>("bson")?.get(name)
}

fn parse_date<'js>(ctx: &Ctx<'js>, mut value: Value<'js>) -> Result<Value<'js>> {
    if !value.is_number() && !value.is_string() {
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
    date.construct((value,))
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
            let (data, subtype) = if legacy && value.is_string() {
                (value, doc.get::<_, Value>("$type")?)
            } else if let Some(binary) = value.as_object() {
                (binary.get("base64")?, binary.get("subType")?)
            } else {
                let text = ctx.json_stringify(doc.clone())?.expect("parsed object is JSON").to_string()?;
                return Err(bson_error(ctx, format!("Unexpected Binary Extended JSON format {text}")));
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
        "$uuid" => {
            let valid = match value.as_string() {
                Some(text) => bson_bindings::binary::valid_uuid(&text.to_string()?),
                None => false,
            };
            if !valid {
                return Err(bson_error(
                    ctx,
                    "UUID string representation must be 32 hex digits or canonical hyphenated representation",
                ));
            }
            construct(ctx, "UUID", (value,))?
        }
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
            if value.is_string() || value.is_bool() {
                let text = value.get::<Coerced<String>>()?.0;
                let digits = text.strip_prefix(['+', '-']).unwrap_or(&text);
                let valid = (digits == "0" && !text.starts_with('-'))
                    || (!digits.is_empty() && !digits.starts_with('0') && digits.bytes().all(|b| b.is_ascii_digit()));
                if !valid {
                    return Err(bson_error(ctx, format!("$numberLong string \"{text}\" is in an invalid format")));
                }
            }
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
        "$regularExpression" => construct(
            ctx,
            "BSONRegExp",
            (get_field::<Value>(&value, "pattern")?, get_field::<Value>(&value, "options")?),
        )?,
        "$symbol" => construct(ctx, "BSONSymbol", (value,))?,
        "$timestamp" => {
            // Canonical parsing has already turned large parts into Longs.
            let part = |name| -> Result<Value<'js>> {
                let part: Value = get_field(&value, name)?;
                if call::<bool>(&bson(ctx, "Long")?, "isLong", (part.clone(),))? {
                    call(&part.get()?, "getLowBitsUnsigned", ())
                } else {
                    Ok(part)
                }
            };
            bson_bindings::timestamp::from_parts(ctx, part("t")?, part("i")?)?
        }
        _ => return Ok(None),
    };
    Ok(Some(value))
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
        let quoted = ctx.json_stringify(key)?.expect("quoting a string always succeeds").to_string()?;
        return Err(bson_error(&ctx, format!("BSON Document field names cannot contain null bytes, found: {quoted}")));
    }
    deserialize_value(&ctx, value, &function.get("options")?)
}

fn parse_value<'js>(ctx: &Ctx<'js>, text: Value<'js>, options: Value<'js>) -> Result<Value<'js>> {
    let marker = 0;
    let _budget = StackBudget::enter(&marker);
    let parse: Function = crate::engine::msh(ctx).get("ejsonParse")?;
    let callback = Function::new(ctx.clone(), reviver)?;
    callback.prop("options", Property::from(super::options(ctx, options, OptionMode::Parse)?))?;
    parse.call((text, callback))
}

pub(super) fn parse<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    parse_value(&ctx, argument(&ctx, &args, 0), argument(&ctx, &args, 1))
}

pub(super) fn deserialize<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let text = ctx
        .json_stringify(argument(&ctx, &args, 0))?
        .map_or_else(|| Value::new_undefined(ctx.clone()), rquickjs::String::into_value);
    parse_value(&ctx, text, argument(&ctx, &args, 1))
}
