//! BSON values exposed by QuickJS, backed by the MongoDB Rust driver's BSON types.

use rquickjs::{
    function::IntoJsFunc,
    object::{Accessor, Property},
    Coerced, Constructor, Ctx, Error, Function, Object, Result, Symbol, TypedArray, Value,
};

use crate::js::{argument, call, method, nullish, typeof_name};
use crate::{engine::msh, errors::invalid as invalid_input};

mod aliases;
pub(crate) mod binary;
mod buffer;
mod kind;
pub(crate) mod long;
pub(crate) mod scalars;
pub(crate) mod timestamp;

pub(crate) use kind::Kind;

pub(crate) const BSON_MAJOR_VERSION: i32 = 7;

pub fn constructor<'js>(ctx: &Ctx<'js>, name: &str) -> Result<Constructor<'js>> {
    msh(ctx).get::<_, Object>("bson")?.get(name)
}

pub(crate) fn assert_arg<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    expected: &[&str],
    index: usize,
    api: &str,
) -> Result<()> {
    let js = typeof_name(value);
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

pub fn bson_error(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    bson_error_named(ctx, "BSONError", message.into())
}

pub(crate) fn bson_version_error(ctx: &Ctx<'_>) -> Error {
    bson_error_named(
        ctx,
        "BSONVersionError",
        format!("Unsupported BSON version, bson types must be from bson {BSON_MAJOR_VERSION}.x.x"),
    )
}

fn bson_error_named(ctx: &Ctx<'_>, name: &str, message: String) -> Error {
    match constructor(ctx, name).and_then(|ctor| ctor.construct::<_, Value>((message,))) {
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
    let constructor = crate::js::constructor(prototype, name, length, construct)?.into_inner();
    bson.set(name, constructor.clone())?;
    Ok(constructor)
}

fn describe<'js, P, F>(prototype: &Object<'js>, kind: &'static str, inspect: F) -> Result<()>
where
    F: IntoJsFunc<'js, P> + 'js,
{
    let ctx = prototype.ctx();
    prototype.prop("_bsontype", Accessor::from(move || kind).configurable())?;

    let custom: Symbol = crate::js::ShellSymbol::Inspect.get(ctx)?;
    let func = Function::new(ctx.clone(), inspect)?.with_length(2)?;
    prototype.prop(custom, Property::from(func.clone()).writable().configurable())?;
    prototype.prop("inspect", Property::from(func).writable().configurable())
}

fn create_error<'js>(ctx: Ctx<'js>, message: rquickjs::function::Opt<Value<'js>>) -> Result<Object<'js>> {
    let error: Constructor = ctx.globals().get("Error")?;
    error.construct((message.0.unwrap_or_else(|| Value::new_undefined(ctx)),))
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
    buffer::register(&bson)?;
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
    let version_error = Object::new_proto(ctx.clone(), Some(&ctor.get("prototype")?))?;
    version_error.prop("name", Accessor::from(|| "BSONVersionError").configurable())?;
    class(&bson, "BSONVersionError", 0, version_error, create_error)?.set_prototype(Some(&ctor))?;

    scalars::register(&bson)?;
    let long = long::register_long(&bson)?;
    timestamp::register(&bson, &long)?;
    let binary = binary::register_binary(&bson)?;
    binary::register_uuid(&bson, &binary)?;
    let symbol: Symbol = call(&ctx.globals().get("Symbol")?, "for", ("@@mdb.bson.version",))?;
    internals.prop("bsonVersionSymbol", Property::from(symbol.clone()))?;
    let base = Object::new(ctx.clone())?;
    base.prop(symbol, Accessor::from(|| BSON_MAJOR_VERSION).configurable())?;
    let object_prototype: Object = ctx.globals().get::<_, Object>("Object")?.get("prototype")?;
    let classes = Object::new(ctx.clone())?;
    for &kind in Kind::ALL {
        let name = kind.name();
        let constructor: Object = bson.get(name)?;
        let prototype: Object = constructor.get("prototype")?;
        if prototype.get_prototype().as_ref() == Some(&object_prototype) {
            prototype.set_prototype(Some(&base))?;
        }
        classes.set(name, constructor)?;
    }
    internals.set("bsonClasses", classes)?;
    aliases::register(ctx, &bson)
}
