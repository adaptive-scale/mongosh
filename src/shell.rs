//! The globals of the shell.

use rquickjs::{
    function::{Opt, Rest},
    object::{Accessor, Property},
    Ctx, Function, Object, Result, Value,
};

use crate::{
    active::{self, Helper},
    classes::ShellClass,
    errors::{self, ErrorClass, ErrorCode},
    handles::Database,
    js::{argument, call, object},
    process,
};

pub(crate) mod banner;
pub(crate) mod commands;
pub(crate) mod completion;
mod config;
pub(crate) mod editor;
pub(crate) mod evaluate;
mod log;
pub(crate) mod output;
mod overview;
pub(crate) mod prompt;
pub(crate) mod script;

fn set_db<'js>(ctx: Ctx<'js>, db: Value<'js>) -> Result<()> {
    let Some(db) = Database::find(db) else {
        return Err(errors::coded(
            &ctx,
            ErrorClass::MongoshInvalidInputError,
            ErrorCode::InvalidOperation,
            "Cannot reassign 'db' to non-Database type",
        ));
    };
    active::set_database(&ctx, db)
}

fn telemetry(ctx: &Ctx<'_>, state: &str) -> Result<String> {
    crate::settings::user(ctx).set("enableTelemetry", false)?;
    Ok(format!("Telemetry is not collected by mongo-sh; nothing to {state}."))
}

fn build_info(ctx: Ctx<'_>) -> Result<Object<'_>> {
    Ok(object!(&ctx;
        "version" => env!("CARGO_PKG_VERSION"),
        "runtimeArch" => std::env::consts::ARCH,
        "runtimePlatform" => std::env::consts::OS,
        "runtime" => "QuickJS",
        "driver" => "mongodb (Rust)",
    ))
}

fn register_values<'js>(ctx: &Ctx<'js>, commands: &Object<'js>, console: Object<'js>) -> Result<()> {
    let global = ctx.globals();
    let install = |name, value: Value<'js>, enumerable| {
        let prop = Property::from(value).writable().configurable();
        global.prop(name, if enumerable { prop.enumerable() } else { prop })
    };
    macro_rules! def {
        ($($name:literal($length:literal, $enumerable:literal) => $func:expr;)+) => {
            $(install($name, Function::new(ctx.clone(), $func)?.with_length($length)?.into_value(), $enumerable)?;)+
        };
    }
    for name in [
        "use",
        "show",
        "it",
        "exit",
        "quit",
        "cls",
        "sleep",
        "version",
        "isInteractive",
        "passwordPrompt",
        "load",
        "connect",
        "snippet",
        "print",
        "printjson",
    ] {
        install(name, commands.get(name)?, true)?;
    }
    install("help", overview::help(ctx)?.into_value(), true)?;
    install("console", console.into_value(), true)?;
    install("Mongo", ShellClass::Mongo.constructor(ctx).into_value(), true)?;
    for (name, value) in config::register(ctx)? {
        install(name, value.into_value(), true)?;
    }
    install("log", log::register(ctx)?.into_value(), true)?;
    def! {
        "enableTelemetry"(0, true) => |ctx: Ctx<'js>| telemetry(&ctx, "enable");
        "disableTelemetry"(0, true) => |ctx: Ctx<'js>| telemetry(&ctx, "disable");
        "convertShardKeyToHashed"(1, true) => |ctx: Ctx<'js>, Rest(args)| {
            let value = argument(&ctx, &args, 0);
            let mongo = commands::require_mongo(ctx)?;
            call::<Value>(&mongo, "convertShardKeyToHashed", (value,))
        };
        "buildInfo"(0, true) => build_info;
        "edit"(1, true) => |ctx: Ctx<'js>, Opt(code): Opt<String>| editor::edit(&ctx, code.unwrap_or_default().trim());
    }
    install("tojson", commands.get("tojson")?, false)?;
    install("tojsononeline", commands.get("tojsononeline")?, false)?;
    def! {
        "hostname"(0, false) => process::hostname;
        "pwd"(0, false) => process::cwd;
        "cd"(1, false) => commands::change_directory;
    }
    install("globalThis", global.clone().into_value(), false)
}

/// Define `db`, and the helpers for the deployment of its database.
fn register_active<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let global = ctx.globals();
    global.prop("db", Accessor::from(commands::get_db).set(set_db).enumerable().configurable())?;
    for helper in Helper::ALL {
        let name = helper.name();
        let get = move |ctx: Ctx<'js>| match active::helper(&ctx, helper) {
            Some(object) => Ok(object),
            None if helper == Helper::Streams => crate::streams::disconnected(&ctx),
            None => Err(commands::no_database(&ctx)),
        };
        let set = move |ctx: Ctx<'js>, value: Value<'js>| {
            ctx.globals().prop(name, Property::from(value).writable().enumerable().configurable())
        };
        global.prop(name, Accessor::from(get).set(set).enumerable().configurable())?;
    }
    Ok(())
}

pub(crate) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    register_active(ctx)?;
    ctx.globals().set("cat", Function::new(ctx.clone(), commands::cat)?.with_name("cat")?.with_length(1)?)?;
    editor::register(ctx)?;
    let functions = Object::new(ctx.clone())?;
    output::register_commands(ctx, &functions)?;
    commands::register(ctx, functions.clone())?;
    overview::attach(&functions)?;
    let console = output::console::register(ctx)?;
    register_values(ctx, &functions, console)
}

#[cfg(test)]
mod tests {
    use crate::{
        engine::Engine,
        shell::evaluate::{evaluate, Input},
    };

    #[test]
    fn reads_utf8_files_for_node_and_legacy_connection_programs() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let filename = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/parity/fixtures/throws.js");
            let check = format!(
                r#"cat({filename:?}) === fs.readFileSync({filename:?}, "utf8") &&
                fs.readFileSync({filename:?}, {{encoding: "utf-8"}}).includes("script failure")"#
            );
            assert!(evaluate(&ctx, Input::Eval(&check)).unwrap().as_bool().unwrap());
        });
    }

    #[test]
    fn nested_load_restores_source_and_keeps_thrown_source() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let filename = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/parity/fixtures/throws.js");
            let parent = format!(
                r"
                try {{ load({filename:?}); }} catch (error) {{
                    throw error;
                }}
            "
            );
            let error = evaluate(&ctx, Input::Eval(&parent)).unwrap_err();
            let last = crate::source::current(&ctx).unwrap();
            assert_eq!(last.borrow().source, parent);
            let frame = crate::source::of_error(error.as_object().unwrap()).unwrap().unwrap();
            let frame = frame.borrow();
            assert_eq!(frame.filename, filename);
            assert!(frame.source.contains("throw new Error('script failure')"));
        });
    }

    #[test]
    fn bare_commands_keep_the_shell_binding_after_user_shadowing() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            evaluate(&ctx, Input::Eval("globalThis.use = name => 'custom: ' + name")).unwrap();
            let result = evaluate(&ctx, Input::Eval("use('test')")).unwrap();
            assert_eq!(result.get::<String>().unwrap(), "custom: test");
            let error = evaluate(&ctx, Input::Eval("use test;")).unwrap_err().get::<rquickjs::Object>().unwrap();
            assert_eq!(error.get::<_, String>("code").unwrap(), "SHAPI-10004");
        });
    }
}
