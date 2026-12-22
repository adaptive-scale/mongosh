//! Read preference and concern settings for a Mongo connection.

use crate::errors;
use crate::errors::ErrorClass;
use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Function, Object, Result, Value,
};

use crate::{
    engine::msh,
    js::{argument, call, object, truthy},
    native,
};

use super::lifecycle::end_sessions;

pub(crate) mod driver;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Primary,
    PrimaryPreferred,
    Secondary,
    SecondaryPreferred,
    Nearest,
}

impl Mode {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "primary" => Self::Primary,
            "primaryPreferred" => Self::PrimaryPreferred,
            "secondary" => Self::Secondary,
            "secondaryPreferred" => Self::SecondaryPreferred,
            "nearest" => Self::Nearest,
            _ => return None,
        })
    }
}

pub(super) fn apply_uri_read_options(mongo: &Object<'_>, uri: &str) -> Result<()> {
    let ctx = mongo.ctx();
    let options = crate::connection_string::ReadOptions::from_uri(uri);
    let mode = match options.preference.as_slice() {
        [] if !options.tags.is_empty() => Some("primary"),
        [mode] if mode != "primary" => Some(mode.as_str()),
        _ => None,
    };
    if let Some(mode) = mode {
        let preference = object!(ctx; "mode" => mode);
        if !options.tags.is_empty() {
            let sets = Array::new(ctx.clone())?;
            for (index, tag) in options.tags.iter().enumerate() {
                let set = Object::new(ctx.clone())?;
                for pair in tag.split(',').filter(|pair| !pair.is_empty()) {
                    let mut parts = pair.split(':');
                    let key = parts.next().unwrap_or_default();
                    match parts.next() {
                        Some(value) => set.set(key, value)?,
                        None => set.set(key, Value::new_undefined(ctx.clone()))?,
                    }
                }
                sets.set(index, set)?;
            }
            preference.set("tagSet", sets)?;
        }
        if !options.max_staleness.is_empty() {
            let number: Function = ctx.globals().get("Number")?;
            preference.set("maxStalenessSeconds", number.call::<_, Value>((options.max_staleness.join(","),))?)?;
        }
        mongo.set("_readPref", preference)?;
    }
    let levels = options.concern;
    match levels.as_slice() {
        [] => {}
        [level] if level.is_empty() => {}
        [level] => mongo.set("_readConcern", object!(ctx; "level" => level.as_str()))?,
        _ => mongo.set("_readConcern", object!(ctx; "level" => levels))?,
    }
    Ok(())
}

fn json_string<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<String> {
    Ok(call::<Coerced<String>>(&ctx.globals().get("JSON")?, "stringify", (value,))?.0)
}

pub(crate) fn normalize_read_preference<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let input = argument(&ctx, &args, 0);
    let mut tag = argument(&ctx, &args, 1);
    let mut hedge = argument(&ctx, &args, 2);
    let mut stale = Value::new_undefined(ctx.clone());
    let mode = if let Some(object) = input.as_object().filter(|_| !input.is_function()) {
        let mode: Value = object.get("mode")?;
        let mode = if crate::js::nullish(&mode) { object.get("readPreference")? } else { mode };
        tag = object.get("tagSet")?;
        if !truthy(&tag)? {
            tag = object.get("tags")?;
        }
        if !truthy(&tag)? {
            tag = object.get("readPreferenceTags")?;
        }
        stale = object.get("maxStalenessSeconds")?;
        hedge = object.get("hedge")?;
        mode
    } else {
        input
    };
    let parsed = mode.as_string().and_then(|mode| Mode::parse(&mode.to_string().ok()?));
    let Some(parsed) = parsed else {
        let json = json_string(&ctx, mode)?;
        return Err(errors::thrown(
            &ctx,
            ErrorClass::MongoInvalidArgumentError,
            format!("Invalid read preference mode {json}"),
        ));
    };
    if truthy(&tag)? && !tag.is_array() {
        return Err(errors::thrown(
            &ctx,
            ErrorClass::MongoInvalidArgumentError,
            "ReadPreference tags must be an array",
        ));
    }
    if parsed == Mode::Primary {
        if tag.as_array().is_some_and(|tags| !tags.is_empty()) {
            return Err(errors::thrown(
                &ctx,
                ErrorClass::MongoInvalidArgumentError,
                "Primary read preference cannot be combined with tags",
            ));
        }
        if truthy(&hedge)? {
            return Err(errors::thrown(
                &ctx,
                ErrorClass::MongoInvalidArgumentError,
                "Primary read preference cannot be combined with hedge",
            ));
        }
    }
    let pref = object!(&ctx; "mode" => mode);
    for (name, value) in [("tagSet", tag), ("maxStalenessSeconds", stale), ("hedge", hedge)] {
        if !value.is_undefined() {
            pref.set(name, value)?;
        }
    }
    Ok(pref)
}

fn read_preference<'js>(ctx: Ctx<'js>, pref: Object<'js>) -> Result<Object<'js>> {
    Ok(object!(&ctx; "mode" => pref.get::<_, Value>("mode")?, "tags" => pref.get::<_, Value>("tagSet")?,
        "hedge" => pref.get::<_, Value>("hedge")?, "maxStalenessSeconds" => pref.get::<_, Value>("maxStalenessSeconds")?))
}

fn write_concern<'js>(ctx: Ctx<'js>, concern: Object<'js>) -> Result<Object<'js>> {
    let out = Object::new(ctx)?;
    for entry in concern.props::<String, Value>() {
        let (key, value) = entry?;
        if !matches!(key.as_str(), "wtimeout" | "wtimeoutMS" | "j" | "journal") {
            out.set(key, value)?;
        }
    }
    for (old, new) in [("wtimeout", "wtimeoutMS"), ("j", "journal")] {
        let mut value: Value = concern.get(new)?;
        if value.is_undefined() {
            value = concern.get(old)?;
        }
        if !value.is_undefined() {
            out.set(old, value.clone())?;
            out.set(new, value)?;
        }
    }
    Ok(out)
}

pub(super) fn for_reads<'js>(This(mongo): This<Object<'js>>) -> Result<Value<'js>> {
    crate::command::connection_read_preference(&mongo)
}

fn field<'js>(object: &Object<'js>, field: &str, name: &str, fallback: Value<'js>) -> Result<Value<'js>> {
    if let Some(object) = object.get::<_, Option<Object>>(field)? {
        object.get(name)
    } else {
        Ok(fallback)
    }
}

fn set_write_concern<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let ctx = mongo.ctx();
    let value = argument(ctx, &args, 0);
    let timeout = argument(ctx, &args, 1);
    let journal = argument(ctx, &args, 2);
    let update = if let Some(concern) = value.as_object().filter(|_| !value.is_function()) {
        if !timeout.is_undefined() || !journal.is_undefined() {
            return Err(errors::invalid(ctx, "If concern is given as an object no other arguments must be specified"));
        }
        concern.clone()
    } else {
        if !value.is_number() && !value.is_string() {
            let actual = crate::js::typeof_name(&value);
            return Err(crate::errors::invalid(ctx, format!("w value must be a number or string, got: {actual}")));
        }
        if let Some(w) = value.as_number().filter(|w| *w < 0.0) {
            return Err(crate::errors::invalid(ctx, format!("w value must be equal to or greather than 0, got: {w}")));
        }
        let concern = object!(ctx; "w" => value);
        if !timeout.is_undefined() {
            let Some(ms) = timeout.as_number() else {
                let actual = crate::js::typeof_name(&timeout);
                return Err(crate::errors::invalid(ctx, format!("wtimeoutMS value must be a number, got: {actual}")));
            };
            if ms < 0.0 {
                return Err(crate::errors::invalid(
                    ctx,
                    format!("wtimeoutMS must be equal to or greather than 0, got: {ms}"),
                ));
            }
            concern.set("wtimeout", timeout)?;
        }
        if !journal.is_undefined() {
            if !journal.is_bool() {
                let actual = crate::js::typeof_name(&journal);
                return Err(crate::errors::invalid(ctx, format!("j value must be a boolean, got: {actual}")));
            }
            concern.set("j", journal)?;
        }
        concern
    };
    let current: Option<Object> = mongo.get("_writeConcern")?;
    let merged = Object::new(ctx.clone())?;
    let fsync: Value = update.get("fsync")?;
    for key in ["w", "wtimeout", "j"] {
        let value: Value = if key == "j" && !fsync.is_undefined() {
            Value::new_bool(ctx.clone(), truthy(&fsync)?)
        } else {
            update.get(key)?
        };
        let value = if value.is_undefined() {
            current.as_ref().map(|concern| concern.get(key)).transpose()?.unwrap_or(value)
        } else {
            value
        };
        if !crate::js::nullish(&value) {
            merged.set(key, value)?;
        }
    }
    mongo.set("_writeConcern", (!merged.is_empty()).then_some(merged))
}

pub(super) fn set_secondary_ok(This(mongo): This<Object<'_>>) -> Result<()> {
    let deprecated: Function = msh(mongo.ctx()).get("deprecated")?;
    deprecated.call::<_, ()>((".setSecondaryOk() is deprecated. Use .setReadPref(\"primaryPreferred\") instead",))?;
    let mode: String = call(&mongo, "getReadPrefMode", ())?;
    if mode == "primary" {
        native::write_text("Setting read preference from \"primary\" to \"primaryPreferred\"\n", false);
        call(&mongo, "setReadPref", ("primaryPreferred",))
    } else {
        native::write_text(&format!("Leaving read preference unchanged (is already \"{mode}\")\n"), false);
        Ok(())
    }
}

pub(super) fn register_types<'js>(ctx: &Ctx<'js>, internals: &Object<'js>) -> Result<()> {
    let pref = Constructor::new_prototype(ctx, Object::new(ctx.clone())?, read_preference)?
        .into_inner()
        .with_name("ReadPreference")?
        .with_length(1)?;
    internals.prop("ReadPreference", Property::from(pref))?;
    let concern = Constructor::new_prototype(ctx, Object::new(ctx.clone())?, write_concern)?
        .into_inner()
        .with_name("WriteConcern")?
        .with_length(1)?;
    internals.prop("WriteConcern", Property::from(concern))?;
    internals.set("normalizeReadPreference", Function::new(ctx.clone(), normalize_read_preference)?.with_length(3)?)
}

pub(super) fn register_methods<'js>(proto: &Object<'js>, methods: &Object<'js>) -> Result<()> {
    crate::js::methods! { proto, methods;
        "getReadPrefMode"(0) => |This(mongo): This<Object<'js>>| field(&mongo, "_readPref", "mode", rquickjs::String::from_str(mongo.ctx().clone(), "primary")?.into_value()), "Returns the read preference mode of the connection.";
        "getReadPrefTagSet"(0) => |This(mongo): This<Object<'js>>| field(&mongo, "_readPref", "tagSet", Value::new_undefined(mongo.ctx().clone())), "Returns the read preference tag set of the connection.";
        "getReadPref"(0) => |This(mongo): This<Object<'js>>| {
            let ctx = mongo.ctx();
            let pref = if let Some(pref) = mongo.get::<_, Option<Object>>("_readPref")? { pref } else { object!(ctx; "mode" => "primary") };
            msh(ctx).get::<_, Constructor>("ReadPreference")?.construct::<_, Object>((pref,))
        }, "Returns the read preference of the connection.";
        "setReadPref"(3) => |This(mongo): This<Object<'js>>, Rest(args)| {
            let ctx = mongo.ctx();
            crate::errors::required_first(ctx, &args, "Mongo", "setReadPref")?;
            let preference = normalize_read_preference(ctx.clone(), Rest(args))?;
            driver::validate_connection_hedge(ctx, &preference)?;
            end_sessions(&mongo)?;
            mongo.set("_readPref", preference)
        }, "Sets the read preference used for reads on this connection.";
        "getReadConcern"(0) => |This(mongo): This<Object<'js>>| field(&mongo, "_readConcern", "level", Value::new_undefined(mongo.ctx().clone())), "Returns the read concern level of the connection.";
        "setReadConcern"(1) => |This(mongo): This<Object<'js>>, Rest(args)| {
            let ctx = mongo.ctx();
            let level = crate::errors::required_first(ctx, &args, "Mongo", "setReadConcern")?;
            let concern = if level.is_null() {
                Value::new_undefined(ctx.clone())
            } else {
                object!(ctx; "level" => level).into_value()
            };
            mongo.set("_readConcern", concern)
        }, "Sets the read concern level used for reads on this connection.";
        "getWriteConcern"(0) => |This(mongo): This<Object<'js>>| {
            let ctx = mongo.ctx();
            if let Some(concern) = mongo.get::<_, Option<Object>>("_writeConcern")? {
                msh(ctx).get::<_, Constructor>("WriteConcern")?.construct::<_, Value>((concern,))
            } else {
                Ok(Value::new_undefined(ctx.clone()))
            }
        }, "Returns the default write concern of the connection.";
        "setWriteConcern"(3) => set_write_concern, "Sets the default write concern for writes on this connection.";
    }
    Ok(())
}
