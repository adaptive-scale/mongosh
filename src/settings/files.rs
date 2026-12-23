//! The settings of the user on disk.

use std::{io, path::Path};

use rquickjs::{object::Property, Atom, Ctx, Object, Result, Value};

use super::{
    definitions::{setting, InputSource},
    user, Settings,
};
use crate::{
    js::{call, state, strict_equal, unless_thrown, Builtin},
    state_file::{self, Permissions},
    system_error::{During, SystemError},
};

/// Save what differs from what applies to every user.
pub(crate) fn save(ctx: &Ctx<'_>) -> Result<()> {
    let Some(dir) = state_file::shell_directory() else { return Ok(()) };
    if !prepare_directory(ctx, &dir) {
        return Ok(());
    }
    let path = dir.join("config.json");
    let user = user(ctx);
    let base = state::<Settings>(ctx).base.clone();
    let delta = Object::new(ctx.clone())?;
    for (key, value) in user.props::<Atom, Value>().collect::<Result<Vec<_>>>()? {
        let default: Value = base.get(key.clone())?;
        if !strict_equal(&value, &default) {
            delta.prop(key, Property::from(value).enumerable())?;
        }
    }
    let json: Object = Builtin::JSON.get(ctx)?;
    let text: String = call(&json, "stringify", (delta,))?;
    let saved = state_file::replace(&path, text.as_bytes(), Permissions::Preserve);
    if let Err(error) = saved.on("open", &path) {
        // mongosh leaves out the space as well.
        warn_access(ctx, &format!("fileat {}", path.display()), &error);
    }
    Ok(())
}

/// Read the settings that the user saved, in this shell or else in mongosh.
pub(super) fn load(ctx: &Ctx<'_>) -> Result<()> {
    let Some(dir) = state_file::shell_directory() else { return Ok(()) };
    if !prepare_directory(ctx, &dir) {
        return Ok(());
    }
    let path = dir.join("config.json");
    let (contents, legacy) = match state_file::read_to_string(&path) {
        Ok(contents) => (contents, false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let Some(dir) = state_file::legacy_directory() else { return Ok(()) };
            let Ok(contents) = state_file::read_to_string(&dir.join("config")) else { return Ok(()) };
            (contents, true)
        }
        Err(_) => return Ok(()),
    };
    let json: Object = Builtin::JSON.get(ctx)?;
    let saved = unless_thrown(ctx, call::<Value>(&json, "parse", (contents,)))?;
    let Some(saved) = saved.and_then(Value::into_object) else { return Ok(()) };
    let user = user(ctx);
    for entry in saved.props::<Atom, Value>() {
        let (key, value) = entry?;
        if legacy && !carries_over(&key.to_string()?, &value) {
            continue;
        }
        user.prop(key, Property::from(value).writable().enumerable().configurable())?;
    }
    Ok(())
}

/// Whether a setting of mongosh also applies here.
fn carries_over(name: &str, value: &Value<'_>) -> bool {
    // Consent given to mongosh does not extend to this shell, and mongosh
    // turns off its greeting itself after the first start.
    !matches!(name, "enableTelemetry" | "disableGreetingMessage")
        && setting(name).is_some_and(|setting| setting.accepts(value, InputSource::LegacyFile))
}

fn prepare_directory(ctx: &Ctx<'_>, dir: &Path) -> bool {
    if let Err(error) = std::fs::create_dir_all(dir) {
        let failed = dir.ancestors().take_while(|path| !path.exists()).last().unwrap_or(dir);
        warn_access(ctx, "file", &SystemError::new(&error, "mkdir", failed));
        return false;
    }
    true
}

fn warn_access(ctx: &Ctx<'_>, subject: &str, error: &SystemError) {
    crate::warnings::once(ctx, format!("Warning: Could not access {subject}: {error}"));
}
