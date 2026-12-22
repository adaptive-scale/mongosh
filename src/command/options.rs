//! Operation options, read the way the reference driver reads them.
//!
//! The driver tests an option before it writes the command field and leaves the
//! field out when the test fails. Each command declares the tests for its
//! fields as data. Options that every operation shares are resolved together.

use std::time::Duration;

use rquickjs::{function::Rest, Atom, Coerced, Ctx, Error, Exception, Object, Result, Value};

use crate::{
    convert::Decoding,
    errors,
    js::{nullish, object, property, truthy},
    mongo::preferences::normalize_read_preference,
};

/// The test an option value must pass to reach the server.
#[derive(Clone, Copy)]
pub(crate) enum Accept {
    Defined,
    NotNull,
    Truthy,
    Object,
    Number,
    Boolean,
    True,
}

impl Accept {
    fn allows(self, value: &Value<'_>) -> Result<bool> {
        Ok(match self {
            Self::Defined => !value.is_undefined(),
            Self::NotNull => !nullish(value),
            Self::Truthy => truthy(value)?,
            Self::Object => value.is_object() && !value.is_function(),
            Self::Number => value.is_number(),
            Self::Boolean => value.is_bool(),
            Self::True => value.as_bool() == Some(true),
        })
    }
}

/// Command fields in wire order, each named after its option.
pub(crate) type Fields = [(&'static str, Accept)];

/// Copy the options that the driver sends for a command.
pub(crate) fn wire_fields<'js>(ctx: &Ctx<'js>, options: &Value<'js>, fields: &Fields) -> Result<Object<'js>> {
    let wire = Object::new(ctx.clone())?;
    if let Some(options) = options.as_object().filter(|_| !options.is_function()) {
        for &(name, accept) in fields {
            let value: Value = options.get(name)?;
            if accept.allows(&value)? {
                wire.set(name, value)?;
            }
        }
    }
    Ok(wire)
}

/// A read preference given with one operation.
pub(crate) enum ReadPreference<'js> {
    Inherited,
    Explicit(Object<'js>),
    /// A value without a mode. Commands reject it and cursors read from the primary.
    Unrecognized,
}

impl<'js> ReadPreference<'js> {
    pub(crate) fn from_options(options: &Value<'js>) -> Result<Self> {
        let ctx = options.ctx();
        let preference: Value = property(options, "readPreference")?;
        if nullish(&preference) {
            return Ok(Self::Inherited);
        }
        let mode = if preference.is_string() {
            preference.clone()
        } else {
            let mode: Value = property(&preference, "mode")?;
            if truthy(&mode)? {
                mode
            } else {
                property(&preference, "preference")?
            }
        };
        if !mode.is_string() {
            return Ok(Self::Unrecognized);
        }
        let mut tags: Value = property(&preference, "tags")?;
        if nullish(&tags) {
            tags = property(options, "readPreferenceTags")?;
        }
        let staleness = if preference.is_string() { options } else { &preference };
        let input = object!(ctx; "mode" => mode, "tags" => tags,
            "maxStalenessSeconds" => property::<Value>(staleness, "maxStalenessSeconds")?,
            "hedge" => property::<Value>(options, "hedge")?);
        normalize_read_preference(ctx.clone(), Rest(vec![input.into_value()])).map(Self::Explicit)
    }

    /// The explicit preference for a command. None leaves the connection's in place.
    pub(crate) fn for_command(self, ctx: &Ctx<'js>) -> Result<Option<Value<'js>>> {
        match self {
            Self::Inherited => Ok(None),
            Self::Explicit(preference) => Ok(Some(preference.into_value())),
            Self::Unrecognized => {
                Err(argument_error(ctx, "Option \"readPreference\" must be a ReadPreference instance"))
            }
        }
    }

    pub(crate) fn for_cursor(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        Ok(match self {
            Self::Inherited => Value::new_undefined(ctx.clone()),
            Self::Explicit(preference) => preference.into_value(),
            Self::Unrecognized => object!(ctx; "mode" => "primary").into_value(),
        })
    }
}

/// How an operation runs and how its reply is decoded.
#[derive(Clone, Copy, Default)]
pub(crate) struct Execution {
    pub decoding: Decoding,
    pub timeout: Option<Duration>,
}

impl Execution {
    /// The options a cursor keeps until it opens.
    pub(crate) const FIELDS: &'static Fields = &[
        ("raw", Accept::Defined),
        ("promoteValues", Accept::Defined),
        ("promoteLongs", Accept::Defined),
        ("timeoutMS", Accept::NotNull),
    ];

    fn for_command(options: &Value<'_>) -> Result<Self> {
        let timeout = property::<Value>(options, "timeoutMS")?;
        Ok(Self { decoding: Decoding::from_options(options)?, timeout: duration(&timeout) })
    }

    /// Only cursors reject a timeout that is not a number.
    pub(crate) fn for_cursor(options: &Value<'_>) -> Result<Self> {
        let timeout: Value = property(options, "timeoutMS")?;
        if !nullish(&timeout) && !timeout.is_number() {
            return Err(errors::raise(options.ctx(), "MongoRuntimeError", ("Unrecognized options",)));
        }
        Self::for_command(options)
    }
}

/// A timeout of zero or less never expires.
fn duration(milliseconds: &Value<'_>) -> Option<Duration> {
    let milliseconds = milliseconds.as_number().filter(|value| *value > 0.0)?;
    Duration::try_from_secs_f64(milliseconds / 1000.0).ok()
}

/// The options that the driver resolves for every operation.
pub(crate) struct OperationOptions<'js> {
    pub read_concern: Option<Object<'js>>,
    pub read_preference: ReadPreference<'js>,
    pub execution: Execution,
}

impl<'js> OperationOptions<'js> {
    pub(crate) fn resolve(options: &Value<'js>) -> Result<Self> {
        reject_session(options)?;
        Ok(Self {
            read_concern: read_concern(options)?,
            read_preference: ReadPreference::from_options(options)?,
            execution: Execution::for_command(options)?,
        })
    }

    /// Resolve options for an operation that the driver cannot explain.
    pub(crate) fn resolve_without_explain(options: &Value<'js>) -> Result<Self> {
        let resolved = Self::resolve(options)?;
        if !nullish(&property(options, "explain")?) {
            return Err(argument_error(options.ctx(), "Option \"explain\" is not supported on this command"));
        }
        Ok(resolved)
    }
}

fn argument_error(ctx: &Ctx<'_>, message: &str) -> Error {
    errors::raise(ctx, "MongoInvalidArgumentError", (message,))
}

fn reject_session(options: &Value<'_>) -> Result<()> {
    let Some(options) = options.as_object() else { return Ok(()) };
    // Shell sessions are attached through session.getDatabase(). The reference
    // spreads options, so only own enumerable session properties are considered.
    let session = Atom::from_str(options.ctx().clone(), "session")?;
    for key in options.keys::<Atom>() {
        let key = key?;
        if key == session && !nullish(&options.get(key)?) {
            return Err(Exception::throw_type(options.ctx(), "o?.inTransaction is not a function"));
        }
    }
    Ok(())
}

fn read_concern<'js>(options: &Value<'js>) -> Result<Option<Object<'js>>> {
    let ctx = options.ctx();
    let concern: Value = property(options, "readConcern")?;
    let mut level = Value::new_undefined(ctx.clone());
    if truthy(&concern)? {
        level = if concern.is_string() {
            concern
        } else if let Some(concern) = concern.as_object() {
            concern.get("level")?
        } else {
            let concern = concern.get::<Coerced<String>>()?.0;
            return Err(Exception::throw_type(
                ctx,
                &format!("Cannot use 'in' operator to search for 'level' in {concern}"),
            ));
        };
    }
    if !truthy(&level)? {
        level = property(options, "level")?;
    }
    Ok(if truthy(&level)? { Some(object!(ctx; "level" => level)) } else { None })
}
