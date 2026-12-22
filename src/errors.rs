//! Shell error classes and translation of Rust driver errors.

use rquickjs::{
    function::{Rest, This},
    object::{Accessor, Property},
    Array, Atom, Coerced, Constructor, Ctx, Function, Object, Result, Value,
};

use crate::engine::msh;
use crate::js::argument;

macro_rules! regex {
    ($pattern:literal) => {{
        static REGEX: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pattern).expect("valid error pattern"));
        &*REGEX
    }};
}

pub(crate) mod driver;
pub mod format;

#[derive(Clone, Copy)]
enum Fields {
    Plain,
    Shell,
    Driver,
    Server,
    BulkWrite,
}

fn new_error<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>, name: &str, fields: Fields) -> Result<Object<'js>> {
    let message = argument(&ctx, &args, 0);
    let constructor: Constructor = msh(&ctx).get("errorConstructor")?;
    let error = constructor.construct::<_, Object>((message.clone(),))?;
    match fields {
        Fields::Plain => {}
        Fields::Shell => {
            let code = argument(&ctx, &args, 1);
            let metadata = argument(&ctx, &args, 2);
            error.set("name", name)?;
            error.set("code", code.clone())?;
            let scope = code.as_string().map(|text| text.to_string()).transpose()?;
            error.set("scope", scope.as_deref().and_then(|code| code.split_once('-').map(|(scope, _)| scope)))?;
            error.set("metadata", metadata)?;
            if code.get::<Coerced<bool>>()?.0 {
                let text = format!("[{}] {}", code.get::<Coerced<String>>()?.0, message.get::<Coerced<String>>()?.0);
                error.set("message", text)?;
            }
        }
        Fields::Driver | Fields::Server | Fields::BulkWrite => {
            let set: Constructor = ctx.globals().get("Set")?;
            error.set("errorLabelSet", set.construct::<_, Object>(())?)?;
            if matches!(fields, Fields::Server | Fields::BulkWrite) {
                let response = argument(&ctx, &args, 1);
                if let Some(response) = response.as_object().filter(|_| !response.is_function()) {
                    error.set("errorResponse", response.clone())?;
                    for entry in response.props::<Atom, Value>() {
                        let (key, value) = entry?;
                        match key.to_string()?.as_str() {
                            "errorLabels" | "errmsg" | "message" | "errorResponse" => {}
                            _ => error.set(key, value)?,
                        }
                    }
                    if let Some(labels) = response.get::<_, Value>("errorLabels")?.into_array() {
                        for label in labels.iter::<Value>() {
                            add_error_label(This(error.clone()), label?)?;
                        }
                    }
                }
            }
            if matches!(fields, Fields::BulkWrite) {
                if !error.get::<_, Value>("writeErrors")?.is_array() {
                    error.set("writeErrors", Array::new(ctx.clone())?)?;
                }
                error.set("result", argument(&ctx, &args, 2))?;
            }
        }
    }
    Ok(error)
}

fn define_class<'js>(
    ctx: &Ctx<'js>,
    classes: &Object<'js>,
    name: &'static str,
    base: &Object<'js>,
    fields: Fields,
) -> Result<Object<'js>> {
    let proto: Object = base.get("prototype")?;
    let proto = Object::new_proto(ctx.clone(), Some(&proto))?;
    proto.prop("name", Property::from(name).writable().configurable())?;
    let ctor = Constructor::new_prototype(ctx, proto.clone(), move |ctx, args| new_error(ctx, args, name, fields))?
        .into_inner()
        .with_name(name)?
        .with_length(1)?;
    ctor.set_prototype(Some(base))?;
    classes.set(name, ctor)?;
    Ok(proto)
}

fn error_labels<'js>(ctx: Ctx<'js>, This(error): This<Object<'js>>) -> Result<Array<'js>> {
    let array: Object = ctx.globals().get("Array")?;
    let from: Function = array.get("from")?;
    from.call((This(array), error.get::<_, Value>("errorLabelSet")?))
}

fn has_error_label<'js>(This(error): This<Object<'js>>, label: Value<'js>) -> Result<bool> {
    let labels: Object = error.get("errorLabelSet")?;
    labels.get::<_, Function>("has")?.call((This(labels), label))
}

fn add_error_label<'js>(This(error): This<Object<'js>>, label: Value<'js>) -> Result<()> {
    let labels: Object = error.get("errorLabelSet")?;
    labels.get::<_, Function>("add")?.call((This(labels), label))
}

pub(crate) fn check_single_write(reply: &Object<'_>) -> Result<()> {
    use crate::js::{assign, truthy};
    let ctx = reply.ctx();
    let errors: Value = reply.get("writeErrors")?;
    if let Some(errors) = errors.as_array().filter(|errors| !errors.is_empty()) {
        let first: Object = errors.get(0)?;
        let error = construct(ctx, "MongoServerError", (first.get::<_, Value>("errmsg")?, first))?;
        return Err(ctx.throw(error.into_value()));
    }
    let concern: Value = reply.get("writeConcernError")?;
    if truthy(&concern)? {
        let details = assign(ctx, (Object::new(ctx.clone())?, reply.clone(), concern.clone()))?;
        let message: Value = match concern.as_object() {
            Some(concern) => concern.get("errmsg")?,
            None => Value::new_undefined(ctx.clone()),
        };
        let error = write_concern(ctx, message, details, || Ok(reply.clone()))?;
        return Err(ctx.throw(error.into_value()));
    }
    Ok(())
}

pub(crate) fn write_concern<'js, T: rquickjs::IntoJs<'js>>(
    ctx: &Ctx<'js>,
    message: impl rquickjs::IntoJs<'js>,
    response: impl rquickjs::IntoJs<'js>,
    result: impl FnOnce() -> Result<T>,
) -> Result<Object<'js>> {
    let error = construct(ctx, "MongoWriteConcernError", (message, response))?;
    error.set("result", result()?)?;
    Ok(error)
}

/// Test a server code name on a caught JavaScript value. Other thrown values
/// have no server code and must follow the caller's ordinary error path.
pub(crate) fn has_code_name(value: &Value<'_>, expected: &str) -> Result<bool> {
    let Some(error) = value.as_object() else { return Ok(false) };
    Ok(error.get::<_, Option<String>>("codeName")?.as_deref() == Some(expected))
}

pub fn construct<'js>(ctx: &Ctx<'js>, name: &str, args: impl rquickjs::function::IntoArgs<'js>) -> Result<Object<'js>> {
    let errors: Object = msh(ctx).get("errors")?;
    errors.get::<_, Constructor>(name)?.construct(args)
}

pub(crate) fn raise<'js>(ctx: &Ctx<'js>, name: &str, args: impl rquickjs::function::IntoArgs<'js>) -> rquickjs::Error {
    match construct(ctx, name, args) {
        Ok(error) => ctx.throw(error.into_value()),
        Err(error) => error,
    }
}

pub(crate) fn invalid(ctx: &Ctx<'_>, message: impl Into<String>) -> rquickjs::Error {
    raise(ctx, "MongoshInvalidInputError", (message.into(), "COMMON-10001"))
}

pub(crate) fn missing_argument(ctx: &Ctx<'_>, class: &str, method: &str, index: usize) -> rquickjs::Error {
    invalid(ctx, format!("Missing required argument at position {index} ({class}.{method})"))
}

pub(crate) fn require_arguments(
    ctx: &Ctx<'_>,
    args: &[Value<'_>],
    class: &str,
    method: &str,
    count: usize,
) -> Result<()> {
    for index in 0..count {
        if args.get(index).is_none_or(Value::is_undefined) {
            return Err(missing_argument(ctx, class, method, index));
        }
    }
    Ok(())
}

pub(crate) fn required_first<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
    class: &str,
    method: &str,
) -> Result<Value<'js>> {
    require_arguments(ctx, args, class, method, 1)?;
    Ok(argument(ctx, args, 0))
}

pub fn interrupted(ctx: Ctx<'_>) -> Result<Object<'_>> {
    construct(&ctx, "MongoshInterruptedError", ("execution was interrupted",))
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    let builtin: Object = ctx.globals().get("Error")?;
    internals.prop("errorConstructor", Property::from(builtin.clone()))?;
    let classes = Object::new(ctx.clone())?;
    define_class(ctx, &classes, "MongoshBaseError", &builtin, Fields::Shell)?;
    let shell_base: Object = classes.get("MongoshBaseError")?;
    for name in [
        "MongoshInvalidInputError",
        "MongoshRuntimeError",
        "MongoshInternalError",
        "MongoshUnimplementedError",
        "MongoshDeprecatedError",
        "MongoshCommandFailed",
        "MongoshWarning",
    ] {
        define_class(ctx, &classes, name, &shell_base, Fields::Shell)?;
    }
    define_class(ctx, &classes, "MongoshInterruptedError", &builtin, Fields::Plain)?;
    let mongo = define_class(ctx, &classes, "MongoError", &builtin, Fields::Driver)?;
    mongo.prop(
        "errmsg",
        Accessor::from(|This(object): This<Object<'js>>| object.get::<_, Value>("message")).configurable(),
    )?;
    mongo.prop("errorLabels", Accessor::from(error_labels).configurable())?;
    mongo.prop(
        "hasErrorLabel",
        Property::from(Function::new(ctx.clone(), has_error_label)?.with_name("hasErrorLabel")?)
            .writable()
            .configurable(),
    )?;
    mongo.prop(
        "addErrorLabel",
        Property::from(Function::new(ctx.clone(), add_error_label)?.with_name("addErrorLabel")?)
            .writable()
            .configurable(),
    )?;

    for (name, base, fields) in [
        ("MongoDriverError", "MongoError", Fields::Driver),
        ("MongoAPIError", "MongoDriverError", Fields::Driver),
        ("MongoRuntimeError", "MongoDriverError", Fields::Driver),
        ("MongoInvalidArgumentError", "MongoAPIError", Fields::Driver),
        ("MongoCursorExhaustedError", "MongoAPIError", Fields::Driver),
        ("MongoClientClosedError", "MongoAPIError", Fields::Driver),
        ("MongoCursorInUseError", "MongoAPIError", Fields::Driver),
        ("MongoBatchReExecutionError", "MongoAPIError", Fields::Driver),
        ("MongoNotConnectedError", "MongoAPIError", Fields::Driver),
        ("MongoExpiredSessionError", "MongoAPIError", Fields::Driver),
        ("MongoCompatibilityError", "MongoAPIError", Fields::Driver),
        ("MongoTransactionError", "MongoAPIError", Fields::Driver),
        ("MongoParseError", "MongoDriverError", Fields::Driver),
        ("MongoNetworkError", "MongoError", Fields::Driver),
        ("MongoNetworkTimeoutError", "MongoNetworkError", Fields::Driver),
        ("MongoServerSelectionError", "MongoError", Fields::Driver),
        ("MongoServerError", "MongoError", Fields::Server),
        ("MongoWriteConcernError", "MongoServerError", Fields::Server),
        ("MongoBulkWriteError", "MongoServerError", Fields::BulkWrite),
        ("MongoClientBulkWriteError", "MongoServerError", Fields::Server),
        ("MongoClientBulkWriteExecutionError", "MongoRuntimeError", Fields::Driver),
    ] {
        define_class(ctx, &classes, name, &classes.get(base)?, fields)?;
    }
    let bulk: Object = classes.get::<_, Object>("MongoBulkWriteError")?.get("prototype")?;
    for key in [
        "insertedCount",
        "matchedCount",
        "modifiedCount",
        "deletedCount",
        "upsertedCount",
        "insertedIds",
        "upsertedIds",
    ] {
        bulk.prop(
            key,
            Accessor::from(move |ctx: Ctx<'js>, This(object): This<Object<'js>>| {
                let result: Value = object.get("result")?;
                if let Some(result) = result.as_object() {
                    result.get::<_, Value>(key)
                } else {
                    Ok(Value::new_undefined(ctx))
                }
            })
            .configurable(),
        )?;
    }
    internals.set("errors", classes)?;
    format::register(ctx)
}
