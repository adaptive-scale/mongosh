//! BSON values exposed by QuickJS, backed by the MongoDB Rust driver's BSON types.

use rquickjs::{
    function::{Flat, IntoArgs, IntoJsFunc, This},
    object::{Accessor, Property},
    Array, Coerced, Constructor, Ctx, Error, FromJs, Function, Object, Result, Symbol, TypedArray, Value,
};

use crate::{engine::msh, errors};

mod aliases;
mod binary;
mod long;
mod scalars;

pub fn constructor<'js>(ctx: &Ctx<'js>, name: &str) -> Result<Constructor<'js>> {
    msh(ctx).get::<_, Object>("bson")?.get(name)
}

fn call<'js, T: FromJs<'js>>(receiver: &Object<'js>, name: &str, args: impl IntoArgs<'js>) -> Result<T> {
    receiver.get::<_, Function>(name)?.call((This(receiver.clone()), Flat(args)))
}

fn argument<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> Value<'js> {
    args.get(index).cloned().unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}

fn nullish(value: &Value<'_>) -> bool {
    value.is_null() || value.is_undefined()
}

fn js_type(value: &Value<'_>) -> &'static str {
    if value.is_number() {
        "number"
    } else if value.is_function() {
        "function"
    } else if value.is_object() || value.is_null() {
        "object"
    } else if value.is_bool() {
        "boolean"
    } else if value.is_big_int() {
        "bigint"
    } else {
        value.type_name()
    }
}

pub(crate) fn assert_arg<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    expected: &[&str],
    index: usize,
    api: &str,
) -> Result<()> {
    let js = js_type(value);
    if expected.contains(&js) {
        return Ok(());
    }
    if js == "undefined" {
        return Err(invalid_input(ctx, format!("Missing required argument at position {index} ({api})")));
    }
    let kind = if let Some(object) = value.as_object().filter(|_| !value.is_function()) {
        let tag: Value = object.get("_bsontype")?;
        if tag.get::<Coerced<bool>>()?.0 {
            format!("bson:{}", tag.get::<Coerced<String>>()?.0)
        } else {
            js.to_owned()
        }
    } else {
        js.to_owned()
    };
    if expected.contains(&kind.as_str()) {
        return Ok(());
    }
    let options = expected
        .iter()
        .filter(|&&kind| kind != "undefined")
        .map(|&kind| kind.strip_prefix("bson:").unwrap_or(kind))
        .collect::<Vec<_>>()
        .join(" or ");
    let actual = kind.strip_prefix("bson:").unwrap_or(&kind);
    Err(invalid_input(
        ctx,
        format!("Argument at position {index} must be of type {options}, got {actual} instead ({api})"),
    ))
}

fn invalid_input(ctx: &Ctx<'_>, message: String) -> Error {
    match errors::construct(ctx, "MongoshInvalidInputError", (message, "COMMON-10001")) {
        Ok(error) => ctx.throw(error.into_value()),
        Err(error) => error,
    }
}

pub fn bson_error(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    match constructor(ctx, "BSONError").and_then(|ctor| ctor.construct::<_, Value>((message.into(),))) {
        Ok(error) => ctx.throw(error),
        Err(error) => error,
    }
}

fn show<'js>(ctx: &Ctx<'js>, value: impl rquickjs::IntoJs<'js>, opts: &Value<'js>) -> Result<String> {
    let options = if let Some(options) = opts.as_object() {
        if options.get::<_, Coerced<bool>>("colors")?.0 {
            let options = Object::new(ctx.clone())?;
            options.set("colors", true)?;
            options.into_value()
        } else {
            Value::new_undefined(ctx.clone())
        }
    } else {
        Value::new_undefined(ctx.clone())
    };
    msh(ctx).get::<_, Function>("inspect")?.call((value, options))
}

fn tagged<'js>(ctx: &Ctx<'js>, key: &str, value: impl rquickjs::IntoJs<'js>) -> Result<Object<'js>> {
    let out = Object::new(ctx.clone())?;
    out.set(key, value)?;
    Ok(out)
}

fn option(opts: &Value<'_>, key: &str) -> Result<bool> {
    match opts.as_object() {
        Some(opts) => Ok(opts.get::<_, Coerced<bool>>(key)?.0),
        None => Ok(false),
    }
}

fn js_string<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<String> {
    ctx.globals().get::<_, Function>("String")?.call((value,))
}

fn method<'js, P, F>(prototype: &Object<'js>, name: &str, length: usize, func: F) -> Result<Function<'js>>
where
    F: IntoJsFunc<'js, P> + 'js,
{
    let func = Function::new(prototype.ctx().clone(), func)?.with_name(name)?.with_length(length)?;
    prototype.prop(name, Property::from(func.clone()).writable().configurable())?;
    Ok(func)
}

fn static_method<'js, P, F>(constructor: &Object<'js>, name: &str, length: usize, func: F) -> Result<Function<'js>>
where
    F: IntoJsFunc<'js, P> + 'js,
{
    let func = Function::new(constructor.ctx().clone(), func)?.with_name(name)?.with_length(length)?;
    constructor.set(name, func.clone())?;
    Ok(func)
}

fn class<'js, P, F>(
    bson: &Object<'js>,
    name: &str,
    length: usize,
    prototype: Object<'js>,
    construct: F,
) -> Result<Object<'js>>
where
    F: IntoJsFunc<'js, P> + 'js,
{
    let ctx = bson.ctx();
    let constructor =
        Constructor::new_prototype(ctx, prototype, construct)?.into_inner().with_name(name)?.with_length(length)?;
    let constructor = constructor.into_inner();
    bson.set(name, constructor.clone())?;
    Ok(constructor)
}

fn describe<'js, P, F>(prototype: &Object<'js>, kind: &'static str, inspect: F) -> Result<()>
where
    F: IntoJsFunc<'js, P> + 'js,
{
    let ctx = prototype.ctx();
    prototype.prop("_bsontype", Accessor::from(move || kind).configurable())?;
    let symbols: Object = msh(ctx).get("symbols")?;
    let custom: Symbol = symbols.get("inspectCustom")?;
    let func = Function::new(ctx.clone(), inspect)?.with_length(2)?;
    prototype.prop(custom, Property::from(func.clone()).writable().configurable())?;
    prototype.prop("inspect", Property::from(func).writable().configurable())
}

fn create_error<'js>(ctx: Ctx<'js>, message: rquickjs::function::Opt<Value<'js>>) -> Result<Object<'js>> {
    let error: Constructor = ctx.globals().get("Error")?;
    error.construct((message.0.unwrap_or_else(|| Value::new_undefined(ctx)),))
}

fn assert_args<'js>(ctx: Ctx<'js>, args: Array<'js>, expected: Array<'js>, api: String) -> Result<()> {
    for (index, value) in args.iter::<Value>().enumerate() {
        let value = value?;
        let expected = expected.get::<Value>(index)?;
        let Some(expected) = expected.as_array() else { continue };
        let allowed = expected
            .iter::<Value>()
            .map(|kind| {
                let kind = kind?;
                if nullish(&kind) {
                    Ok("undefined".to_owned())
                } else {
                    kind.get::<String>()
                }
            })
            .collect::<Result<Vec<_>>>()?;
        let allowed = allowed.iter().map(String::as_str).collect::<Vec<_>>();
        assert_arg(&ctx, &value, &allowed, index, &api)?;
    }
    Ok(())
}

pub fn object_id_from_bytes<'js>(ctx: &Ctx<'js>, bytes: &[u8]) -> Result<Value<'js>> {
    let prototype: Object = constructor(ctx, "ObjectId")?.get("prototype")?;
    let oid = Object::new_proto(ctx.clone(), Some(&prototype))?;
    oid.set("buffer", TypedArray::new_copy(ctx.clone(), bytes)?)?;
    Ok(oid.into_value())
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let bson = Object::new(ctx.clone())?;
    let internals = msh(ctx);
    internals.set("bson", bson.clone())?;
    let error: Object = ctx.globals().get("Error")?;
    let prototype = Object::new_proto(ctx.clone(), Some(&error.get("prototype")?))?;
    prototype.prop("name", Accessor::from(|| "BSONError").configurable())?;
    prototype.prop("bsonError", Accessor::from(|| true).configurable())?;
    let ctor = class(&bson, "BSONError", 1, prototype, create_error)?;
    ctor.set_prototype(Some(&error))?;
    static_method(
        &ctor,
        "isBSONError",
        1,
        |rquickjs::function::Opt(value): rquickjs::function::Opt<Value>| -> Result<bool> {
            let Some(value) = value.filter(|value| !value.is_function()).and_then(Value::into_object) else {
                return Ok(false);
            };
            Ok(value.get::<_, Value>("bsonError")?.as_bool() == Some(true))
        },
    )?;
    internals.set(
        "bsonError",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, message: Value<'js>| {
            constructor(&ctx, "BSONError")?.construct::<_, Object>((message,))
        })?,
    )?;
    scalars::register(&bson)?;
    let long = long::register_long(&bson)?;
    long::register_timestamp(&bson, &long)?;
    let binary = binary::register_binary(&bson)?;
    binary::register_uuid(&bson, &binary)?;
    let classes = Object::new(ctx.clone())?;
    for name in [
        "ObjectId",
        "Long",
        "Timestamp",
        "Int32",
        "Double",
        "Decimal128",
        "Binary",
        "UUID",
        "MinKey",
        "MaxKey",
        "BSONRegExp",
        "BSONSymbol",
        "Code",
        "DBRef",
    ] {
        classes.set(name, bson.get::<_, Value>(name)?)?;
    }
    internals.set("bsonClasses", classes)?;
    internals.set("assertArgs", Function::new(ctx.clone(), assert_args)?)?;
    aliases::register(ctx, &bson)
}
