//! BSON values exposed by QuickJS, backed by the MongoDB Rust driver's BSON types.

use rquickjs::{
    function::{IntoJsFunc, This},
    object::{Accessor, Property},
    Coerced, Constructor, Ctx, Error, Function, Object, Result, Symbol, TypedArray, Value,
};

use crate::{
    bson_kind::Kind,
    js::{call, install, js_state, method, nullish, object, state, typeof_name, Builtin, ShellSymbol},
};

mod aliases;
pub(crate) mod binary;
pub(crate) mod buffer;
pub(crate) mod long;
pub(crate) mod scalars;
pub(crate) mod timestamp;

pub(crate) use aliases::{alias, DOCUMENTED_GLOBALS};

pub(crate) const BSON_MAJOR_VERSION: i32 = 7;

pub(crate) fn constructor<'js>(ctx: &Ctx<'js>, name: &str) -> Result<Constructor<'js>> {
    state::<BsonState>(ctx).library.get(name)
}

pub(crate) fn bson_error(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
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
            let options = object!(ctx; "colors" => true);
            options.into_value()
        } else {
            Value::new_undefined(ctx.clone())
        }
    } else {
        Value::new_undefined(ctx.clone())
    };
    crate::inspect::function(ctx).call((value, options))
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
    Builtin::String.get::<Function>(ctx)?.call((value,))
}

/// Make a property available under a second name.
fn alias_property<'js>(prototype: &Object<'js>, alias: &str, name: &'static str) -> Result<()> {
    let accessor = Accessor::from(move |This(object): This<Object<'js>>| object.get::<_, Value>(name))
        .set(move |This(object): This<Object<'js>>, value: Value<'js>| object.set(name, value))
        .configurable();
    prototype.prop(alias, accessor)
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

    let custom: Symbol = ShellSymbol::Inspect.get(ctx);
    let func = Function::new(ctx.clone(), inspect)?.with_length(2)?;
    prototype.prop(custom, Property::from(func.clone()).writable().configurable())?;
    prototype.prop("inspect", Property::from(func).writable().configurable())
}

fn create_error<'js>(ctx: Ctx<'js>, message: rquickjs::function::Opt<Value<'js>>) -> Result<Object<'js>> {
    let error: Constructor = Builtin::Error.get(&ctx)?;
    error.construct((message.0.unwrap_or_else(|| Value::new_undefined(ctx)),))
}

pub(crate) fn object_id_from_bytes<'js>(ctx: &Ctx<'js>, bytes: &[u8]) -> Result<Value<'js>> {
    let prototype: Object = constructor(ctx, "ObjectId")?.get("prototype")?;
    let oid = Object::new_proto(ctx.clone(), Some(&prototype))?;
    oid.set("buffer", TypedArray::new_copy(ctx.clone(), bytes)?)?;
    Ok(oid.into_value())
}

struct BsonState<'js> {
    /// Every class and error of the BSON library, by name.
    library: Object<'js>,
    /// The classes of BSON values.
    values: Object<'js>,
    version: Symbol<'js>,
    iso_date: Function<'js>,
    object_ids: scalars::object_id::HexCache<'js>,
}

js_state!(BsonState);

/// Every class of the BSON library, by name.
pub(crate) fn library<'js>(ctx: &Ctx<'js>) -> Object<'js> {
    state::<BsonState>(ctx).library.clone()
}

/// The classes of BSON values, by name.
pub(crate) fn value_classes<'js>(ctx: &Ctx<'js>) -> Object<'js> {
    state::<BsonState>(ctx).values.clone()
}

/// The symbol that marks a value with the version of its BSON library.
pub(crate) fn version_symbol<'js>(ctx: &Ctx<'js>) -> Symbol<'js> {
    state::<BsonState>(ctx).version.clone()
}

/// Document the value classes and the globals that share their help.
pub(crate) fn register_help<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let classes = value_classes(ctx);
    for entry in classes.props::<String, Object>() {
        let (name, class) = entry?;
        let spec = object!(ctx; "help" => format!("The {name} BSON Class"), "docs" => format!("https://mongodb.github.io/node-mongodb-native/Next/classes/BSON.{name}.html"));
        let help = crate::help::ready(ctx, spec)?;
        class.prop("help", Property::from(help.clone()).writable().configurable())?;
        class.get::<_, Object>("prototype")?.prop("help", Property::from(help).writable().configurable())?;
    }
    for (alias, name) in DOCUMENTED_GLOBALS {
        let help: Function = classes.get::<_, Object>(name)?.get("help")?;
        ctx.globals().get::<_, Object>(alias)?.prop("help", Property::from(help).writable().configurable())?;
    }
    Ok(())
}

pub(crate) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let bson = Object::new(ctx.clone())?;
    let classes = Object::new(ctx.clone())?;
    let symbol: Symbol = call(&Builtin::Symbol.get(ctx)?, "for", ("@@mdb.bson.version",))?;
    // Classes look each other up here while they are registered below.
    let state = BsonState {
        library: bson.clone(),
        values: classes.clone(),
        version: symbol.clone(),
        iso_date: scalars::iso_date(ctx)?,
        object_ids: scalars::object_id::HexCache::new(ctx)?,
    };
    install(ctx, state)?;
    buffer::register(&bson)?;
    let error: Object = Builtin::Error.get(ctx)?;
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
    let base = Object::new(ctx.clone())?;
    base.prop(symbol.clone(), Accessor::from(|| BSON_MAJOR_VERSION).configurable())?;
    let object_prototype: Object = Builtin::Object.get::<Object>(ctx)?.get("prototype")?;
    for &kind in Kind::ALL {
        let name = kind.name();
        let constructor: Object = bson.get(name)?;
        let prototype: Object = constructor.get("prototype")?;
        if prototype.get_prototype().as_ref() == Some(&object_prototype) {
            prototype.set_prototype(Some(&base))?;
        }
        classes.set(name, constructor)?;
    }
    aliases::register(ctx, &bson)
}
