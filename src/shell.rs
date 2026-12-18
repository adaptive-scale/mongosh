//! Shell commands, active database state, and script loading.

use rquickjs::{
    function::{Flat, IntoArgs, Rest, This},
    object::{Accessor, Property},
    Constructor, Ctx, Error, FromJs, Function, Object, Result, Value,
};

use crate::{
    engine::{self, msh},
    errors, native,
};

const DIRECT_COMMANDS: &[&str] = &["use", "show", "it", "exit", "quit", "cls"];

fn call<'js, T: FromJs<'js>>(receiver: &Object<'js>, name: &str, args: impl IntoArgs<'js>) -> Result<T> {
    receiver.get::<_, Function>(name)?.call((This(receiver.clone()), Flat(args)))
}

fn argument<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> Value<'js> {
    args.get(index).cloned().unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}

fn shell_error(ctx: &Ctx<'_>, message: &str, code: &str) -> Error {
    match errors::construct(ctx, "MongoshInvalidInputError", (message, code)) {
        Ok(error) => ctx.throw(error.into_value()),
        Err(error) => error,
    }
}

fn no_database(ctx: &Ctx<'_>) -> Error {
    shell_error(ctx, "No connected database", "SHAPI-10004")
}

fn get_db(ctx: Ctx<'_>) -> Result<Object<'_>> {
    msh(&ctx).get::<_, Option<Object>>("currentDb")?.ok_or_else(|| no_database(&ctx))
}

pub fn require_mongo(ctx: Ctx<'_>) -> Result<Object<'_>> {
    get_db(ctx)?.get("_mongo")
}

fn set_current_db<'js>(ctx: Ctx<'js>, db: Object<'js>) -> Result<()> {
    let internals = msh(&ctx);
    internals.set("currentDb", db.clone())?;
    let rs: Constructor = internals.get("ReplicaSet")?;
    internals.set("rs", rs.construct::<_, Object>((db.clone(),))?)?;
    let sh: Constructor = internals.get("Shard")?;
    internals.set("sh", sh.construct::<_, Object>((db,))?)
}

fn set_db<'js>(ctx: Ctx<'js>, db: Value<'js>) -> Result<()> {
    let internals = msh(&ctx);
    let shell_type: Function = internals.get("typeOf")?;
    let is_database = shell_type.call::<_, Option<String>>((db.clone(),))?.as_deref() == Some("Database");
    if !is_database {
        return Err(shell_error(&ctx, "Cannot reassign 'db' to non-Database type", "COMMON-10002"));
    }
    set_current_db(ctx, db.get()?)
}

fn use_database<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let db = argument(&ctx, &args, 0);
    if db.is_undefined() {
        return Err(shell_error(&ctx, "Missing required argument at position 0 (Mongo.use)", "COMMON-10001"));
    }
    call(&require_mongo(ctx)?, "use", (db,))
}

fn show<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let command = argument(&ctx, &args, 0);
    let arg = argument(&ctx, &args, 1);
    let mongo = require_mongo(ctx.clone())?;
    msh(&ctx).get::<_, Function>("show")?.call((mongo, command, arg))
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
    let code = if let Some(code) = code.as_number() {
        code
    } else {
        ctx.globals().get::<_, Function>("Number")?.call((code,))?
    };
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

pub fn run_direct_command<'js>(ctx: &Ctx<'js>, source: &str) -> Result<Option<Value<'js>>> {
    let internals = msh(ctx);
    internals.set("lastSource", source)?;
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
    let global = ctx.globals();
    let previous_filename: Value = global.get("__filename")?;
    let previous_dirname: Value = global.get("__dirname")?;
    let dirname = match filename.rfind(['/', '\\']) {
        None => ".",
        Some(0) => "/",
        Some(slash) => &filename[..slash],
    };
    global.set("__filename", filename)?;
    global.set("__dirname", dirname)?;
    let result = msh(ctx)
        .set("lastSource", source.as_str())
        .and_then(|()| engine::eval_user(ctx, &source, filename).map_err(|thrown| ctx.throw(thrown)));
    // Take the exception off the engine while running cleanup, since a
    // setter invoked during cleanup can throw a different exception.
    let thrown = matches!(result, Err(Error::Exception)).then(|| ctx.catch());
    global.set("__filename", previous_filename)?;
    global.set("__dirname", previous_dirname)?;
    if let Some(thrown) = thrown {
        return Err(ctx.throw(thrown));
    }
    result.map(|_| true)
}

fn load<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<bool> {
    let filename = argument(&ctx, &args, 0);
    if filename.is_undefined() {
        return Err(shell_error(&ctx, "Missing required argument at position 0 (load)", "COMMON-10001"));
    }
    if !filename.is_string() {
        let kind = if filename.is_number() {
            "number"
        } else if filename.is_function() {
            "function"
        } else if filename.is_object() || filename.is_null() {
            "object"
        } else if filename.is_bool() {
            "boolean"
        } else {
            filename.type_name()
        };
        let message = format!("Argument at position 0 must be of type string, got {kind} instead (load)");
        return Err(shell_error(&ctx, &message, "COMMON-10001"));
    }
    load_file(&ctx, &filename.get::<String>()?)
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let global = ctx.globals();
    let internals = msh(ctx);
    internals.set("currentDb", Value::new_null(ctx.clone()))?;
    internals.set("currentCursor", Value::new_null(ctx.clone()))?;
    internals.set("lastSource", Value::new_null(ctx.clone()))?;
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
    let commands = Object::new(ctx.clone())?;
    commands.set("use", Function::new(ctx.clone(), use_database)?.with_name("use")?.with_length(1)?)?;
    commands.set("show", Function::new(ctx.clone(), show)?.with_name("show")?.with_length(2)?)?;
    commands.set("it", Function::new(ctx.clone(), iterate)?.with_name("it")?)?;
    let exit = Function::new(ctx.clone(), exit)?.with_name("exit")?.with_length(1)?;
    commands.set("exit", exit.clone())?;
    commands.set("quit", exit)?;
    commands.set("cls", Function::new(ctx.clone(), clear)?.with_name("cls")?)?;
    commands.set("load", Function::new(ctx.clone(), load)?.with_name("load")?.with_length(1)?)?;
    internals.prop("shellFunctions", Property::from(commands))
}

#[cfg(test)]
mod tests {
    use crate::engine::{eval_input, Engine};

    #[test]
    fn bare_commands_keep_the_shell_binding_after_user_shadowing() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            eval_input(&ctx, "globalThis.use = name => 'custom: ' + name", "<test>").unwrap();
            let result = eval_input(&ctx, "use('test')", "<test>").unwrap();
            assert_eq!(result.get::<String>().unwrap(), "custom: test");
            let error = eval_input(&ctx, "use test;", "<test>").unwrap_err().get::<rquickjs::Object>().unwrap();
            assert_eq!(error.get::<_, String>("code").unwrap(), "SHAPI-10004");
        });
    }
}
