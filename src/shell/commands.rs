//! The commands of the shell, such as `use`, `show` and `connect`.

use mongodb::bson::doc;
use rquickjs::{function::Rest, Ctx, Error, Function, Object, Result, Value};

use super::{editor, evaluate};
use crate::{
    classes::ShellClass,
    connection_string::ConnString,
    errors::{self, ArgumentType as Arg, ErrorClass, ErrorCode},
    handles::{Database, Mongo},
    js::{argument, call, js_state, number::to_i32, object, state, Builtin},
    process, session_log,
};

/// The commands that also work without parentheses.
pub(super) const DIRECT_COMMANDS: &[&str] = &["use", "show", "it", "exit", "quit", "cls", "edit", "snippet"];

/// The functions of the commands, whatever a script assigns to their names.
struct Commands<'js>(Object<'js>);

js_state!(Commands);

pub(crate) fn no_database(ctx: &Ctx<'_>) -> Error {
    errors::coded(ctx, ErrorClass::MongoshInvalidInputError, ErrorCode::NotConnected, "No connected database")
}

pub(super) fn get_db(ctx: Ctx<'_>) -> Result<Database<'_>> {
    crate::active::database(&ctx).ok_or_else(|| no_database(&ctx))
}

pub(crate) fn require_mongo(ctx: Ctx<'_>) -> Result<Mongo<'_>> {
    Ok(get_db(ctx)?.mongo())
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

pub(super) fn js_whitespace(ch: char) -> bool {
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
    let command: Function = state::<Commands>(ctx).0.get(name)?;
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

pub(super) fn cat(ctx: Ctx<'_>, filename: String) -> Result<String> {
    process::read_text_file(&ctx, &filename)
}

pub(crate) fn connect_initial(ctx: &Ctx<'_>, connection: &ConnString) -> Result<()> {
    let input = object!(ctx;
        "__normalized" => true, "uri" => connection.to_uri(), "redacted" => connection.to_redacted());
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
        let credentials = object!(&ctx; "username" => username, "password" => password);
        crate::mongo::reconnect(&mongo, &credentials)?;
    }
    mongo.default_database()
}

pub(super) fn change_directory<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let string: Function = Builtin::String.get(&ctx)?;
    let path: String = string.call((argument(&ctx, &args, 0),))?;
    process::chdir(&ctx, &path)
}

/// Add the commands to the functions that print.
pub(super) fn register<'js>(ctx: &Ctx<'js>, commands: Object<'js>) -> Result<()> {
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
        "snippet"(0) => crate::snippets::command;
    }
    commands.set("quit", commands.get::<_, Function>("exit")?)?;
    crate::js::install(ctx, Commands(commands))
}
