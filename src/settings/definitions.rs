//! The settings, with their defaults and the values that they accept.

use std::path::Path;

use rquickjs::{Ctx, Object, Result, Value};
use DefaultValue::{Bool, Null, Number, Text, Undefined};
use Shape::{
    AbsolutePath, Boolean, Compact, Hostnames, Nonnegative, NullableInteger, NullableString, OpenCommand,
    OptionalNumber, OptionalWebAddress, Positive, Redaction, WebAddress, WebAddressOrEmpty, WebAddresses,
};

use super::HISTORY_DEFAULT;

/// What a setting accepts.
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

pub(super) struct Setting {
    name: &'static str,
    default: DefaultValue,
    shape: Shape,
}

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

pub(super) fn default_settings<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let settings = Object::new(ctx.clone())?;
    for setting in SETTINGS {
        match setting.default {
            Number(value) => settings.set(setting.name, value)?,
            Bool(value) => settings.set(setting.name, value)?,
            Text(value) => settings.set(setting.name, value)?,
            Null => settings.set(setting.name, Value::new_null(ctx.clone()))?,
            Undefined => settings.set(setting.name, Value::new_undefined(ctx.clone()))?,
        }
    }
    Ok(settings)
}

/// Where a value comes from.
#[derive(Clone, Copy)]
pub(super) enum InputSource {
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
    pub(super) fn accepts(&self, value: &Value<'_>, source: InputSource) -> bool {
        self.shape.accepts(value, source)
    }

    pub(super) fn expected(&self) -> &'static str {
        self.shape.expected()
    }
}

pub(super) fn setting(name: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|setting| setting.name == name)
}

/// Why a setting does not accept a value.
pub(crate) fn invalid(name: &str, value: &Value<'_>) -> Option<String> {
    let setting = setting(name).filter(|setting| !setting.accepts(value, InputSource::Shell))?;
    Some(format!("Cannot set option \"{name}\": {name} must be {}", setting.expected()))
}
