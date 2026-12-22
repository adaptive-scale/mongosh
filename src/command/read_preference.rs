//! Read preferences as shell methods accept them.

use rquickjs::{function::Rest, Ctx, Object, Result, Value};

use crate::{
    errors::{self, ErrorClass},
    js::{argument, json_string, object, truthy},
    native::ReadPreferenceMode as Mode,
};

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
