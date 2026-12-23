//! The `config` and `DBQuery` globals.

use rquickjs::{function::Rest, object::Accessor, Atom, Coerced, Constructor, Ctx, Object, Result, Value};

use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    errors::{validate_argument, ArgumentType},
    js::{argument, call, Builtin},
    settings::{self, defaults, legacy_batch_size, save_user_config, user},
};

fn setting_key<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], name: &str) -> Result<Value<'js>> {
    let key = argument(ctx, args, 0);
    validate_argument(&key, &[ArgumentType::String], 0, &format!("config.{name}"))?;
    Ok(key)
}

/// Save the settings, and let the ones about logging take effect.
fn changed(ctx: &Ctx<'_>) -> Result<()> {
    save_user_config(ctx)?;
    crate::session_log::configure(ctx)
}

fn get<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let key = setting_key(&ctx, &args, "get")?;
    user(&ctx).get(Atom::from_value(ctx, &key)?)
}

fn set<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let input = setting_key(&ctx, &args, "set")?;
    let name = input.as_string().map(rquickjs::String::to_string).transpose()?;
    let value = argument(&ctx, &args, 1);
    let user = user(&ctx);
    let key = Atom::from_value(ctx.clone(), &input)?;
    if !defaults(&ctx).contains_key(key.clone())? {
        let key = input.get::<Coerced<String>>()?.0;
        return Ok(format!("Option \"{key}\" is not available in this environment"));
    }
    if let Some(message) = name.as_deref().and_then(|name| settings::invalid(name, &value)) {
        return Ok(message);
    }
    user.set(key, value)?;
    changed(&ctx)?;
    let key = input.get::<Coerced<String>>()?.0;
    Ok(format!("Setting \"{key}\" has been changed"))
}

fn reset<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let input = setting_key(&ctx, &args, "reset")?;
    let key = Atom::from_value(ctx.clone(), &input)?;
    let defaults = defaults(&ctx);
    if defaults.contains_key(key.clone())? {
        user(&ctx).set(key.clone(), defaults.get::<_, Value>(key)?)?;
        changed(&ctx)?;
    }
    let key = input.get::<Coerced<String>>()?.0;
    Ok(format!("Setting \"{key}\" has been reset to its default value"))
}

fn as_map(ctx: Ctx<'_>) -> Result<Object<'_>> {
    let object: Object = Builtin::Object.get(&ctx)?;
    let entries: Value = call(&object, "entries", (user(&ctx),))?;
    let map: Object = Builtin::Map.get::<Constructor>(&ctx)?.construct((entries,))?;
    for name in settings::UNLISTED {
        call::<Value>(&map, "delete", (*name,))?;
    }
    Ok(map)
}

fn set_legacy_size<'js>(ctx: Ctx<'js>, value: Value<'js>) {
    crate::warnings::deprecated(
        &ctx,
        "DBQuery.shellBatchSize is deprecated, please use config.set(\"displayBatchSize\") instead",
    );
    settings::set_legacy_batch_size(&ctx, value);
}

/// The values of the `config` and `DBQuery` globals.
pub(super) fn register<'js>(ctx: &Ctx<'js>) -> Result<[(&'static str, Object<'js>); 2]> {
    let defaults = defaults(ctx);
    let mut class =
        ClassBuilder::new(ctx, ShellClass::ShellConfig, "Shell Config")?.prefix("config").docs(crate::help::REPOSITORY);
    class.printable(as_map)?;
    crate::js::methods! { in class;
        "get"(1) => get, "Returns the value of a setting.";
        "set"(2) => set, "Changes a setting for this session.";
        "reset"(1) => reset, "Restores a setting to its default.";
    }
    class.finish(0, |ctx: Ctx<'js>| Object::new(ctx))?;
    let config_object: Object = ShellClass::ShellConfig.construct(ctx, ())?;
    let public_defaults = Object::new(ctx.clone())?;
    for key in ["displayBatchSize", "maxTimeMS", "enableTelemetry", "editor", "disableSchemaSampling"] {
        public_defaults.set(key, defaults.get::<_, Value>(key)?)?;
    }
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
    query.prop("shellBatchSize", Accessor::from(legacy_batch_size).set(set_legacy_size).enumerable())?;
    Ok([("config", config_object), ("DBQuery", query)])
}
