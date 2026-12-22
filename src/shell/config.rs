//! Shell settings and their per-user persistence.

use std::{io, path::Path};

use rquickjs::{
    function::Rest,
    object::{Accessor, Property},
    Atom, Coerced, Constructor, Ctx, Error, Function, Object, Result, Value,
};

use super::{argument, call};
use crate::{
    engine::msh,
    errors::{validate_argument, ArgumentType},
    help,
    js::strict_equal,
};

#[derive(Clone, Copy)]
enum Shape {
    Positive,
    Nonnegative,
    Compact,
    Redaction,
    NullableInteger,
    NullableString,
    Boolean,
}

enum DefaultValue {
    Number(i32),
    Bool(bool),
    Text(&'static str),
    Null,
}

struct Setting {
    name: &'static str,
    default: DefaultValue,
    shape: Shape,
}

use DefaultValue::{Bool, Null, Number, Text};
use Shape::{Boolean, Compact, Nonnegative, NullableInteger, NullableString, Positive, Redaction};

pub(crate) const HISTORY_DEFAULT: i32 = 1000;

const SETTINGS: &[Setting] = &[
    Setting { name: "displayBatchSize", default: Number(20), shape: Positive },
    Setting { name: "maxTimeMS", default: Null, shape: NullableInteger },
    Setting { name: "inspectCompact", default: Number(3), shape: Compact },
    Setting { name: "inspectDepth", default: Number(6), shape: Nonnegative },
    Setting { name: "historyLength", default: Number(HISTORY_DEFAULT), shape: Nonnegative },
    Setting { name: "showStackTraces", default: Bool(false), shape: Boolean },
    Setting { name: "redactHistory", default: Text("remove"), shape: Redaction },
    Setting { name: "enableTelemetry", default: Bool(false), shape: Boolean },
    Setting { name: "editor", default: Null, shape: NullableString },
];

pub(crate) fn default_settings<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let user = Object::new(ctx.clone())?;
    for setting in SETTINGS {
        match setting.default {
            Number(value) => user.set(setting.name, value)?,
            Bool(value) => user.set(setting.name, value)?,
            Text(value) => user.set(setting.name, value)?,
            Null => user.set(setting.name, Value::new_null(ctx.clone()))?,
        }
    }
    Ok(user)
}

pub(crate) fn history_length(ctx: &Ctx<'_>) -> Result<f64> {
    Ok(user(ctx)?.get::<_, Value>("historyLength")?.as_number().unwrap_or(f64::from(HISTORY_DEFAULT)))
}

pub(crate) fn redact_history(ctx: &Ctx<'_>) -> Result<String> {
    user(ctx)?.get("redactHistory")
}

#[derive(Clone, Copy)]
enum InputSource {
    Shell,
    LegacyFile,
}

impl Shape {
    fn accepts(self, value: &Value<'_>, source: InputSource) -> bool {
        let number = value.as_number();
        let integer_at_least = |minimum| number.is_some_and(|num| num >= minimum && num.fract() == 0.0);
        let nonnegative = || match source {
            // Live settings accept fractional values. A NaN also used to
            // pass the shell's negative-value check.
            InputSource::Shell => !number.is_none_or(|num| num < 0.0),
            InputSource::LegacyFile => integer_at_least(0.0),
        };
        match self {
            Positive => match source {
                InputSource::Shell => number.is_some_and(|num| num > 0.0),
                InputSource::LegacyFile => integer_at_least(1.0),
            },
            Nonnegative => nonnegative(),
            Compact => value.is_bool() || nonnegative(),
            NullableString => value.is_null() || value.is_string(),
            NullableInteger => value.is_null() || number.is_some_and(|num| num.is_finite() && num > 0.0),
            Boolean => value.is_bool(),
            Redaction => {
                matches!(source, InputSource::Shell)
                    && value
                        .as_string()
                        .and_then(|value| value.to_string().ok())
                        .is_some_and(|value| matches!(value.as_str(), "keep" | "remove" | "remove-redact"))
            }
        }
    }

    fn expected(self) -> &'static str {
        match self {
            Positive | Nonnegative => "a positive integer",
            Compact => "a boolean or a positive integer",
            NullableString => "a string or null",
            NullableInteger => "null or a positive integer",
            Boolean => "a boolean",
            Redaction => "one of 'keep', 'remove', or 'remove-redact'",
        }
    }
}

impl Setting {
    fn invalid_live(&self, value: &Value<'_>) -> Option<String> {
        (!self.shape.accepts(value, InputSource::Shell)).then(|| {
            let key = self.name;
            let expected = self.shape.expected();
            format!("Cannot set option \"{key}\": {key} must be {expected}")
        })
    }
}

fn setting(name: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|setting| setting.name == name)
}

pub(crate) fn config<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    msh(ctx).get("config")
}

fn user<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    config(ctx)?.get("user")
}

pub(crate) fn max_time(ctx: &Ctx<'_>) -> Result<Option<f64>> {
    Ok(user(ctx)?.get::<_, Value>("maxTimeMS")?.as_number().filter(|n| n.is_finite() && *n > 0.0))
}

fn defaults<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    msh(ctx).get("defaultUserConfig")
}

fn setting_key<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], name: &str) -> Result<Value<'js>> {
    let key = argument(ctx, args, 0);
    validate_argument(&key, &[ArgumentType::String], 0, &format!("config.{name}"))?;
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
    let user = user(&ctx)?;
    let key = Atom::from_value(ctx.clone(), &input)?;
    if !defaults(&ctx)?.contains_key(key.clone())? {
        let key = input.get::<Coerced<String>>()?.0;
        return Ok(format!("Option \"{key}\" is not available in this environment"));
    }
    if let Some(message) = name.as_deref().and_then(setting).and_then(|setting| setting.invalid_live(&value)) {
        return Ok(message);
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
    let Some(dir) = crate::state_file::shell_directory() else { return Ok(()) };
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
    if let Err(error) = crate::state_file::replace(&path, text.as_bytes(), crate::state_file::Permissions::Preserve) {
        warn_access(ctx, &path, "open", &error, true)?;
    }
    Ok(())
}

fn load_user_config(ctx: &Ctx<'_>) -> Result<()> {
    let Some(dir) = crate::state_file::shell_directory() else { return Ok(()) };
    if !prepare_directory(ctx, &dir)? {
        return Ok(());
    }
    let path = dir.join("config.json");
    let (contents, legacy) = match crate::state_file::read_to_string(&path) {
        Ok(contents) => (contents, false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let Some(dir) = crate::state_file::legacy_directory() else { return Ok(()) };
            let Ok(contents) = crate::state_file::read_to_string(&dir.join("config")) else { return Ok(()) };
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
        if legacy {
            let name = key.to_string()?;
            // Consent given to mongosh does not extend to this shell.
            if name == "enableTelemetry"
                || !setting(&name).is_some_and(|setting| setting.shape.accepts(&value, InputSource::LegacyFile))
            {
                continue;
            }
        }
        user.prop(key, Property::from(value).writable().enumerable().configurable())?;
    }
    Ok(())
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

pub(crate) struct StartupOptions<'a> {
    pub interactive: bool,
    pub quiet: bool,
    pub colors: bool,
    pub tty: bool,
    pub json: Option<crate::cli::JsonMode>,
    pub deep_inspect: Option<bool>,
    pub skip_startup_warnings: bool,
    pub server_api: Option<ServerApi<'a>>,
}

pub(crate) struct ServerApi<'a> {
    pub version: &'a str,
    pub strict: bool,
    pub deprecation_errors: bool,
}

pub(crate) fn setup(ctx: &Ctx<'_>, options: StartupOptions<'_>) -> Result<()> {
    let configuration = config(ctx)?;
    configuration.set("interactive", options.interactive)?;
    configuration.set("quiet", options.quiet)?;
    configuration.set("colors", options.colors)?;
    configuration.set("isTTY", options.tty)?;
    if let Some(json) = options.json {
        configuration.set("json", json.as_str())?;
    }
    configuration.set("deepInspect", options.deep_inspect.unwrap_or(options.interactive))?;
    configuration.set("inspectBatchFully", options.deep_inspect.unwrap_or(true))?;
    configuration.set("skipStartupWarnings", options.skip_startup_warnings)?;
    if let Some(api) = options.server_api {
        let api = crate::js::object!(ctx;
            "version" => api.version, "strict" => api.strict, "deprecationErrors" => api.deprecation_errors);
        configuration.set("serverApi", api)?;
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
    internals.prop("defaultUserConfig", Property::from(defaults.clone()))?;
    let prototype = Object::new(ctx.clone())?;

    prototype.prop(
        crate::js::ShellSymbol::Printable.get(ctx)?,
        Property::from(Function::new(ctx.clone(), as_map)?).writable().configurable(),
    )?;
    let methods = Object::new(ctx.clone())?;
    crate::js::methods! { &prototype, methods;
        "get"(1) => get, "Returns the value of a setting.";
        "set"(2) => set, "Changes a setting for this session.";
        "reset"(1) => reset, "Restores a setting to its default.";
    }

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
    let config_object: Object = constructor.construct(())?;
    let public_defaults = Object::new(ctx.clone())?;
    for key in ["displayBatchSize", "maxTimeMS", "enableTelemetry", "editor"] {
        public_defaults.set(key, defaults.get::<_, Value>(key)?)?;
    }
    public_defaults.set("disableSchemaSampling", false)?;
    config_object.set("defaults", public_defaults)?;
    internals.set("configObject", config_object)?;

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
