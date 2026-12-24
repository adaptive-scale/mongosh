//! Shell API argument signatures and their JavaScript diagnostics.

use rquickjs::{Ctx, Result, Value};

use super::invalid;
use crate::{
    bson_kind::Kind,
    js::{argument, typeof_name},
};

pub(crate) fn missing_argument(ctx: &Ctx<'_>, index: usize, api: &str) -> rquickjs::Error {
    argument_error(ctx, api, format!("Missing required argument at position {index}"))
}

fn argument_error(ctx: &Ctx<'_>, api: &str, mut message: String) -> rquickjs::Error {
    if !api.is_empty() {
        message.push_str(" (");
        message.push_str(api);
        message.push(')');
    }
    invalid(ctx, message)
}

#[derive(Clone, Copy)]
pub(crate) enum ArgumentType {
    /// Any value except undefined.
    Any,
    Boolean,
    Function,
    Number,
    Object,
    String,
    Undefined,
    Bson(Kind),
}

impl ArgumentType {
    fn name(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Boolean => "boolean",
            Self::Function => "function",
            Self::Number => "number",
            Self::Object => "object",
            Self::String => "string",
            Self::Undefined => "undefined",
            Self::Bson(kind) => kind.name(),
        }
    }
}

/// The accepted types of each positional argument.
pub(crate) type Signature = [&'static [ArgumentType]];

pub(crate) fn validate_arguments<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
    signature: &Signature,
    api: &str,
) -> Result<()> {
    for (index, expected) in signature.iter().enumerate() {
        validate_argument(&argument(ctx, args, index), expected, index, api)?;
    }
    Ok(())
}

/// Validate before coercion. An empty API name omits the method suffix in diagnostics.
pub(crate) fn validate_argument(value: &Value<'_>, expected: &[ArgumentType], index: usize, api: &str) -> Result<()> {
    let actual = typeof_name(value);
    if expected.iter().any(|kind| !matches!(kind, ArgumentType::Bson(_)) && kind.name() == actual) {
        return Ok(());
    }
    let ctx = value.ctx();
    if value.is_undefined() {
        return Err(missing_argument(ctx, index, api));
    }
    if expected.iter().any(|kind| matches!(kind, ArgumentType::Any)) {
        return Ok(());
    }
    // Read a BSON tag only when the signature accepts a BSON wrapper.
    if expected.iter().any(|kind| matches!(kind, ArgumentType::Bson(_))) {
        if let Some(object) = value.as_object().filter(|_| !value.is_function()) {
            if let Some(tag) = object.get::<_, Value>("_bsontype")?.as_string() {
                let tag = tag.to_string()?;
                if expected.iter().any(|kind| matches!(kind, ArgumentType::Bson(kind) if kind.name() == tag.as_str())) {
                    return Ok(());
                }
            }
        }
    }
    let types = expected
        .iter()
        .filter(|kind| !matches!(kind, ArgumentType::Undefined))
        .map(|kind| kind.name())
        .collect::<Vec<_>>()
        .join(" or ");
    Err(argument_error(ctx, api, format!("Argument at position {index} must be of type {types}, got {actual} instead")))
}

/// Report a property access on a nullish value with the shell's JavaScript diagnostic.
pub(crate) fn nullish_property(value: &Value<'_>, property: &str) -> rquickjs::Error {
    let receiver = if value.is_null() { "null" } else { "undefined" };
    rquickjs::Exception::throw_type(
        value.ctx(),
        &format!("Cannot read properties of {receiver} (reading '{property}')"),
    )
}

/// Reject a value that lacks a property: a null value, or one without the
/// method that `otherwise` names.
pub(crate) fn unreadable(value: &Value<'_>, property: &str, otherwise: &str) -> rquickjs::Error {
    if crate::js::nullish(value) {
        nullish_property(value, property)
    } else {
        rquickjs::Exception::throw_type(value.ctx(), otherwise)
    }
}

/// Reject a call that leaves out one of the leading arguments of a method.
pub(crate) fn required(method: &str, arguments: &[&Value<'_>]) -> Result<()> {
    match arguments.iter().position(|argument| argument.is_undefined()) {
        Some(index) => Err(missing_argument(arguments[index].ctx(), index, method)),
        None => Ok(()),
    }
}
