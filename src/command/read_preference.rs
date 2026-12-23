//! Read preferences as shell methods accept them.

use rquickjs::{Ctx, Object, Result, Value};

use crate::{
    errors::{self},
    js::{json_string, nullish, object, truthy, Param},
    native::ReadPreferenceMode as Mode,
};

pub(crate) fn normalize_read_preference<'js>(
    ctx: Ctx<'js>,
    Param(input): Param<'js>,
    Param(mut tag): Param<'js>,
    Param(mut hedge): Param<'js>,
) -> Result<Object<'js>> {
    let mut stale = Value::new_undefined(ctx.clone());
    let mode = if let Some(object) = input.as_object().filter(|_| !input.is_function()) {
        let mode: Value = object.get("mode")?;
        let mode = if nullish(&mode) { object.get("readPreference")? } else { mode };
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
        return Err(errors::argument(&ctx, format!("Invalid read preference mode {json}")));
    };
    if truthy(&tag)? && !tag.is_array() {
        return Err(errors::argument(&ctx, "ReadPreference tags must be an array"));
    }
    if parsed == Mode::Primary {
        if tag.as_array().is_some_and(|tags| !tags.is_empty()) {
            return Err(errors::argument(&ctx, "Primary read preference cannot be combined with tags"));
        }
        if truthy(&hedge)? {
            return Err(errors::argument(&ctx, "Primary read preference cannot be combined with hedge"));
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
