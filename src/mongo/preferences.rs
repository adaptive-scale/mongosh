//! Read preference and concern settings for a Mongo connection.

use rquickjs::{function::This, Array, Constructor, Ctx, Function, IntoJs, Object, Result, Value};

use super::lifecycle::end_sessions;
use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    connection_string::ReadOptions,
    errors,
    handles::Mongo,
    js::{array, call, nullish, object, truthy, typeof_name, Builtin, Param},
    process,
};

/// Read tags such as `dc:east,use:reporting`. Each text is one set.
fn tag_sets<'js>(ctx: &Ctx<'js>, tags: &[String]) -> Result<Array<'js>> {
    let tag_set = |tag: &String| -> Result<_> {
        let set = Object::new(ctx.clone())?;
        for pair in tag.split(',').filter(|pair| !pair.is_empty()) {
            let mut parts = pair.split(':');
            let key = parts.next().unwrap_or_default();
            match parts.next() {
                Some(value) => set.set(key, value)?,
                None => set.set(key, Value::new_undefined(ctx.clone()))?,
            }
        }
        Ok(set)
    };
    array(ctx, tags.iter().map(tag_set))
}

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
            preference.set("tagSet", tag_sets(ctx, &options.tags)?)?;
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

fn expect(valid: bool, value: &Value<'_>, expected: &str) -> Result<()> {
    if valid {
        Ok(())
    } else {
        Err(errors::invalid(value.ctx(), format!("{expected}, got: {}", typeof_name(value))))
    }
}

fn expect_positive(value: &Value<'_>, name: &str) -> Result<()> {
    match value.as_number().filter(|number| *number < 0.0) {
        Some(number) => {
            let message = format!("{name} must be equal to or greather than 0, got: {number}");
            Err(errors::invalid(value.ctx(), message))
        }
        None => Ok(()),
    }
}

/// The write concern given to `setWriteConcern()`, as an object or as separate values.
fn concern_argument<'js>(concern_or_w: Value<'js>, timeout: Value<'js>, journal: Value<'js>) -> Result<Object<'js>> {
    let ctx = &concern_or_w.ctx().clone();
    if let Some(concern) = concern_or_w.as_object().filter(|_| !concern_or_w.is_function()) {
        if !timeout.is_undefined() || !journal.is_undefined() {
            return Err(errors::invalid(ctx, "If concern is given as an object no other arguments must be specified"));
        }
        return Ok(concern.clone());
    }
    expect(concern_or_w.is_number() || concern_or_w.is_string(), &concern_or_w, "w value must be a number or string")?;
    expect_positive(&concern_or_w, "w value")?;
    let concern = object!(ctx; "w" => concern_or_w);
    if !timeout.is_undefined() {
        expect(timeout.is_number(), &timeout, "wtimeoutMS value must be a number")?;
        expect_positive(&timeout, "wtimeoutMS")?;
        concern.set("wtimeout", timeout)?;
    }
    if !journal.is_undefined() {
        expect(journal.is_bool(), &journal, "j value must be a boolean")?;
        concern.set("j", journal)?;
    }
    Ok(concern)
}

fn set_write_concern<'js>(
    This(mongo): This<Mongo<'js>>,
    Param(concern_or_w): Param<'js>,
    Param(timeout): Param<'js>,
    Param(journal): Param<'js>,
) -> Result<()> {
    let ctx = mongo.ctx();
    let update = concern_argument(concern_or_w, timeout, journal)?;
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
        if !nullish(&value) {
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
        "setReadPref"(3) => |This(mongo): This<Mongo<'js>>, mode: Param<'js>, tags: Param<'js>, hedge: Param<'js>| {
            let ctx = mongo.ctx();
            errors::required("Mongo.setReadPref", &[&mode.0])?;
            let preference = crate::command::normalize_read_preference(ctx.clone(), mode, tags, hedge)?;
            crate::native::validate_connection_hedge(ctx, &preference)?;
            end_sessions(&mongo)?;
            mongo.set_read_preference(Some(preference));
            Ok::<_, rquickjs::Error>(())
        }, "Sets the read preference used for reads on this connection.";
        "getReadConcern"(0) => |This(mongo): This<Mongo<'js>>| {
            mongo.read_concern().map(|concern| concern.get::<_, Value>("level")).transpose()
        }, "Returns the read concern level of the connection.";
        "setReadConcern"(1) => |This(mongo): This<Mongo<'js>>, Param(level): Param<'js>| {
            let ctx = mongo.ctx();
            errors::required("Mongo.setReadConcern", &[&level])?;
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
