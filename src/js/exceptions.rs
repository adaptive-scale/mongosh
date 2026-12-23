//! Exceptions that move between Rust and JavaScript.

use std::fmt::Display;

use rquickjs::{Ctx, Error, Exception, Result, Value};

/// Take the pending exception off the context as a JS value.
pub(crate) fn thrown_value<'js>(ctx: &Ctx<'js>, error: Error) -> Value<'js> {
    if error.is_exception() {
        return ctx.catch();
    }
    match Exception::from_message(ctx.clone(), &error.to_string()) {
        Ok(exception) => exception.into_object().into_value(),
        Err(_) => Value::new_undefined(ctx.clone()),
    }
}

/// The result of an operation that a script can make fail, or None if it threw.
pub(crate) fn unless_thrown<T>(ctx: &Ctx<'_>, result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(Error::Exception) => {
            ctx.catch();
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// The result of an operation whose failure does not matter.
pub(crate) fn if_ok<T>(ctx: &Ctx<'_>, result: Result<T>) -> Option<T> {
    unless_thrown(ctx, result).ok().flatten()
}

/// Throw an `Error` with the message of a Rust error.
pub(crate) fn throw_error(ctx: &Ctx<'_>, error: impl Display) -> Error {
    Exception::throw_message(ctx, &error.to_string())
}

/// Throw a `RangeError` with the message of a Rust error.
pub(crate) fn throw_range_error(ctx: &Ctx<'_>, error: impl Display) -> Error {
    Exception::throw_range(ctx, &error.to_string())
}
