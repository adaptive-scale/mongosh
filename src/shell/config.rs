//! Shell settings and their per-user persistence.

use std::{io, path::Path};

use rquickjs::{
    function::Rest,
    object::{Accessor, Property},
    Atom, Coerced, Constructor, Ctx, Error, Function, Object, Result, Symbol, Value,
};

use super::{argument, call, shell_error};
use crate::{engine::msh, help, js::strict_equal};

fn config<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    msh(ctx).get("config")
}

fn user<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    config(ctx)?.get("user")
}

fn defaults<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    msh(ctx).get("defaultUserConfig")
}

fn setting_key<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], name: &str) -> Result<Value<'js>> {
    let key = argument(ctx, args, 0);
    if key.is_undefined() {
        return Err(shell_error(
            ctx,
            &format!("Missing required argument at position 0 (ShellConfig.{name})"),
            "COMMON-10001",
        ));
    }
    Ok(key)
}

fn get<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let key = setting_key(&ctx, &args, "get")?;
    user(&ctx)?.get(Atom::from_value(ctx, &key)?)
}

fn set<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let input = setting_key(&ctx, &args, "set")?;
    let name = input.as_string().map(|name| name.to_string()).transpose()?;
    let value = argument(&ctx, &args, 1);
    if value.is_undefined() {
        if name.as_deref() == Some("inspectDepth") && args.len() > 1 {
            return Ok("Cannot set option \"inspectDepth\": inspectDepth must be a positive integer".to_owned());
        } else {
            return Err(shell_error(&ctx, "Missing required argument at position 1 (ShellConfig.set)", "COMMON-10001"));
        }
    }
    let user = user(&ctx)?;
    let key = Atom::from_value(ctx.clone(), &input)?;
    if !defaults(&ctx)?.contains_key(key.clone())? {
        let key = input.get::<Coerced<String>>()?.0;
        return Ok(format!("Option \"{key}\" is not available in this environment"));
    }
    match name.as_deref() {
        Some("displayBatchSize") if !value.as_number().is_some_and(|number| number > 0.0) => {
            let key = name.as_deref().unwrap_or_default();
            return Ok(format!("Cannot set option \"{key}\": {key} must be a positive integer"));
        }
        Some("inspectDepth") if value.as_number().is_none_or(|number| number < 0.0) => {
            return Ok("Cannot set option \"inspectDepth\": inspectDepth must be a positive integer".to_owned());
        }
        Some("historyLength") if value.as_number().is_none_or(|number| number < 0.0) => {
            return Ok("Cannot set option \"historyLength\": historyLength must be a positive integer".to_owned());
        }
        Some("inspectCompact") if !value.is_bool() && value.as_number().is_none_or(|number| number < 0.0) => {
            return Ok("Cannot set option \"inspectCompact\": inspectCompact must be a boolean or a positive integer"
                .to_owned());
        }
        Some("redactHistory") => {
            let valid = value
                .as_string()
                .and_then(|value| value.to_string().ok())
                .is_some_and(|value| matches!(value.as_str(), "keep" | "remove" | "remove-redact"));
            if !valid {
                return Ok("Cannot set option \"redactHistory\": redactHistory must be one of 'keep', 'remove', or 'remove-redact'".to_owned());
            }
        }
        _ => {}
    }
    user.set(key, value)?;
    save_user_config(&ctx)?;
    let key = input.get::<Coerced<String>>()?.0;
    Ok(format!("Setting \"{key}\" has been changed"))
}

fn reset<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let input = setting_key(&ctx, &args, "reset")?;
    let key = Atom::from_value(ctx.clone(), &input)?;
    let defaults = defaults(&ctx)?;
    if defaults.contains_key(key.clone())? {
        user(&ctx)?.set(key.clone(), defaults.get::<_, Value>(key)?)?;
        save_user_config(&ctx)?;
    }
    let key = input.get::<Coerced<String>>()?.0;
    Ok(format!("Setting \"{key}\" has been reset to its default value"))
}

fn save_user_config(ctx: &Ctx<'_>) -> Result<()> {
    let Some(dir) = crate::state_dir() else { return Ok(()) };
    if !prepare_directory(ctx, &dir)? {
        return Ok(());
    }
    let path = dir.join("config.json");
    let user = user(ctx)?;
    let defaults = defaults(ctx)?;
    let delta = Object::new(ctx.clone())?;
    for (key, value) in user.props::<Atom, Value>().collect::<Result<Vec<_>>>()? {
        let default: Value = defaults.get(key.clone())?;
        if !strict_equal(&value, &default) {
            delta.prop(key, Property::from(value).enumerable())?;
        }
    }
    let json: Object = ctx.globals().get("JSON")?;
    let text: String = call(&json, "stringify", (delta,))?;
    if let Err(error) = std::fs::write(&path, text) {
        warn_access(ctx, &path, "open", &error, true)?;
    }
    Ok(())
}

fn load_user_config(ctx: &Ctx<'_>) -> Result<()> {
    let Some(dir) = crate::state_dir() else { return Ok(()) };
    if !prepare_directory(ctx, &dir)? {
        return Ok(());
    }
    let path = dir.join("config.json");
    let (contents, import) = match std::fs::read_to_string(path) {
        Ok(contents) => (contents, false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let Some(dir) = crate::mongosh_state_dir() else { return Ok(()) };
            let Ok(contents) = std::fs::read_to_string(dir.join("config")) else { return Ok(()) };
            (contents, true)
        }
        Err(_) => return Ok(()),
    };
    let json: Object = ctx.globals().get("JSON")?;
    let saved: Value = match call(&json, "parse", (contents,)) {
        Ok(saved) => saved,
        Err(Error::Exception) => {
            let _ = ctx.catch();
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let Some(saved) = saved.as_object() else { return Ok(()) };
    let user = user(ctx)?;
    for entry in saved.props::<Atom, Value>() {
        let (key, value) = entry?;
        if import && !compatible_setting(&key.to_string()?, &value) {
            continue;
        }
        user.prop(key, Property::from(value).writable().enumerable().configurable())?;
    }
    Ok(())
}

// Copy settings whose behavior and value types are shared by both shells.
fn compatible_setting(key: &str, value: &Value<'_>) -> bool {
    let nonnegative_int = || value.as_number().is_some_and(|number| number >= 0.0 && number.fract() == 0.0);
    match key {
        "displayBatchSize" => nonnegative_int() && value.as_number() != Some(0.0),
        "inspectDepth" | "historyLength" => nonnegative_int(),
        "maxTimeMS" => value.is_null() || nonnegative_int(),
        "inspectCompact" => value.is_bool() || nonnegative_int(),
        "showStackTraces" => value.is_bool(),
        _ => false,
    }
}

fn prepare_directory(ctx: &Ctx<'_>, dir: &Path) -> Result<bool> {
    if let Err(error) = std::fs::create_dir_all(dir) {
        let failed = dir.ancestors().take_while(|path| !path.exists()).last().unwrap_or(dir);
        warn_access(ctx, failed, "mkdir", &error, false)?;
        return Ok(false);
    }
    Ok(true)
}

fn warn_access(ctx: &Ctx<'_>, path: &Path, operation: &str, error: &io::Error, file: bool) -> Result<()> {
    let reason = match error.kind() {
        io::ErrorKind::PermissionDenied => "EACCES: permission denied".to_owned(),
        io::ErrorKind::IsADirectory => "EISDIR: illegal operation on a directory".to_owned(),
        io::ErrorKind::NotADirectory => "ENOTDIR: not a directory".to_owned(),
        io::ErrorKind::AlreadyExists => "EEXIST: file already exists".to_owned(),
        _ => error.to_string(),
    };
    let path = path.display();
    let prefix = if file { format!("fileat {path}") } else { "file".to_owned() };
    msh(ctx)
        .get::<_, Function>("warnOnce")?
        .call((format!("Warning: Could not access {prefix}: {reason}, {operation} '{path}'"),))
}

pub fn setup<'js>(ctx: &Ctx<'js>, options: Object<'js>) -> Result<()> {
    let configuration = config(ctx)?;
    for key in ["interactive", "quiet", "colors", "isTTY", "json", "deepInspect", "serverApi"] {
        let value: Value = options.get(key)?;
        if !value.is_undefined() {
            configuration.set(key, value)?;
        }
    }
    if configuration.get::<_, Value>("deepInspect")?.is_undefined() {
        configuration.set("deepInspect", configuration.get::<_, Coerced<bool>>("interactive")?.0)?;
    }
    load_user_config(ctx)
}

fn as_map(ctx: Ctx<'_>) -> Result<Object<'_>> {
    let object: Object = ctx.globals().get("Object")?;
    let entries: Value = call(&object, "entries", (user(&ctx)?,))?;
    ctx.globals().get::<_, Constructor>("Map")?.construct((entries,))
}

fn legacy_size(ctx: Ctx<'_>) -> Result<Value<'_>> {
    msh(&ctx).get("legacyBatchSize")
}

fn set_legacy_size<'js>(ctx: Ctx<'js>, value: Value<'js>) -> Result<()> {
    let internals = msh(&ctx);
    let deprecated: Function = internals.get("deprecated")?;
    deprecated.call::<_, ()>((
        "DBQuery.shellBatchSize is deprecated, please use config.set(\"displayBatchSize\") instead",
    ))?;
    internals.set("legacyBatchSize", value)
}

fn display_batch_size(ctx: Ctx<'_>) -> Result<Value<'_>> {
    let legacy = legacy_size(ctx.clone())?;
    if legacy.is_undefined() {
        user(&ctx)?.get("displayBatchSize")
    } else {
        Ok(legacy)
    }
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    let object: Object = ctx.globals().get("Object")?;
    let defaults: Object = call(&object, "assign", (Object::new_proto(ctx.clone(), None)?, user(ctx)?))?;
    internals.prop("defaultUserConfig", Property::from(defaults))?;
    let prototype = Object::new(ctx.clone())?;
    let symbols: Object = internals.get("symbols")?;
    prototype.prop(
        symbols.get::<_, Symbol>("asPrintable")?,
        Property::from(Function::new(ctx.clone(), as_map)?).writable().configurable(),
    )?;
    let methods = Object::new(ctx.clone())?;
    macro_rules! def {
        ($name:literal($length:literal) => $func:expr, $description:literal) => {{
            let method = Function::new(ctx.clone(), $func)?.with_name($name)?.with_length($length)?;
            prototype.prop($name, Property::from(method).writable().configurable())?;
            methods.set($name, $description)?;
        }};
    }
    def!("get"(1) => get, "Returns the value of a setting.");
    def!("set"(2) => set, "Changes a setting for this session.");
    def!("reset"(1) => reset, "Restores a setting to its default.");

    let class = Constructor::new_prototype(ctx, prototype, |ctx: Ctx<'js>| Object::new(ctx))?
        .into_inner()
        .with_name("ShellConfig")?;
    let spec = Object::new(ctx.clone())?;
    spec.set("type", "ShellConfig")?;
    spec.set("help", "Shell Config")?;
    spec.set("prefix", "config")?;
    spec.set("docs", internals.get::<_, Object>("docs")?.get::<_, Value>("shell")?)?;
    spec.set("methods", methods)?;
    help::describe_class(ctx.clone(), class.clone().into_inner(), spec)?;
    let constructor = class.into_value().get::<Constructor>()?;
    internals.set("configObject", constructor.construct::<_, Object>(())?)?;

    let query = Object::new(ctx.clone())?;
    let options = Object::new(ctx.clone())?;
    for (name, value) in [
        ("tailable", 2),
        ("slaveOk", 4),
        ("oplogReplay", 8),
        ("noTimeout", 16),
        ("awaitData", 32),
        ("exhaust", 64),
        ("partial", 128),
    ] {
        options.set(name, value)?;
    }
    query.set("Option", options)?;
    query.prop("shellBatchSize", Accessor::from(legacy_size).set(set_legacy_size).enumerable())?;
    internals.set("DBQuery", query)?;
    internals.set("displayBatchSize", Function::new(ctx.clone(), display_batch_size)?)
}
