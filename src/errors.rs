//! Shell error classes and argument validation.

use rquickjs::{
    function::{IntoArgs, Rest, This},
    object::{Accessor, Property},
    Array, Atom, Coerced, Constructor, Ctx, Error, Function, Object, Result, Value,
};

use crate::js::{argument as js_argument, install, js_state, state, Builtin};

mod arguments;
mod class;
mod node;

pub(crate) use arguments::{
    missing_argument, nullish_property, require_arguments, required_first, unreadable, validate_argument,
    validate_arguments, ArgumentType, Signature,
};

pub(crate) use class::{ErrorClass, ErrorCode};
pub(crate) use node::{invalid_argument_type, node_error};

#[derive(Clone, Copy)]
enum Fields {
    Plain,
    Shell,
    Driver,
    Server,
    BulkWrite,
}

fn new_error<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>, name: &str, fields: Fields) -> Result<Object<'js>> {
    let message = js_argument(&ctx, &args, 0);
    let constructor: Constructor = Builtin::Error.get(&ctx)?;
    let error = constructor.construct::<_, Object>((message.clone(),))?;
    match fields {
        Fields::Plain => {}
        Fields::Shell => {
            let code = js_argument(&ctx, &args, 1);
            let metadata = js_argument(&ctx, &args, 2);
            error.set("name", name)?;
            error.set("code", code.clone())?;
            let scope = code.as_string().map(rquickjs::String::to_string).transpose()?;
            error.set("scope", scope.as_deref().and_then(|code| code.split_once('-').map(|(scope, _)| scope)))?;
            error.set("metadata", metadata)?;
            if code.get::<Coerced<bool>>()?.0 {
                let text = format!("[{}] {}", code.get::<Coerced<String>>()?.0, message.get::<Coerced<String>>()?.0);
                error.set("message", text)?;
            }
        }
        Fields::Driver | Fields::Server | Fields::BulkWrite => {
            let set: Constructor = Builtin::Set.get(&ctx)?;
            error.set("errorLabelSet", set.construct::<_, Object>(())?)?;
            if matches!(fields, Fields::Server | Fields::BulkWrite) {
                let response = js_argument(&ctx, &args, 1);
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
                error.set("result", js_argument(&ctx, &args, 2))?;
            }
        }
    }
    Ok(error)
}

fn define_class<'js>(
    ctx: &Ctx<'js>,
    classes: &Object<'js>,
    class: ErrorClass,
    base: &Object<'js>,
    fields: Fields,
) -> Result<()> {
    let name = class.name();
    let proto: Object = base.get("prototype")?;
    let proto = Object::new_proto(ctx.clone(), Some(&proto))?;
    proto.prop("name", Property::from(name).writable().configurable())?;
    let ctor = Constructor::new_prototype(ctx, proto.clone(), move |ctx, args| new_error(ctx, args, name, fields))?
        .into_inner()
        .with_name(name)?
        .with_length(1)?;
    ctor.set_prototype(Some(base))?;
    classes.set(name, ctor)
}

fn error_labels<'js>(ctx: Ctx<'js>, This(error): This<Object<'js>>) -> Result<Array<'js>> {
    let array: Object = Builtin::Array.get(&ctx)?;
    let from: Function = array.get("from")?;
    from.call((This(array), error.get::<_, Value>("errorLabelSet")?))
}

fn has_error_label<'js>(This(error): This<Object<'js>>, label: Value<'js>) -> Result<bool> {
    let labels: Object = error.get("errorLabelSet")?;
    labels.get::<_, Function>("has")?.call((This(labels), label))
}

pub(crate) fn add_error_label<'js>(This(error): This<Object<'js>>, label: Value<'js>) -> Result<()> {
    let labels: Object = error.get("errorLabelSet")?;
    labels.get::<_, Function>("add")?.call((This(labels), label))
}

pub(crate) fn check_write_errors(reply: &Object<'_>) -> Result<()> {
    let ctx = reply.ctx();
    let errors: Value = reply.get("writeErrors")?;
    if let Some(errors) = errors.as_array().filter(|errors| !errors.is_empty()) {
        let first: Object = errors.get(0)?;
        let error = construct(ctx, ErrorClass::MongoServerError, (first.get::<_, Value>("errmsg")?, first))?;
        return Err(ctx.throw(error.into_value()));
    }
    Ok(())
}

/// The code of a pipeline with a stage that the server does not know.
pub(crate) const UNRECOGNIZED_STAGE: i32 = 40324;

pub(crate) fn has_code(value: &Value<'_>, expected: i32) -> Result<bool> {
    let Some(error) = value.as_object() else { return Ok(false) };
    Ok(error.get::<_, Value>("code")?.as_number() == Some(f64::from(expected)))
}

/// Test a server code name on a caught JavaScript value. Other thrown values
/// have no server code and must follow the caller's ordinary error path.
pub(crate) fn has_code_name(value: &Value<'_>, expected: &str) -> Result<bool> {
    let Some(error) = value.as_object() else { return Ok(false) };
    Ok(error.get::<_, Option<String>>("codeName")?.as_deref() == Some(expected))
}

pub(crate) fn construct<'js>(ctx: &Ctx<'js>, class: ErrorClass, args: impl IntoArgs<'js>) -> Result<Object<'js>> {
    constructor(ctx, class)?.construct(args)
}

pub(crate) fn constructor<'js>(ctx: &Ctx<'js>, class: ErrorClass) -> Result<Constructor<'js>> {
    state::<ErrorState>(ctx).classes.get(class.name())
}

pub(crate) fn is_instance(value: &Value<'_>, class: ErrorClass) -> Result<bool> {
    let Some(object) = value.as_object() else { return Ok(false) };
    Ok(object.is_instance_of(constructor(value.ctx(), class)?))
}

/// Throw an error with the arguments of its JavaScript constructor.
pub(crate) fn raise<'js>(ctx: &Ctx<'js>, class: ErrorClass, args: impl IntoArgs<'js>) -> Error {
    match construct(ctx, class, args) {
        Ok(error) => ctx.throw(error.into_value()),
        Err(error) => error,
    }
}

/// Throw an error that has only a message.
pub(crate) fn thrown(ctx: &Ctx<'_>, class: ErrorClass, message: impl Into<String>) -> Error {
    raise(ctx, class, (message.into(),))
}

/// Throw a shell error with a code.
pub(crate) fn coded(ctx: &Ctx<'_>, class: ErrorClass, code: ErrorCode, message: impl Into<String>) -> Error {
    raise(ctx, class, (message.into(), code.as_str()))
}

/// Throw the shell's error for invalid input.
pub(crate) fn invalid(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    coded(ctx, ErrorClass::MongoshInvalidInputError, ErrorCode::InvalidArgument, message)
}

/// Throw the error for a method that no longer exists.
pub(crate) fn deprecated(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    coded(ctx, ErrorClass::MongoshDeprecatedError, ErrorCode::Deprecated, message)
}

/// Throw the error for something that the shell does not do.
pub(crate) fn unimplemented(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    coded(ctx, ErrorClass::MongoshUnimplementedError, ErrorCode::NotImplemented, message)
}

/// Throw the error for a command that did not have the wanted result.
pub(crate) fn failed(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    coded(ctx, ErrorClass::MongoshRuntimeError, ErrorCode::CommandFailed, message)
}

/// Throw the error for information that the server does not give.
pub(crate) fn unavailable(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    coded(ctx, ErrorClass::MongoshRuntimeError, ErrorCode::NotConnected, message)
}

/// Throw the driver's error for an invalid argument.
pub(crate) fn argument(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    thrown(ctx, ErrorClass::MongoInvalidArgumentError, message)
}

pub(crate) fn interrupted(ctx: Ctx<'_>) -> Result<Object<'_>> {
    construct(&ctx, ErrorClass::MongoshInterruptedError, ("execution was interrupted",))
}

struct ErrorState<'js> {
    classes: Object<'js>,
}

js_state!(ErrorState);

pub(crate) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let builtin: Object = Builtin::Error.get(ctx)?;
    let classes = Object::new(ctx.clone())?;
    for &(class, base, fields) in class::CLASSES {
        let base = if base == "Error" { builtin.clone() } else { classes.get(base)? };
        define_class(ctx, &classes, class, &base, fields)?;
    }
    let mongo: Object = classes.get::<_, Object>(ErrorClass::MongoError.name())?.get("prototype")?;
    mongo.prop(
        "errmsg",
        Accessor::from(|This(object): This<Object<'js>>| object.get::<_, Value>("message")).configurable(),
    )?;
    mongo.prop("errorLabels", Accessor::from(error_labels).configurable())?;
    for (name, method) in [
        ("hasErrorLabel", Function::new(ctx.clone(), has_error_label)?),
        ("addErrorLabel", Function::new(ctx.clone(), add_error_label)?),
    ] {
        mongo.prop(name, Property::from(method.with_name(name)?).writable().configurable())?;
    }

    let bulk: Object = classes.get::<_, Object>(ErrorClass::MongoBulkWriteError.name())?.get("prototype")?;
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
    install(ctx, ErrorState { classes })
}
