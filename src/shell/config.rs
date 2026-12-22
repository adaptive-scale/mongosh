//! Shell settings and their per-user persistence.

use std::{cell::RefCell, io, path::Path, rc::Rc};

use rquickjs::{
    function::Rest,
    object::{Accessor, Property},
    Atom, Coerced, Constructor, Ctx, Error, Function, Object, Result, Value,
};
use DefaultValue::{Bool, Null, Number, Text};
use Shape::{Boolean, Compact, Nonnegative, NullableInteger, NullableString, Positive, Redaction};

use super::{argument, call};
use crate::{
    errors::{validate_argument, ArgumentType},
    help,
    js::{install, js_state, state, strict_equal, Builtin, ShellSymbol},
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

fn default_settings<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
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
    Ok(user(ctx).get::<_, Value>("historyLength")?.as_number().unwrap_or(f64::from(HISTORY_DEFAULT)))
}

pub(crate) fn redact_history(ctx: &Ctx<'_>) -> Result<String> {
    user(ctx).get("redactHistory")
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

struct Settings<'js> {
    startup: RefCell<Rc<StartupOptions>>,
    user: Object<'js>,
    defaults: Object<'js>,
    /// `DBQuery.shellBatchSize`, which replaces `displayBatchSize` when set.
    legacy_batch_size: RefCell<Value<'js>>,
}

js_state!(Settings);

pub(crate) fn register_state(ctx: &Ctx<'_>) -> Result<()> {
    let user = default_settings(ctx)?;
    let settings = Settings {
        startup: RefCell::default(),
        defaults: crate::js::assign(ctx, (Object::new_proto(ctx.clone(), None)?, user.clone()))?,
        user,
        legacy_batch_size: RefCell::new(Value::new_undefined(ctx.clone())),
    };
    install(ctx, settings)
}

/// The options that this process was started with.
pub(crate) fn startup(ctx: &Ctx<'_>) -> Rc<StartupOptions> {
    state::<Settings>(ctx).startup.borrow().clone()
}

/// The settings that `config.set()` changes.
pub(crate) fn user<'js>(ctx: &Ctx<'js>) -> Object<'js> {
    state::<Settings>(ctx).user.clone()
}

pub(crate) fn max_time(ctx: &Ctx<'_>) -> Result<Option<f64>> {
    Ok(user(ctx).get::<_, Value>("maxTimeMS")?.as_number().filter(|n| n.is_finite() && *n > 0.0))
}

fn defaults<'js>(ctx: &Ctx<'js>) -> Object<'js> {
    state::<Settings>(ctx).defaults.clone()
}

fn setting_key<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], name: &str) -> Result<Value<'js>> {
    let key = argument(ctx, args, 0);
    validate_argument(&key, &[ArgumentType::String], 0, &format!("config.{name}"))?;
    Ok(key)
}

fn get<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let key = setting_key(&ctx, &args, "get")?;
    user(&ctx).get(Atom::from_value(ctx, &key)?)
}

fn set<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let input = setting_key(&ctx, &args, "set")?;
    let name = input.as_string().map(|name| name.to_string()).transpose()?;
    let value = argument(&ctx, &args, 1);
    let user = user(&ctx);
    let key = Atom::from_value(ctx.clone(), &input)?;
    if !defaults(&ctx).contains_key(key.clone())? {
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
    let defaults = defaults(&ctx);
    if defaults.contains_key(key.clone())? {
        user(&ctx).set(key.clone(), defaults.get::<_, Value>(key)?)?;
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
    let user = user(ctx);
    let defaults = defaults(ctx);
    let delta = Object::new(ctx.clone())?;
    for (key, value) in user.props::<Atom, Value>().collect::<Result<Vec<_>>>()? {
        let default: Value = defaults.get(key.clone())?;
        if !strict_equal(&value, &default) {
            delta.prop(key, Property::from(value).enumerable())?;
        }
    }
    let json: Object = Builtin::JSON.get(ctx)?;
    let text: String = call(&json, "stringify", (delta,))?;
    if let Err(error) = crate::state_file::replace(&path, text.as_bytes(), crate::state_file::Permissions::Preserve) {
        warn_access(ctx, &path, "open", &error, true);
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
    let json: Object = Builtin::JSON.get(ctx)?;
    let saved: Value = match call(&json, "parse", (contents,)) {
        Ok(saved) => saved,
        Err(Error::Exception) => {
            let _ = ctx.catch();
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let Some(saved) = saved.as_object() else { return Ok(()) };
    let user = user(ctx);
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
        warn_access(ctx, failed, "mkdir", &error, false);
        return Ok(false);
    }
    Ok(true)
}

fn warn_access(ctx: &Ctx<'_>, path: &Path, operation: &str, error: &io::Error, file: bool) {
    let reason = match error.kind() {
        io::ErrorKind::PermissionDenied => "EACCES: permission denied".to_owned(),
        io::ErrorKind::IsADirectory => "EISDIR: illegal operation on a directory".to_owned(),
        io::ErrorKind::NotADirectory => "ENOTDIR: not a directory".to_owned(),
        io::ErrorKind::AlreadyExists => "EEXIST: file already exists".to_owned(),
        _ => error.to_string(),
    };
    let path = path.display();
    let prefix = if file { format!("fileat {path}") } else { "file".to_owned() };
    crate::warnings::once(ctx, format!("Warning: Could not access {prefix}: {reason}, {operation} '{path}'"));
}

#[derive(Default)]
pub(crate) struct StartupOptions {
    pub interactive: bool,
    pub colors: bool,
    pub tty: bool,
    pub json: Option<crate::cli::JsonMode>,
    pub deep_inspect: Option<bool>,
    pub skip_startup_warnings: bool,
    pub server_api: Option<ServerApi>,
}

pub(crate) struct ServerApi {
    pub version: String,
    pub strict: bool,
    pub deprecation_errors: bool,
}

impl StartupOptions {
    /// Whether server documents print without the usual limits.
    pub(crate) fn deep_inspect(&self) -> bool {
        self.deep_inspect.unwrap_or(self.interactive)
    }

    /// Whether a script prints whole batches.
    pub(crate) fn inspect_batch_fully(&self) -> bool {
        !self.interactive && self.deep_inspect.unwrap_or(true)
    }
}

pub(crate) fn set_startup(ctx: &Ctx<'_>, options: StartupOptions) {
    state::<Settings>(ctx).startup.replace(Rc::new(options));
}

pub(crate) fn setup(ctx: &Ctx<'_>, options: StartupOptions) -> Result<()> {
    set_startup(ctx, options);
    load_user_config(ctx)
}

fn as_map(ctx: Ctx<'_>) -> Result<Object<'_>> {
    let object: Object = Builtin::Object.get(&ctx)?;
    let entries: Value = call(&object, "entries", (user(&ctx),))?;
    Builtin::Map.get::<Constructor>(&ctx)?.construct((entries,))
}

fn legacy_size(ctx: Ctx<'_>) -> Value<'_> {
    state::<Settings>(&ctx).legacy_batch_size.borrow().clone()
}

fn set_legacy_size<'js>(ctx: Ctx<'js>, value: Value<'js>) {
    crate::warnings::deprecated(
        &ctx,
        "DBQuery.shellBatchSize is deprecated, please use config.set(\"displayBatchSize\") instead",
    );
    state::<Settings>(&ctx).legacy_batch_size.replace(value);
}

pub(crate) fn display_batch_size(ctx: Ctx<'_>) -> Result<Value<'_>> {
    let legacy = legacy_size(ctx.clone());
    if legacy.is_undefined() {
        user(&ctx).get("displayBatchSize")
    } else {
        Ok(legacy)
    }
}

/// The values of the `config` and `DBQuery` globals.
pub(super) fn globals<'js>(ctx: &Ctx<'js>) -> Result<[(&'static str, Object<'js>); 2]> {
    let defaults = defaults(ctx);
    let prototype = Object::new(ctx.clone())?;

    prototype.prop(
        ShellSymbol::Printable.get(ctx),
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
    spec.set("docs", crate::help::REPOSITORY)?;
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
    Ok([("config", config_object), ("DBQuery", query)])
}
