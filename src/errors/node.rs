//! Errors with the codes and messages of Node.js.

use rquickjs::{Ctx, Error, Function, Object, Result, Value};

use crate::js::{object, typeof_name, Builtin};

/// Throw an error of a built-in class with a code of Node.js.
pub(crate) fn node_error(ctx: &Ctx<'_>, class: Builtin, code: &str, message: &str) -> Error {
    let create = || -> Result<Object> {
        let error: Object = class.construct(ctx, (message,))?;
        error.set("code", code)?;
        Ok(error)
    };
    create().map_or_else(|error| error, |error| ctx.throw(error.into_value()))
}

/// Throw the error for an argument of the wrong type. `expected` says what it must be.
pub(crate) fn invalid_argument_type<'js>(ctx: &Ctx<'js>, expected: &str, value: Value<'js>) -> Error {
    match received(ctx, value) {
        Ok(received) => {
            let message = format!("{expected}. Received {received}");
            node_error(ctx, Builtin::TypeError, "ERR_INVALID_ARG_TYPE", &message)
        }
        Err(error) => error,
    }
}

/// Describe a value as `determineSpecificType` in Node.js does.
fn received<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<String> {
    if value.is_null() || value.is_undefined() {
        return Ok(value.type_name().to_owned());
    }
    if let Some(function) = value.as_function() {
        let name: Option<String> = function.get("name")?;
        return Ok(format!("function {}", name.unwrap_or_default()));
    }
    let inspect: Function = crate::inspect::function(ctx);
    if let Some(object) = value.as_object() {
        let constructor: Value = object.get("constructor")?;
        let name = constructor.as_object().map(|constructor| constructor.get::<_, Value>("name")).transpose()?;
        return match name.and_then(Value::into_string) {
            Some(name) => Ok(format!("an instance of {}", name.to_string()?)),
            None => inspect.call((value, object!(ctx; "depth" => -1))),
        };
    }
    let kind = typeof_name(&value);
    let mut shown: String = inspect.call((value,))?;
    if kind == "string" && shown.chars().count() > 28 {
        let quote = shown.chars().next().unwrap_or('\'');
        shown = shown.chars().take(26).chain("...".chars()).chain([quote]).collect();
    }
    Ok(format!("type {kind} ({shown})"))
}
