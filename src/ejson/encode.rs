//! Convert JavaScript values to Extended JSON representations.

use std::collections::HashMap;

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Atom, Coerced, Ctx, Exception, Function, Object, Result, Value,
};

use super::{construct, ejson_number_tag, options, OptionMode};
use crate::{
    bson_bindings::bson_error,
    bson_kind::Kind,
    js::{argument, call, instance_of, stack::StackBudget, truthy, Builtin, Intrinsics},
};

const MAX_ANCESTORS: usize = 1024;

/// Keep property keys in their original form until a cycle needs a diagnostic.
enum Location<'js> {
    Name(&'static str),
    Index(u32),
    Property(Atom<'js>),
}

impl Location<'_> {
    fn label(&self) -> Result<String> {
        match self {
            Self::Name(name) => Ok((*name).to_owned()),
            Self::Index(index) => Ok(format!("index {index}")),
            Self::Property(atom) => {
                let key = atom.to_js_string()?;
                match key.to_string() {
                    Ok(text) => Ok(text),
                    Err(rquickjs::Error::Utf8(_)) => crate::js::text::with_code_units(&key, String::from_utf16_lossy),
                    Err(error) => Err(error),
                }
            }
        }
    }
}

type Ancestors<'js> = Vec<(Value<'js>, Location<'js>)>;

fn tagged<'js>(ctx: &Ctx<'js>, key: &str, value: impl rquickjs::IntoJs<'js>) -> Result<Value<'js>> {
    let out = Object::new(ctx.clone())?;
    out.set(key, value)?;
    Ok(out.into_value())
}

fn serialize_date<'js>(date: &Object<'js>, opts: &Object<'js>) -> Result<Value<'js>> {
    let ctx = date.ctx();
    let time: Value = call(date, "getTime", ())?;
    let ms = time.get::<Coerced<f64>>()?.0;
    let relaxed = opts.get::<_, Coerced<bool>>("relaxed")?.0 && (0.0..253_402_300_800_000.0).contains(&ms);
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
    if fraction.as_number() == Some(0.0) {
        let boundary = iso.len().saturating_sub(5);
        if iso.is_char_boundary(boundary) {
            iso.truncate(boundary);
            iso.push('Z');
        }
    }
    tagged(ctx, "$date", iso)
}

/// Serialize a number that JSON or the relaxed format cannot hold as it is.
fn serialize_number<'js>(value: &Value<'js>, number: f64, opts: &Object<'js>) -> Result<Option<Value<'js>>> {
    let ctx = value.ctx();
    let negative_zero = number == 0.0 && number.is_sign_negative();
    if !number.is_finite() || !opts.get::<_, Coerced<bool>>("relaxed")?.0 {
        let text = if negative_zero { "-0.0".to_owned() } else { value.get::<Coerced<String>>()?.0 };
        return tagged(ctx, ejson_number_tag(number), text).map(Some);
    }
    Ok(negative_zero.then(|| Value::new_int(ctx.clone(), 0)))
}

fn serialize_bigint<'js>(value: Value<'js>, opts: &Object<'js>) -> Result<Value<'js>> {
    let ctx = opts.ctx();
    let bigint: Object = Builtin::BigInt.get(ctx)?;
    let signed: Value = call(&bigint, "asIntN", (64, value))?;
    if opts.get::<_, Coerced<bool>>("relaxed")?.0 {
        Builtin::Number.get::<Function>(ctx)?.call((signed,))
    } else {
        tagged(ctx, "$numberLong", signed.get::<Coerced<String>>()?.0)
    }
}

fn serialize_array<'js>(array: &Object<'js>, opts: &Object<'js>, seen: &mut Ancestors<'js>) -> Result<Value<'js>> {
    let ctx = array.ctx();
    let out = Array::new(ctx.clone())?;
    let length: u32 = array.get("length")?;
    out.as_object().set("length", length)?;
    for index in 0..length {
        if array.contains_key(index)? {
            let value = serialize_value(ctx, array.get(index)?, opts, seen, Location::Index(index))?;
            out.set(index as usize, value)?;
        }
    }
    Ok(out.into_value())
}

/// Serialize a BSON wrapper with its own `toExtendedJSON`, except for the
/// kinds that hold other documents.
fn serialize_wrapper<'js>(
    object: &Object<'js>,
    kind: Option<Kind>,
    to_extended: &Function<'js>,
    opts: &Object<'js>,
    seen: &mut Ancestors<'js>,
) -> Result<Value<'js>> {
    let ctx = object.ctx();
    match kind {
        Some(Kind::Code) if object.get::<_, Coerced<bool>>("scope")?.0 => {
            let out = Object::new(ctx.clone())?;
            out.set("$code", object.get::<_, Value>("code")?)?;
            let scope = serialize_value(ctx, object.get("scope")?, opts, seen, Location::Name("scope"))?;
            out.set("$scope", scope)?;
            Ok(out.into_value())
        }
        Some(Kind::DBRef) => serialize_dbref(object, opts, seen),
        _ => to_extended.call((This(object.clone()), opts.clone())),
    }
}

fn serialize_document<'js>(object: &Object<'js>, opts: &Object<'js>, seen: &mut Ancestors<'js>) -> Result<Value<'js>> {
    let ctx = object.ctx();
    let out = Object::new(ctx.clone())?;
    let mut add = |key: Atom<'js>, value: Value<'js>| {
        let value = serialize_value(ctx, value, opts, seen, Location::Property(key.clone()))?;
        out.prop(key, Property::from(value).writable().enumerable().configurable())
    };
    if instance_of(object, &Builtin::Map.get(ctx)?)? {
        let entries: Array = Intrinsics::get(ctx).map_entries.call((object.clone(),))?;
        for pair in entries.iter::<Array>() {
            let pair = pair?;
            let key: Value = pair.get(0)?;
            if !key.is_string() {
                return Err(bson_error(ctx, "Can only serialize maps with string keys"));
            }
            add(Atom::from_value(ctx.clone(), &key)?, pair.get(1)?)?;
        }
    } else {
        for key in object.keys::<Atom>() {
            let key = key?;
            add(key.clone(), object.get(key)?)?;
        }
    }
    Ok(out.into_value())
}

fn serialize_value<'js>(
    ctx: &Ctx<'js>,
    value: Value<'js>,
    opts: &Object<'js>,
    seen: &mut Ancestors<'js>,
    key: Location<'js>,
) -> Result<Value<'js>> {
    StackBudget::check(ctx)?;
    // Bound a deep acyclic tree before allocating a second copy of it.
    if seen.len() > MAX_ANCESTORS {
        return Err(Exception::throw_range(ctx, "Maximum call stack size exceeded"));
    }
    if value.is_undefined() {
        return Ok(Value::new_null(ctx.clone()));
    }
    if let Some(number) = value.as_number() {
        return Ok(serialize_number(&value, number, opts)?.unwrap_or(value));
    }
    if value.is_big_int() {
        return serialize_bigint(value, opts);
    }
    let Some(object) = value.as_object().filter(|_| !value.is_function()) else { return Ok(value) };
    if object.is_array() {
        return with_ancestor(ctx, seen, &value, key, |seen| serialize_array(object, opts, seen));
    }
    if instance_of(object, &Builtin::Date.get(ctx)?)? {
        return serialize_date(object, opts);
    }
    if instance_of(object, &Builtin::RegExp.get(ctx)?)? || instance_of(object, &Intrinsics::get(ctx).server_regexp)? {
        let flags: String = object.get("flags")?;
        let expression = construct(ctx, "BSONRegExp", (object.get::<_, Value>("source")?, flags))?;
        return call(expression.as_object().expect("BSONRegExp is an object"), "toExtendedJSON", (opts.clone(),));
    }
    if let Some(kind) = object.get::<_, Value>("_bsontype")?.as_string() {
        let to_extended: Value = object.get("toExtendedJSON")?;
        if let Some(to_extended) = to_extended.into_function() {
            return with_ancestor(ctx, seen, &value, key, |seen| {
                serialize_wrapper(object, Kind::from_tag(&kind.to_string()?), &to_extended, opts, seen)
            });
        }
    }
    with_ancestor(ctx, seen, &value, key, |seen| serialize_document(object, opts, seen))
}

fn with_ancestor<'js, T>(
    ctx: &Ctx<'js>,
    seen: &mut Ancestors<'js>,
    value: &Value<'js>,
    key: Location<'js>,
    visit: impl FnOnce(&mut Ancestors<'js>) -> Result<T>,
) -> Result<T> {
    check_cycle(ctx, value, seen, &key)?;
    seen.push((value.clone(), key));
    let result = visit(seen);
    seen.pop();
    result
}

fn check_cycle<'js>(ctx: &Ctx<'js>, value: &Value<'js>, seen: &Ancestors<'js>, key: &Location<'js>) -> Result<()> {
    let Some(cycle_start) = seen.iter().position(|(ancestor, _)| ancestor == value) else { return Ok(()) };
    let mut path = String::new();
    let mut start = 0;
    let mut end = 0;
    for (index, location) in seen.iter().map(|(_, label)| label).chain(std::iter::once(key)).enumerate() {
        let label = location.label()?;
        let center = 2 * path.encode_utf16().count() + label.encode_utf16().count();
        if index == cycle_start {
            start = center;
        }
        end = center;
        path.push_str(&label);
        if index < seen.len() {
            path.push_str(" -> ");
        }
    }
    let indent = " ".repeat(start / 2);
    let link = "-".repeat((end.saturating_sub(start) / 2).saturating_sub(1));
    Err(bson_error(ctx, format!("Converting circular structure to EJSON:\n    {path}\n    {indent}\\{link}/")))
}

fn serialize_dbref<'js>(object: &Object<'js>, opts: &Object<'js>, seen: &mut Ancestors<'js>) -> Result<Value<'js>> {
    let ctx = object.ctx();
    let out = Object::new(ctx.clone())?;
    out.set("$ref", object.get::<_, Value>("collection")?)?;
    out.set("$id", serialize_value(ctx, object.get("oid")?, opts, seen, Location::Name("oid"))?)?;
    let db: Value = object.get("db")?;
    if truthy(&db)? {
        out.set("$db", db)?;
    }
    if let Some(fields) = object.get::<_, Value>("fields")?.into_object() {
        for entry in fields.props::<Atom, Value>() {
            let (key, value) = entry?;
            let value = serialize_value(ctx, value, opts, seen, Location::Property(key.clone()))?;
            out.set(key, value)?;
        }
    }
    Ok(out.into_value())
}

pub(super) fn serialize<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let marker = 0;
    let _budget = StackBudget::enter(&marker);
    let opts = options(&ctx, argument(&ctx, &args, 1), OptionMode::Serialize)?;
    let value = serialize_value(&ctx, argument(&ctx, &args, 0), &opts, &mut Vec::new(), Location::Name("(root)"))?;
    if value.is_symbol() || value.is_function() {
        return Err(Exception::throw_syntax(&ctx, "\"undefined\" is not valid JSON"));
    }
    Ok(value)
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
    }
    let opts = super::options(&ctx, options, OptionMode::Stringify)?;
    let value = serialize_value(&ctx, argument(&ctx, &args, 0), &opts, &mut Vec::new(), Location::Name("(root)"))?;
    let intrinsics = Intrinsics::get(&ctx);
    let value = if intrinsics.has_own_property(intrinsics.object_prototype.clone(), "toJSON")? {
        copy_json_tree(&ctx, value, &mut HashMap::new())?
    } else {
        value
    };
    Ok(ctx
        .json_stringify_replacer_space(value, replacer, space)?
        .map_or_else(|| Value::new_undefined(ctx.clone()), rquickjs::String::into_value))
}

// The driver's JSON serializer uses its own Object.prototype. Copy the
// serialized values into prototype-free containers if the script added a
// toJSON hook that would otherwise run on every container.
fn copy_json_tree<'js>(
    ctx: &Ctx<'js>,
    value: Value<'js>,
    copied: &mut HashMap<Object<'js>, Object<'js>>,
) -> Result<Value<'js>> {
    StackBudget::check(ctx)?;
    let Some(object) = value.as_object().filter(|_| !value.is_function()) else { return Ok(value) };
    if let Some(copy) = copied.get(object) {
        return Ok(copy.clone().into_value());
    }
    let copy = if let Some(array) = value.as_array() {
        let copy = Array::new(ctx.clone())?.into_object();
        copy.set_prototype(None)?;
        copy.set("length", array.len())?;
        copy
    } else {
        Object::new_proto(ctx.clone(), None)?
    };
    copied.insert(object.clone(), copy.clone());
    for entry in object.props::<Atom, Value>() {
        let (key, value) = entry?;
        let value = copy_json_tree(ctx, value, copied)?;
        copy.prop(key, Property::from(value).writable().enumerable().configurable())?;
    }
    Ok(copy.into_value())
}
