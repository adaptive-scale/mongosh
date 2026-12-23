//! Shell settings and their per-user persistence.

use std::{cell::RefCell, io, path::Path, rc::Rc};

use rquickjs::{object::Property, Atom, Ctx, Error, Object, Result, Value};
use DefaultValue::{Bool, Null, Number, Text, Undefined};
use Shape::{
    AbsolutePath, Boolean, Compact, Hostnames, Nonnegative, NullableInteger, NullableString, OpenCommand,
    OptionalNumber, OptionalWebAddress, Positive, Redaction, WebAddress, WebAddressOrEmpty, WebAddresses,
};

mod global;

use crate::{
    js::{call, install, js_state, state, strict_equal, Builtin},
    native::EncryptionOptions,
    oidc::{self, Browser},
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
    AbsolutePath,
    OptionalNumber,
    OptionalWebAddress,
    WebAddress,
    WebAddressOrEmpty,
    WebAddresses,
    Hostnames,
    OpenCommand,
}

enum DefaultValue {
    Number(i32),
    Bool(bool),
    Text(&'static str),
    Null,
    Undefined,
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
    Setting { name: "disableSchemaSampling", default: Bool(false), shape: Boolean },
    Setting {
        name: "snippetIndexSourceURLs",
        default: Text("https://compass.mongodb.com/mongosh/snippets-index.bson.br"),
        shape: WebAddresses,
    },
    Setting { name: "snippetRegistryURL", default: Text("https://registry.npmjs.org"), shape: WebAddress },
    Setting { name: "snippetAutoload", default: Bool(true), shape: Boolean },
    Setting { name: "disableGreetingMessage", default: Bool(false), shape: Boolean },
    Setting { name: "enableTelemetry", default: Bool(false), shape: Boolean },
    Setting { name: "editor", default: Null, shape: NullableString },
    Setting { name: "oidcRedirectURI", default: Undefined, shape: OptionalWebAddress },
    Setting { name: "oidcTrustedEndpoints", default: Undefined, shape: Hostnames },
    Setting { name: "browser", default: Undefined, shape: OpenCommand },
    Setting {
        name: "updateURL",
        default: Text("https://api.github.com/repos/adaptive-scale/mongosh/releases/latest"),
        shape: WebAddressOrEmpty,
    },
    Setting { name: "disableLogging", default: Bool(false), shape: Boolean },
    Setting { name: "logLocation", default: Undefined, shape: AbsolutePath },
    Setting { name: "logRetentionDays", default: Number(30), shape: Nonnegative },
    Setting { name: "logMaxFileCount", default: Number(100), shape: Nonnegative },
    Setting { name: "logCompressionEnabled", default: Bool(false), shape: Boolean },
    Setting { name: "logRetentionGB", default: Undefined, shape: OptionalNumber },
];

/// mongosh accepts these without listing them.
pub(crate) const UNLISTED: &[&str] = &["disableGreetingMessage"];

fn default_settings<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let user = Object::new(ctx.clone())?;
    for setting in SETTINGS {
        match setting.default {
            Number(value) => user.set(setting.name, value)?,
            Bool(value) => user.set(setting.name, value)?,
            Text(value) => user.set(setting.name, value)?,
            Null => user.set(setting.name, Value::new_null(ctx.clone()))?,
            Undefined => user.set(setting.name, Value::new_undefined(ctx.clone()))?,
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
        let is_url = |url: &str| url::Url::parse(url).is_ok();
        let text = || value.as_string().and_then(|text| text.to_string().ok());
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
            AbsolutePath => value.is_undefined() || text().is_some_and(|path| Path::new(&path).is_absolute()),
            OptionalNumber => value.is_undefined() || nonnegative(),
            OptionalWebAddress => value.is_undefined() || text().is_some_and(|url| is_url(&url)),
            WebAddress => text().is_some_and(|url| is_url(&url)),
            WebAddressOrEmpty => text().is_some_and(|url| url.trim().is_empty() || is_url(&url)),
            WebAddresses => text().is_some_and(|urls| urls.split(';').all(|url| url.is_empty() || is_url(url))),
            Hostnames => {
                value.is_undefined()
                    || value
                        .as_array()
                        .is_some_and(|hosts| hosts.iter::<Value>().all(|host| host.is_ok_and(|host| host.is_string())))
            }
            OpenCommand => value.is_undefined() || value.as_bool() == Some(false) || value.is_string(),
            Redaction => {
                matches!(source, InputSource::Shell)
                    && text().is_some_and(|value| matches!(value.as_str(), "keep" | "remove" | "remove-redact"))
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
            AbsolutePath => "a valid absolute path or undefined",
            OptionalNumber => "a positive number or undefined",
            OptionalWebAddress => "undefined or a valid URL",
            WebAddress => "a valid URL",
            WebAddressOrEmpty => "a valid URL or empty",
            WebAddresses => "a ;-separated list of valid URLs",
            Hostnames => "undefined or an array of hostnames",
            OpenCommand => "undefined, false, or a command string",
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

/// Why a setting does not accept a value.
pub(crate) fn invalid(name: &str, value: &Value<'_>) -> Option<String> {
    setting(name)?.invalid_live(value)
}

struct Settings<'js> {
    startup: RefCell<Rc<StartupOptions>>,
    user: Object<'js>,
    /// What applies to a user who changed nothing: the defaults and the system-wide file.
    base: Object<'js>,
    defaults: Object<'js>,
    /// `DBQuery.shellBatchSize`, which replaces `displayBatchSize` when set.
    legacy_batch_size: RefCell<Value<'js>>,
}

js_state!(Settings);

pub(crate) fn register_state(ctx: &Ctx<'_>) -> Result<()> {
    let user = default_settings(ctx)?;
    let settings = Settings {
        startup: RefCell::default(),
        base: crate::js::assign(ctx, (Object::new_proto(ctx.clone(), None)?, user.clone()))?,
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

/// Whether a setting that is a boolean is on.
pub(crate) fn enabled(ctx: &Ctx<'_>, name: &str) -> bool {
    user(ctx).get::<_, Value>(name).is_ok_and(|value| value.as_bool() == Some(true))
}

pub(crate) fn max_time(ctx: &Ctx<'_>) -> Result<Option<f64>> {
    Ok(user(ctx).get::<_, Value>("maxTimeMS")?.as_number().filter(|n| n.is_finite() && *n > 0.0))
}

/// How to sign in. The command line goes before the settings.
pub(crate) fn oidc(ctx: &Ctx<'_>) -> Result<oidc::Options> {
    let mut options = startup(ctx).oidc.clone();
    let user = user(ctx);
    if options.redirect_uri.is_none() {
        options.redirect_uri = user.get("oidcRedirectURI")?;
    }
    if options.trusted_endpoints.is_none() {
        options.trusted_endpoints = user.get("oidcTrustedEndpoints")?;
    }
    if options.browser.is_none() {
        let browser: Value = user.get("browser")?;
        options.browser = match browser.as_string() {
            Some(command) => Some(Browser::Command(command.to_string()?)),
            None => (browser.as_bool() == Some(false)).then_some(Browser::Disabled),
        };
    }
    Ok(options)
}

pub(crate) fn defaults<'js>(ctx: &Ctx<'js>) -> Object<'js> {
    state::<Settings>(ctx).defaults.clone()
}

pub(crate) fn save_user_config(ctx: &Ctx<'_>) -> Result<()> {
    let Some(dir) = crate::state_file::shell_directory() else { return Ok(()) };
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
    if let Err(error) = crate::state_file::replace(&path, text.as_bytes(), crate::state_file::Permissions::Preserve) {
        warn_access(ctx, &path, "open", &error, true);
    }
    Ok(())
}

fn load_user_config(ctx: &Ctx<'_>) -> Result<()> {
    let Some(dir) = crate::state_file::shell_directory() else { return Ok(()) };
    if !prepare_directory(ctx, &dir) {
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
                // mongosh sets this itself after its first start.
                || name == "disableGreetingMessage"
                || !setting(&name).is_some_and(|setting| setting.shape.accepts(&value, InputSource::LegacyFile))
            {
                continue;
            }
        }
        user.prop(key, Property::from(value).writable().enumerable().configurable())?;
    }
    Ok(())
}

fn prepare_directory(ctx: &Ctx<'_>, dir: &Path) -> bool {
    if let Err(error) = std::fs::create_dir_all(dir) {
        let failed = dir.ancestors().take_while(|path| !path.exists()).last().unwrap_or(dir);
        warn_access(ctx, failed, "mkdir", &error, false);
        return false;
    }
    true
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
    /// The options for client-side field level encryption on the command line.
    pub encryption: Option<EncryptionOptions>,
    pub crypt_shared_path: Option<String>,
    /// The options for signing in on the command line.
    pub oidc: oidc::Options,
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
    let base = state::<Settings>(ctx).base.clone();
    global::load(ctx, &base)?;
    crate::js::assign(ctx, (user(ctx), base))?;
    load_user_config(ctx)
}

/// `DBQuery.shellBatchSize`, or undefined.
pub(crate) fn legacy_batch_size(ctx: Ctx<'_>) -> Value<'_> {
    state::<Settings>(&ctx).legacy_batch_size.borrow().clone()
}

pub(crate) fn set_legacy_batch_size<'js>(ctx: &Ctx<'js>, value: Value<'js>) {
    state::<Settings>(ctx).legacy_batch_size.replace(value);
}

pub(crate) fn display_batch_size(ctx: Ctx<'_>) -> Result<Value<'_>> {
    let legacy = legacy_batch_size(ctx.clone());
    if legacy.is_undefined() {
        user(&ctx).get("displayBatchSize")
    } else {
        Ok(legacy)
    }
}
