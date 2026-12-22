//! Shell commands, active database state, and script loading.

use crate::errors::{ErrorClass, ErrorCode};
use rquickjs::{
    function::Rest,
    object::{Accessor, Property},
    Array, Coerced, Constructor, Ctx, Error, Function, Object, Result, Value,
};

use crate::errors::ArgumentType as Arg;

use crate::js::{argument, call};
use crate::{
    engine::{self, msh},
    errors, help, native,
};

pub mod config;
pub mod interactive;
pub mod output;
pub(crate) mod script;
pub(crate) mod show;

const DIRECT_COMMANDS: &[&str] = &["use", "show", "it", "exit", "quit", "cls"];

fn no_database(ctx: &Ctx<'_>) -> Error {
    errors::coded(ctx, ErrorClass::MongoshInvalidInputError, ErrorCode::NotConnected, "No connected database")
}

fn get_db(ctx: Ctx<'_>) -> Result<Object<'_>> {
    msh(&ctx).get::<_, Option<Object>>("currentDb")?.ok_or_else(|| no_database(&ctx))
}

pub fn require_mongo(ctx: Ctx<'_>) -> Result<Object<'_>> {
    get_db(ctx)?.get("_mongo")
}

pub(crate) fn set_current_db<'js>(ctx: Ctx<'js>, db: Object<'js>) -> Result<()> {
    let internals = msh(&ctx);
    if internals.get::<_, Option<Object>>("currentDb")?.as_ref() != Some(&db) {
        internals.remove("currentCursor")?;
    }
    internals.set("currentDb", db.clone())?;
    let rs: Constructor = internals.get("ReplicaSet")?;
    internals.set("rs", rs.construct::<_, Object>((db.clone(),))?)?;
    let sh: Constructor = internals.get("Shard")?;
    internals.set("sh", sh.construct::<_, Object>((db,))?)
}

fn set_db<'js>(ctx: Ctx<'js>, db: Value<'js>) -> Result<()> {
    let is_database = help::shell_type(&db)?.get::<Option<String>>()?.as_deref() == Some("Database");
    if !is_database {
        return Err(errors::coded(
            &ctx,
            ErrorClass::MongoshInvalidInputError,
            ErrorCode::InvalidOperation,
            "Cannot reassign 'db' to non-Database type",
        ));
    }
    set_current_db(ctx, db.get()?)
}

fn use_database<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let db = argument(&ctx, &args, 0);
    if db.is_undefined() {
        return Err(errors::invalid(&ctx, "Missing required argument at position 0 (Mongo.use)"));
    }
    call(&require_mongo(ctx)?, "use", (db,))
}

fn show_current<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let command = argument(&ctx, &args, 0);
    let arg = argument(&ctx, &args, 1);
    let mongo = require_mongo(ctx.clone())?;
    show::for_mongo(&ctx, mongo, command, arg)
}

fn iterate(ctx: Ctx<'_>) -> Result<Value<'_>> {
    let internals = msh(&ctx);
    if let Some(cursor) = internals.get::<_, Option<Object>>("currentCursor")? {
        call(&cursor, "_it", ())
    } else {
        internals.get::<_, Constructor>("CursorIterationResult")?.construct(())
    }
}

fn exit<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let code = argument(&ctx, &args, 0);
    crate::errors::validate_argument(&code, &[Arg::Number, Arg::Undefined], 0, "exit")?;
    let code = code.as_number().unwrap_or_default();
    native::exit_process(code as i32)
}

fn clear(ctx: Ctx<'_>) -> Result<()> {
    call::<Value>(&ctx.globals().get("console")?, "clear", ())?;
    Ok(())
}

fn js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}'
}

fn direct_parts(source: &str) -> Option<(&str, &str)> {
    let command = source.trim_matches(js_whitespace);
    let command = command.strip_suffix(';').unwrap_or(command);
    let first = command.find(js_whitespace).unwrap_or(command.len());
    let (name, args) = command.split_at(first);
    DIRECT_COMMANDS.contains(&name).then_some((name, args))
}

pub fn is_direct_command(source: &str) -> bool {
    direct_parts(source).is_some()
}

pub(crate) fn is_file_shell_command(source: &str) -> bool {
    direct_parts(source).is_some_and(|(name, args)| matches!(name, "use" | "show") && !args.trim().is_empty())
}

pub fn run_direct_command<'js>(ctx: &Ctx<'js>, source: &str) -> Result<Option<Value<'js>>> {
    let internals = msh(ctx);
    let Some((name, args)) = direct_parts(source) else { return Ok(None) };
    let mut values: Vec<&str> = args.split(js_whitespace).filter(|word| !word.is_empty()).collect();
    if args.ends_with(js_whitespace) {
        values.push("");
    }
    let commands: Object = internals.get("shellFunctions")?;
    let command: Function = commands.get(name)?;
    command.call((Rest(values),)).map(Some)
}

/// Evaluate files from both the CLI and the `load()` helper.
pub fn load_file<'js>(ctx: &Ctx<'js>, filename: &str) -> Result<bool> {
    let source = native::read_text_file(ctx, filename)?;
    engine::source::evaluate_file(ctx, &source, filename)?;
    Ok(true)
}

fn load<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<bool> {
    let filename = argument(&ctx, &args, 0);
    crate::errors::validate_argument(&filename, &[Arg::String], 0, "load")?;
    load_file(&ctx, &filename.get::<String>()?)
}

fn cat(ctx: Ctx<'_>, filename: String) -> Result<String> {
    native::read_text_file(&ctx, &filename)
}

fn read_file_sync<'js>(ctx: Ctx<'js>, filename: String, options: Value<'js>) -> Result<String> {
    let encoding = if let Some(options) = options.as_object() {
        options.get::<_, Option<String>>("encoding")?
    } else {
        options.get::<Option<String>>()?
    };
    if !encoding.is_some_and(|encoding| matches!(encoding.to_ascii_lowercase().as_str(), "utf8" | "utf-8")) {
        return Err(rquickjs::Exception::throw_type(&ctx, "fs.readFileSync requires UTF-8 encoding"));
    }
    native::read_text_file(&ctx, &filename)
}

pub fn connect_initial(ctx: &Ctx<'_>, uri: String, redacted: String) -> Result<()> {
    let input = Object::new(ctx.clone())?;
    input.set("__normalized", true)?;
    input.set("uri", uri)?;
    input.set("redacted", redacted)?;
    let internals = msh(ctx);
    let mongo: Object = internals.get::<_, Constructor>("Mongo")?.construct((input,))?;
    internals.set("mongo", mongo.clone())?;
    let db = call(&mongo, "getDB", (mongo.get::<_, Value>("_defaultDatabase")?,))?;
    set_current_db(ctx.clone(), db)
}

fn connect<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let uri = argument(&ctx, &args, 0);
    crate::errors::validate_argument(&uri, &[Arg::String], 0, "connect")?;
    let mongo: Object = msh(&ctx).get::<_, Constructor>("Mongo")?.construct((uri,))?;
    let username = argument(&ctx, &args, 1);
    let password = argument(&ctx, &args, 2);
    if !username.is_undefined() || !password.is_undefined() {
        let credentials = Object::new(ctx)?;
        credentials.set("username", username)?;
        credentials.set("password", password)?;
        call::<Value>(&mongo, "_reconnect", (credentials,))?;
    }
    call(&mongo, "getDB", (mongo.get::<_, Value>("_defaultDatabase")?,))
}

fn telemetry(ctx: &Ctx<'_>, state: &str) -> Result<String> {
    let config: Object = msh(ctx).get("config")?;
    config.get::<_, Object>("user")?.set("enableTelemetry", false)?;
    Ok(format!("Telemetry is not collected by mongo-sh; nothing to {state}."))
}

const PRINT_HELP: &str = "Prints the contents of an object to the output";
const CONNECT_HELP: &str = "Create a new connection and return the Database object. Usage: connect(URI, username [optional], password [optional])";

fn shell_help<'js>(ctx: &Ctx<'js>) -> Result<Function<'js>> {
    let attr = Array::new(ctx.clone())?;
    let show_help = concat!(
        "'show databases'/'show dbs': Print a list of all available databases\n",
        "'show collections'/'show tables': Print a list of all collections for current database\n",
        "'show profile': Prints system.profile information\n",
        "'show users': Print a list of all users for current database\n",
        "'show roles': Print a list of all roles for current database\n",
        "'show log <name>': Display log for current connection, if name is not set uses 'global'\n",
        "'show logs': Print all logger names."
    );
    for (index, (name, description)) in [
        ("use", "Set current database"),
        ("show", show_help),
        ("exit", "Quit the MongoDB shell with exit/exit()/.exit"),
        ("quit", "Quit the MongoDB shell with quit/quit()"),
        ("Mongo", "Create a new connection and return the Mongo object. Usage: new Mongo(URI, options [optional])"),
        ("connect", CONNECT_HELP),
        ("it", "result of the last line evaluated; use to further iterate"),
        ("version", "Shell version"),
        ("load", "Loads and runs a JavaScript file into the current shell environment"),
        ("passwordPrompt", "Prompts the user for a password"),
        ("sleep", "Sleep for the specified number of milliseconds"),
        ("print", PRINT_HELP),
        ("printjson", "Alias for print()"),
        ("convertShardKeyToHashed", "Returns the hashed value for the input using the same hashing function as a hashed index."),
        ("cls", "Clears the screen like console.clear()"),
        ("isInteractive", "Returns whether the shell will enter or has entered interactive mode"),
        ("config", "'config.get(<key>)'/'config.set(<key>, <value>)': Read or change shell settings such as displayBatchSize and inspectDepth"),
    ].into_iter().enumerate() {
        let entry = Object::new(ctx.clone())?;
        entry.set("name", name)?;
        entry.set("description", description)?;
        attr.set(index, entry)?;
    }
    let spec = Object::new(ctx.clone())?;
    spec.set("help", "Shell Help")?;
    spec.set("docs", msh(ctx).get::<_, Object>("docs")?.get::<_, Value>("manual")?)?;
    spec.set("attr", attr)?;
    help::help_with_metadata(spec)
}

fn register_globals<'js>(ctx: &Ctx<'js>, commands: &Object<'js>) -> Result<()> {
    let global = ctx.globals();
    let internals = msh(ctx);
    let install = |name, value: Value<'js>, enumerable| {
        let prop = Property::from(value).writable().configurable();
        global.prop(name, if enumerable { prop.enumerable() } else { prop })
    };
    commands.set(
        "sleep",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, Rest(args)| {
            let number: Function = ctx.globals().get("Number")?;
            let ms: f64 = number.call((argument(&ctx, &args, 0),))?;
            crate::scheduler::sleep(&ctx, ms)
        })?
        .with_name("sleep")?
        .with_length(1)?,
    )?;
    commands.set(
        "version",
        Function::new(ctx.clone(), |ctx: Ctx<'js>| msh(&ctx).get::<_, String>("version"))?.with_name("version")?,
    )?;
    commands.set(
        "isInteractive",
        Function::new(ctx.clone(), |ctx: Ctx<'js>| {
            msh(&ctx).get::<_, Object>("config")?.get::<_, Value>("interactive")
        })?
        .with_name("isInteractive")?,
    )?;
    commands.set(
        "passwordPrompt",
        Function::new(ctx.clone(), |ctx: Ctx<'js>| native::password_prompt(&ctx, Some("Enter password\n")))?
            .with_name("passwordPrompt")?,
    )?;
    commands.set("connect", Function::new(ctx.clone(), connect)?.with_name("connect")?.with_length(3)?)?;
    help::attach_help(&commands.get("print")?, "print({ some: \"value\" })", None, Some(PRINT_HELP))?;
    let docs: String = internals.get::<_, Object>("docs")?.get("manual")?;
    help::attach_help(&commands.get("connect")?, "", Some(&format!("{docs}/connect")), Some(CONNECT_HELP))?;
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
        "print",
        "printjson",
    ] {
        install(name, commands.get(name)?, true)?;
    }
    install("help", shell_help(ctx)?.into_value(), true)?;
    for (name, field) in
        [("console", "outputConsole"), ("Mongo", "Mongo"), ("config", "configObject"), ("DBQuery", "DBQuery")]
    {
        install(name, internals.get(field)?, true)?;
    }
    macro_rules! def {
        ($($name:literal($length:literal, $enumerable:literal) => $func:expr;)+) => {
            $(install($name, Function::new(ctx.clone(), $func)?.with_length($length)?.into_value(), $enumerable)?;)+
        };
    }
    def! {
        "enableTelemetry"(0, true) => |ctx: Ctx<'js>| telemetry(&ctx, "enable");
        "disableTelemetry"(0, true) => |ctx: Ctx<'js>| telemetry(&ctx, "disable");
        "convertShardKeyToHashed"(1, true) => |ctx: Ctx<'js>, Rest(args)| {
            let value = argument(&ctx, &args, 0);
            call::<Value>(&require_mongo(ctx)?, "convertShardKeyToHashed", (value,))
        };
        "buildInfo"(0, true) => |ctx: Ctx<'js>| {
            let info = Object::new(ctx.clone())?;
            info.set("version", msh(&ctx).get::<_, Value>("version")?)?;
            info.set("runtimeArch", std::env::consts::ARCH)?;
            info.set("runtimePlatform", std::env::consts::OS)?;
            info.set("runtime", "QuickJS")?;
            info.set("driver", "mongodb (Rust)")?;
            Ok::<_, Error>(info)
        };
        "edit"(0, true) => |ctx: Ctx<'js>| -> Result<()> {
            Err(errors::coded(&ctx, ErrorClass::MongoshUnimplementedError, ErrorCode::NotImplemented, "edit is not available in mongo-sh: there is no external editor integration"))
        };
        "snippet"(0, true) => |ctx: Ctx<'js>| -> Result<()> {
            Err(errors::coded(&ctx, ErrorClass::MongoshUnimplementedError, ErrorCode::NotImplemented, "snippet is not available in mongo-sh: the npm-based snippet system needs Node.js"))
        };
        "require"(1, true) => |ctx: Ctx<'js>, Rest(args)| -> Result<()> {
            let name = argument(&ctx, &args, 0);
            let json: Object = ctx.globals().get("JSON")?;
            let name: Coerced<String> = call(&json, "stringify", (name,))?;
            Err(errors::coded(&ctx, ErrorClass::MongoshUnimplementedError, ErrorCode::NotImplemented, format!("require({}) is not available: mongo-sh does not embed Node.js. Use load() for local scripts.", name.0)))
        };
    }
    install("tojson", commands.get("tojson")?, false)?;
    install("tojsononeline", commands.get("tojsononeline")?, false)?;
    def! {
        "hostname"(0, false) => crate::os_hostname;
        "pwd"(0, false) => native::cwd;
        "cd"(1, false) => |ctx: Ctx<'js>, Rest(args)| {
            let string: Function = ctx.globals().get("String")?;
            let path: String = string.call((argument(&ctx, &args, 0),))?;
            native::chdir(&ctx, &path)
        };
    }
    install("globalThis", global.clone().into_value(), false)
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let global = ctx.globals();
    let internals = msh(ctx);
    internals.set("mongo", Value::new_null(ctx.clone()))?;
    internals.set("currentDb", Value::new_null(ctx.clone()))?;
    internals.set("currentCursor", Value::new_null(ctx.clone()))?;
    engine::source::register(ctx)?;
    internals.set("setCurrentDb", Function::new(ctx.clone(), set_current_db)?)?;
    internals.set("requireMongo", Function::new(ctx.clone(), require_mongo)?)?;
    global.prop("db", Accessor::from(get_db).set(set_db).enumerable().configurable())?;
    for name in ["rs", "sh"] {
        global.prop(
            name,
            Accessor::from(move |ctx: Ctx<'js>| {
                get_db(ctx.clone())?;
                msh(&ctx).get::<_, Option<Object>>(name)?.ok_or_else(|| no_database(&ctx))
            })
            .set(move |ctx: Ctx<'js>, value: Value<'js>| {
                ctx.globals().prop(name, Property::from(value).writable().enumerable().configurable())
            })
            .enumerable()
            .configurable(),
        )?;
    }
    global.set("cat", Function::new(ctx.clone(), cat)?.with_name("cat")?.with_length(1)?)?;
    let fs = Object::new(ctx.clone())?;
    fs.set("readFileSync", Function::new(ctx.clone(), read_file_sync)?.with_name("readFileSync")?.with_length(2)?)?;
    global.set("fs", fs)?;
    let commands = Object::new(ctx.clone())?;
    commands.set("use", Function::new(ctx.clone(), use_database)?.with_name("use")?.with_length(1)?)?;
    commands.set("show", Function::new(ctx.clone(), show_current)?.with_name("show")?.with_length(2)?)?;
    commands.set("it", Function::new(ctx.clone(), iterate)?.with_name("it")?)?;
    let exit = Function::new(ctx.clone(), exit)?.with_name("exit")?.with_length(1)?;
    commands.set("exit", exit.clone())?;
    commands.set("quit", exit)?;
    commands.set("cls", Function::new(ctx.clone(), clear)?.with_name("cls")?)?;
    commands.set("load", Function::new(ctx.clone(), load)?.with_name("load")?.with_length(1)?)?;
    internals.prop("shellFunctions", Property::from(commands.clone()))?;
    internals.set("show", Function::new(ctx.clone(), show::binding)?)?;
    config::register(ctx)?;
    output::register(ctx)?;
    register_globals(ctx, &commands)
}

#[cfg(test)]
mod tests {
    use crate::engine::{evaluate, Engine, Input};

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
        let engine = crate::engine::Engine::new().unwrap();
        engine.context().with(|ctx| {
            let filename = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/parity/fixtures/throws.js");
            let parent = format!(
                r#"
                try {{ load({filename:?}); }} catch (error) {{
                    throw error;
                }}
            "#
            );
            let error = crate::engine::evaluate(&ctx, crate::engine::Input::Eval(&parent)).unwrap_err();
            let last = crate::engine::source::current(&ctx).unwrap().unwrap();
            assert_eq!(last.borrow().source, parent);
            let frame = crate::engine::source::of_error(error.as_object().unwrap()).unwrap().unwrap();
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
