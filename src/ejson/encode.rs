//! Convert JavaScript values to Extended JSON representations.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Atom, Coerced, Ctx, Exception, Function, Object, Result, Value,
};

use crate::{
    bson_bindings::{bson_error, Kind},
    js::{argument, call, instance_of, stack::StackBudget, truthy, Intrinsics},
};

use super::{construct, ejson_number_tag, options, OptionMode};

const MAX_ANCESTORS: usize = 1024;

fn tagged<'js>(ctx: &Ctx<'js>, key: &str, value: impl rquickjs::IntoJs<'js>) -> Result<Value<'js>> {
    let out = Object::new(ctx.clone())?;
    out.set(key, value)?;
    Ok(out.into_value())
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
    if seen.len() > MAX_ANCESTORS {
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
    let intrinsics = Intrinsics::get(ctx)?;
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

pub(super) fn serialize<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let marker = 0;
    let _budget = StackBudget::enter(&marker);
    let opts = options(&ctx, argument(&ctx, &args, 1), OptionMode::Serialize)?;
    serialize_value(&ctx, argument(&ctx, &args, 0), &opts, &mut Vec::new(), "(root)".into())
}

pub(super) fn stringify<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let marker = 0;
    let _budget = StackBudget::enter(&marker);
    let mut replacer = argument(&ctx, &args, 1);
    let mut space = argument(&ctx, &args, 2);
    let mut options = argument(&ctx, &args, 3);
    if space.is_object() && !space.is_function() {
        options = space;
        space = Value::new_int(ctx.clone(), 0);
    }
    if replacer.is_object() && !replacer.is_array() && !replacer.is_function() {
        options = replacer;
        replacer = Value::new_undefined(ctx.clone());
        space = Value::new_int(ctx.clone(), 0);
    }
    let opts = super::options(&ctx, options, OptionMode::Stringify)?;
    let value = serialize_value(&ctx, argument(&ctx, &args, 0), &opts, &mut Vec::new(), "(root)".into())?;
    let json: Object = ctx.globals().get("JSON")?;
    json.get::<_, Function>("stringify")?.call((This(json), value, replacer, space))
}
