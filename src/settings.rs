//! Shell settings and their per-user persistence.

use std::{cell::RefCell, rc::Rc};

use rquickjs::{Ctx, Object, Result, Value};

use crate::{
    js::{assign, install, js_state, state},
    oidc::{self, Browser},
};

mod definitions;
mod files;
mod global;
mod startup;

use definitions::default_settings;
pub(crate) use definitions::{invalid, UNLISTED};
pub(crate) use files::save;
pub(crate) use startup::{ServerApi, StartupOptions};

pub(crate) const HISTORY_DEFAULT: i32 = 1000;

pub(crate) fn history_length(ctx: &Ctx<'_>) -> Result<f64> {
    Ok(user(ctx).get::<_, Value>("historyLength")?.as_number().unwrap_or(f64::from(HISTORY_DEFAULT)))
}

pub(crate) fn redact_history(ctx: &Ctx<'_>) -> Result<String> {
    user(ctx).get("redactHistory")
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

pub(crate) fn register_state<'js>(ctx: &Ctx<'js>) -> Result<()> {
    // Without a prototype, so that only the names of settings are found.
    let copy = |settings: &Object<'js>| assign(ctx, (Object::new_proto(ctx.clone(), None)?, settings.clone()));
    let user = default_settings(ctx)?;
    let settings = Settings {
        startup: RefCell::default(),
        base: copy(&user)?,
        defaults: copy(&user)?,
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

/// The defaults, whatever a system-wide file says.
pub(crate) fn defaults<'js>(ctx: &Ctx<'js>) -> Object<'js> {
    state::<Settings>(ctx).defaults.clone()
}

pub(crate) fn set_startup(ctx: &Ctx<'_>, options: StartupOptions) {
    state::<Settings>(ctx).startup.replace(Rc::new(options));
}

pub(crate) fn setup(ctx: &Ctx<'_>, options: StartupOptions) -> Result<()> {
    set_startup(ctx, options);
    let base = state::<Settings>(ctx).base.clone();
    global::load(ctx, &base)?;
    assign(ctx, (user(ctx), base))?;
    files::load(ctx)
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
