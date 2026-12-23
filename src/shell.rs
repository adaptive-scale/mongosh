//! Shell commands, active database state, and script loading.

use mongodb::bson::doc;
use rquickjs::{
    function::{Opt, Rest},
    object::{Accessor, Property},
    Array, Ctx, Error, Function, Object, Result, Value,
};

use crate::{
    classes::ShellClass,
    errors::{self, ArgumentType as Arg, ErrorClass, ErrorCode},
    handles::{Database, Mongo},
    help,
    js::{argument, call, js_state, number::to_i32, object, Builtin},
    process, session_log,
};

mod config;
pub(crate) mod editor;
pub(crate) mod evaluate;
pub(crate) mod interactive;
mod log;
pub(crate) mod output;
pub(crate) mod script;

const DIRECT_COMMANDS: &[&str] = &["use", "show", "it", "exit", "quit", "cls", "edit"];

pub(crate) fn no_database(ctx: &Ctx<'_>) -> Error {
    errors::coded(ctx, ErrorClass::MongoshInvalidInputError, ErrorCode::NotConnected, "No connected database")
}

fn get_db(ctx: Ctx<'_>) -> Result<Database<'_>> {
    crate::active::database(&ctx).ok_or_else(|| no_database(&ctx))
}

pub(crate) fn require_mongo(ctx: Ctx<'_>) -> Result<Mongo<'_>> {
    Ok(get_db(ctx)?.mongo())
}

fn set_db<'js>(ctx: Ctx<'js>, db: Value<'js>) -> Result<()> {
    let Some(db) = Database::find(db) else {
        return Err(errors::coded(
            &ctx,
            ErrorClass::MongoshInvalidInputError,
            ErrorCode::InvalidOperation,
            "Cannot reassign 'db' to non-Database type",
        ));
    };
    crate::active::set_database(&ctx, db)
}

fn use_database<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let db = argument(&ctx, &args, 0);
    if db.is_undefined() {
        return Err(errors::invalid(&ctx, "Missing required argument at position 0 (Mongo.use)"));
    }
    let mongo = require_mongo(ctx)?;
    call(&mongo, "use", (db,))
}

fn show_current<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let command = argument(&ctx, &args, 0);
    let arg = argument(&ctx, &args, 1);
    let mongo = require_mongo(ctx.clone())?;
    crate::mongo::show::for_mongo(&ctx, &mongo, command, arg)
}

fn iterate(ctx: Ctx<'_>) -> Result<Value<'_>> {
    if let Some(cursor) = crate::active::cursor(&ctx) {
        call(&cursor, "_it", ())
    } else {
        ShellClass::CursorIterationResult.construct(&ctx, ())
    }
}

fn exit<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let code = argument(&ctx, &args, 0);
    errors::validate_argument(&code, &[Arg::Number, Arg::Undefined], 0, "exit")?;
    let code = to_i32(code.as_number().unwrap_or_default());
    crate::node::emit_exit(&ctx, code)?;
    process::exit_process(code)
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

pub(crate) fn is_direct_command(source: &str) -> bool {
    direct_parts(source).is_some()
}

pub(crate) fn is_file_shell_command(source: &str) -> bool {
    direct_parts(source).is_some_and(|(name, args)| matches!(name, "use" | "show") && !args.trim().is_empty())
}

pub(crate) fn run_direct_command<'js>(ctx: &Ctx<'js>, source: &str) -> Result<Option<Value<'js>>> {
    let Some((name, args)) = direct_parts(source) else { return Ok(None) };
    if name == "edit" {
        // Its argument is code, not words.
        return editor::edit(ctx, args.trim_matches(js_whitespace)).map(|()| Some(Value::new_undefined(ctx.clone())));
    }
    let mut values: Vec<&str> = args.split(js_whitespace).filter(|word| !word.is_empty()).collect();
    if args.ends_with(js_whitespace) {
        values.push("");
    }
    let command: Function = crate::js::state::<Commands>(ctx).0.get(name)?;
    command.call((Rest(values),)).map(Some)
}

/// Evaluate files from both the CLI and the `load()` helper.
pub(crate) fn load_file<'js>(ctx: &Ctx<'js>, filename: &str) -> Result<bool> {
    session_log::event(session_log::Event::LoadFile, Some(doc! { "filename": filename }));
    let source = process::read_text_file(ctx, filename)?;
    evaluate::evaluate_file(ctx, &source, filename)?;
    Ok(true)
}

fn load<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<bool> {
    let filename = argument(&ctx, &args, 0);
    errors::validate_argument(&filename, &[Arg::String], 0, "load")?;
    load_file(&ctx, &filename.get::<String>()?)
}

fn cat(ctx: Ctx<'_>, filename: String) -> Result<String> {
    process::read_text_file(&ctx, &filename)
}

pub(crate) fn connect_initial(ctx: &Ctx<'_>, uri: String, redacted: String) -> Result<()> {
    let input = Object::new(ctx.clone())?;
    input.set("__normalized", true)?;
    input.set("uri", uri)?;
    input.set("redacted", redacted)?;
    let mongo: Mongo = ShellClass::Mongo.construct(ctx, (input,)).map_err(|error| suggest_device_flow(ctx, error))?;
    crate::active::set_database(ctx, mongo.default_database()?)
}

/// The user can be on a machine without a browser, and not know the other way to sign in.
fn suggest_device_flow(ctx: &Ctx<'_>, error: Error) -> Error {
    const HINT: &str = "Consider specifying --oidcFlows=auth-code,device-auth if you are running mongo-sh in an \
                        environment without browser access.";
    if !error.is_exception() || crate::settings::startup(ctx).oidc.allows_device_flow() {
        return error;
    }
    let thrown = ctx.catch();
    if errors::is_instance(&thrown, ErrorClass::MongoDBOIDCError).unwrap_or(false) {
        if let Some(error) = thrown.as_object() {
            let message: String = error.get("message").unwrap_or_default();
            let _ = error.set("message", format!("{message}\n{HINT}"));
        }
    }
    ctx.throw(thrown)
}

fn connect<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Database<'js>> {
    let uri = argument(&ctx, &args, 0);
    errors::validate_argument(&uri, &[Arg::String], 0, "connect")?;
    let mongo: Mongo = ShellClass::Mongo.construct(&ctx, (uri,))?;
    let username = argument(&ctx, &args, 1);
    let password = argument(&ctx, &args, 2);
    if !username.is_undefined() || !password.is_undefined() {
        let credentials = Object::new(ctx)?;
        credentials.set("username", username)?;
        credentials.set("password", password)?;
        crate::mongo::reconnect(&mongo, &credentials)?;
    }
    mongo.default_database()
}

fn telemetry(ctx: &Ctx<'_>, state: &str) -> Result<String> {
    crate::settings::user(ctx).set("enableTelemetry", false)?;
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
    spec.set("docs", help::MANUAL)?;
    spec.set("attr", attr)?;
    help::help_with_metadata(spec)
}

fn register_commands<'js>(ctx: &Ctx<'js>, commands: &Object<'js>) -> Result<()> {
    macro_rules! commands {
        ($($name:literal($length:literal) => $func:expr;)+) => {
            $(commands.set($name, Function::new(ctx.clone(), $func)?.with_name($name)?.with_length($length)?)?;)+
        };
    }
    commands! {
        "use"(1) => use_database;
        "show"(2) => show_current;
        "it"(0) => iterate;
        "exit"(1) => exit;
        "cls"(0) => clear;
        "load"(1) => load;
        "sleep"(1) => |ctx: Ctx<'js>, Rest(args)| {
            let number: Function = Builtin::Number.get(&ctx)?;
            let ms: f64 = number.call((argument(&ctx, &args, 0),))?;
            crate::scheduler::sleep(&ctx, ms)
        };
        "version"(0) => || env!("CARGO_PKG_VERSION");
        "isInteractive"(0) => |ctx: Ctx<'js>| crate::settings::startup(&ctx).interactive;
        "passwordPrompt"(0) => |ctx: Ctx<'js>| process::password_prompt(&ctx, Some("Enter password\n"));
        "connect"(3) => connect;
    }
    commands.set("quit", commands.get::<_, Function>("exit")?)?;
    help::attach_help(&commands.get("print")?, "print({ some: \"value\" })", None, Some(PRINT_HELP))?;
    let page = format!("{}/connect", help::MANUAL);
    help::attach_help(&commands.get("connect")?, "", Some(&page), Some(CONNECT_HELP))
}

fn unavailable(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    errors::coded(ctx, ErrorClass::MongoshUnimplementedError, ErrorCode::NotImplemented, message)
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

fn change_directory<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let string: Function = Builtin::String.get(&ctx)?;
    let path: String = string.call((argument(&ctx, &args, 0),))?;
    process::chdir(&ctx, &path)
}

fn register_globals<'js>(ctx: &Ctx<'js>, commands: &Object<'js>, console: Object<'js>) -> Result<()> {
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
        "print",
        "printjson",
    ] {
        install(name, commands.get(name)?, true)?;
    }
    install("help", shell_help(ctx)?.into_value(), true)?;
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
            let mongo = require_mongo(ctx)?;
            call::<Value>(&mongo, "convertShardKeyToHashed", (value,))
        };
        "buildInfo"(0, true) => build_info;
        "edit"(1, true) => |ctx: Ctx<'js>, Opt(code): Opt<String>| editor::edit(&ctx, code.unwrap_or_default().trim());
        "snippet"(0, true) => |ctx: Ctx<'js>| -> Result<()> {
            Err(unavailable(&ctx, "snippet is not available in mongo-sh: the npm-based snippet system needs Node.js"))
        };
    }
    install("tojson", commands.get("tojson")?, false)?;
    install("tojsononeline", commands.get("tojsononeline")?, false)?;
    def! {
        "hostname"(0, false) => crate::os_hostname;
        "pwd"(0, false) => process::cwd;
        "cd"(1, false) => change_directory;
    }
    install("globalThis", global.clone().into_value(), false)
}

/// The commands that also work without parentheses.
struct Commands<'js>(Object<'js>);

js_state!(Commands);

pub(crate) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let global = ctx.globals();
    global.prop("db", Accessor::from(get_db).set(set_db).enumerable().configurable())?;
    type Select = for<'js> fn(&Ctx<'js>) -> Option<Object<'js>>;
    let helpers: [(&str, Select); 3] =
        [("rs", crate::active::replica_set), ("sh", crate::active::sharding), ("sp", crate::active::streams)];
    for (name, helper) in helpers {
        global.prop(
            name,
            Accessor::from(move |ctx: Ctx<'js>| match helper(&ctx) {
                Some(helper) => Ok(helper),
                None if name == "sp" => crate::streams::disconnected(&ctx),
                None => Err(no_database(&ctx)),
            })
            .set(move |ctx: Ctx<'js>, value: Value<'js>| {
                ctx.globals().prop(name, Property::from(value).writable().enumerable().configurable())
            })
            .enumerable()
            .configurable(),
        )?;
    }
    global.set("cat", Function::new(ctx.clone(), cat)?.with_name("cat")?.with_length(1)?)?;
    editor::register(ctx)?;
    let commands = Object::new(ctx.clone())?;
    output::register_commands(ctx, &commands)?;
    register_commands(ctx, &commands)?;
    let console = output::console::register(ctx)?;
    register_globals(ctx, &commands, console)?;
    crate::js::install(ctx, Commands(commands))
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
