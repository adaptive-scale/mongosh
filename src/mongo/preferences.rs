//! Read preference and concern settings for a Mongo connection.

use rquickjs::{
    function::{Rest, This},
    Array, Constructor, Ctx, Function, IntoJs, Object, Result, Value,
};

use super::lifecycle::end_sessions;
use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    connection_string::ReadOptions,
    errors,
    handles::Mongo,
    js::{argument, call, object, truthy, Builtin},
    process,
};

pub(super) fn apply_uri_read_options(mongo: &Mongo<'_>, options: ReadOptions) -> Result<()> {
    let ctx = mongo.ctx();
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
            let number: Function = Builtin::Number.get(ctx)?;
            preference.set("maxStalenessSeconds", number.call::<_, Value>((options.max_staleness.join(","),))?)?;
        }
        mongo.set_read_preference(Some(preference));
    }
    let levels = options.concern;
    let concern = match levels.as_slice() {
        [] => None,
        [level] if level.is_empty() => None,
        [level] => Some(object!(ctx; "level" => level.as_str())),
        _ => Some(object!(ctx; "level" => levels)),
    };
    mongo.set_read_concern(concern);
    Ok(())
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

fn set_write_concern<'js>(This(mongo): This<Mongo<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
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
            return Err(errors::invalid(ctx, format!("w value must be a number or string, got: {actual}")));
        }
        if let Some(w) = value.as_number().filter(|w| *w < 0.0) {
            return Err(errors::invalid(ctx, format!("w value must be equal to or greather than 0, got: {w}")));
        }
        let concern = object!(ctx; "w" => value);
        if !timeout.is_undefined() {
            let Some(ms) = timeout.as_number() else {
                let actual = crate::js::typeof_name(&timeout);
                return Err(errors::invalid(ctx, format!("wtimeoutMS value must be a number, got: {actual}")));
            };
            if ms < 0.0 {
                return Err(errors::invalid(ctx, format!("wtimeoutMS must be equal to or greather than 0, got: {ms}")));
            }
            concern.set("wtimeout", timeout)?;
        }
        if !journal.is_undefined() {
            if !journal.is_bool() {
                let actual = crate::js::typeof_name(&journal);
                return Err(errors::invalid(ctx, format!("j value must be a boolean, got: {actual}")));
            }
            concern.set("j", journal)?;
        }
        concern
    };
    let current = mongo.write_concern();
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
    mongo.set_write_concern((!merged.is_empty()).then_some(merged));
    Ok(())
}

pub(super) fn set_secondary_ok(This(mongo): This<Mongo<'_>>) -> Result<()> {
    crate::warnings::deprecated(
        mongo.ctx(),
        ".setSecondaryOk() is deprecated. Use .setReadPref(\"primaryPreferred\") instead",
    );
    let mode: String = call(&mongo, "getReadPrefMode", ())?;
    if mode == "primary" {
        process::write_text("Setting read preference from \"primary\" to \"primaryPreferred\"\n", false);
        call(&mongo, "setReadPref", ("primaryPreferred",))
    } else {
        process::write_text(&format!("Leaving read preference unchanged (is already \"{mode}\")\n"), false);
        Ok(())
    }
}

pub(super) fn register_types<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let pref = Constructor::new_prototype(ctx, Object::new(ctx.clone())?, read_preference)?
        .into_inner()
        .with_name("ReadPreference")?
        .with_length(1)?;
    ShellClass::ReadPreference.define(ctx, pref)?;
    let concern = Constructor::new_prototype(ctx, Object::new(ctx.clone())?, write_concern)?
        .into_inner()
        .with_name("WriteConcern")?
        .with_length(1)?;
    ShellClass::WriteConcern.define(ctx, concern)
}

pub(super) fn register_methods<'js>(class: &mut ClassBuilder<'js>) -> Result<()> {
    crate::js::methods! { in class;
        "getReadPrefMode"(0) => |This(mongo): This<Mongo<'js>>| match mongo.read_preference() {
            Some(preference) => preference.get("mode"),
            None => "primary".into_js(mongo.ctx()),
        }, "Returns the read preference mode of the connection.";
        "getReadPrefTagSet"(0) => |This(mongo): This<Mongo<'js>>| {
            mongo.read_preference().map(|preference| preference.get::<_, Value>("tagSet")).transpose()
        }, "Returns the read preference tag set of the connection.";
        "getReadPref"(0) => |This(mongo): This<Mongo<'js>>| {
            let ctx = mongo.ctx();
            let pref = if let Some(pref) = mongo.read_preference() { pref } else { object!(ctx; "mode" => "primary") };
            ShellClass::ReadPreference.construct::<Object>(ctx, (pref,))
        }, "Returns the read preference of the connection.";
        "setReadPref"(3) => |This(mongo): This<Mongo<'js>>, Rest(args)| {
            let ctx = mongo.ctx();
            errors::required_first(ctx, &args, "Mongo", "setReadPref")?;
            let preference = crate::command::normalize_read_preference(ctx.clone(), Rest(args))?;
            crate::native::validate_connection_hedge(ctx, &preference)?;
            end_sessions(&mongo)?;
            mongo.set_read_preference(Some(preference));
            Ok::<_, rquickjs::Error>(())
        }, "Sets the read preference used for reads on this connection.";
        "getReadConcern"(0) => |This(mongo): This<Mongo<'js>>| {
            mongo.read_concern().map(|concern| concern.get::<_, Value>("level")).transpose()
        }, "Returns the read concern level of the connection.";
        "setReadConcern"(1) => |This(mongo): This<Mongo<'js>>, Rest(args)| {
            let ctx = mongo.ctx();
            let level = errors::required_first(ctx, &args, "Mongo", "setReadConcern")?;
            mongo.set_read_concern(if level.is_null() { None } else { Some(object!(ctx; "level" => level)) });
            Ok::<_, rquickjs::Error>(())
        }, "Sets the read concern level used for reads on this connection.";
        "getWriteConcern"(0) => |This(mongo): This<Mongo<'js>>| {
            let ctx = mongo.ctx();
            let construct = |concern| ShellClass::WriteConcern.construct::<Value>(ctx, (concern,));
            mongo.write_concern().map(construct).transpose()
        }, "Returns the default write concern of the connection.";
        "setWriteConcern"(3) => set_write_concern, "Sets the default write concern for writes on this connection.";
    }
    Ok(())
}
