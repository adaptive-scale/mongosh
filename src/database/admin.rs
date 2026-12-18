//! Database-level server administration and diagnostic commands.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Atom, Coerced, Constructor, Ctx, Error, Function, Object, Result, Value,
};

use super::{argument, assign, call, command_result, invalid, mongo, pick, required, runtime_error, truthy, without};
use crate::engine::msh;
use crate::js::object;

fn current_operations<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Array<'js>> {
    let ctx = db.ctx();
    let options = argument(ctx, &args, 0);
    let (all, own) = if let Some(all) = options.as_bool() {
        (all, false)
    } else {
        let object: Object = options.clone().get()?;
        (object.get::<_, Coerced<bool>>("$all")?.0, object.get::<_, Coerced<bool>>("$ownOps")?.0)
    };
    let current = object!(ctx; "allUsers" => !own, "idleConnections" => all, "truncateOps" => false);
    let pipeline = Array::new(ctx.clone())?;
    pipeline.set(0, object!(ctx; "$currentOp" => current.clone()))?;
    if let Some(options) = options.as_object().filter(|_| !options.is_function()) {
        pipeline.set(1, object!(ctx; "$match" => without(options, &["$ownOps", "$all"])?))?;
    }
    let admin: Object = call(&db, "getSiblingDB", ("admin",))?;
    let aggregate = || {
        let ctor: Constructor = msh(ctx).get("AggregationCursor")?;
        let read = object!(ctx; "readPreference" => object!(ctx; "mode" => "primaryPreferred"));
        let cursor: Object =
            ctor.construct((mongo(&db)?, admin.clone(), Value::new_null(ctx.clone()), pipeline.clone(), read))?;
        call(&cursor, "toArray", ())
    };
    match aggregate() {
        Err(Error::Exception) => {
            let error = ctx.catch();
            if let Some(object) = error.as_object() {
                let code: Option<String> = object.get("codeName")?;
                let message = object.get::<_, Coerced<String>>("errmsg")?.0;
                if code.as_deref() == Some("FailedToParse") && message.contains("unrecognized option 'truncateOps'") {
                    current.remove("truncateOps")?;
                    return aggregate();
                }
            }
            Err(ctx.throw(error))
        }
        result => result,
    }
}

fn current_op<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let options = argument(ctx, &args, 0);
    let options = if options.is_undefined() { Object::new(ctx.clone())?.into_value() } else { options };
    let operations: Value = call(&db, "_currentOperations", (options,))?;
    Ok(object!(ctx; "inprog" => operations, "ok" => 1))
}

fn bare_command<'js>(db: Object<'js>, admin: bool, command: &str, value: i32) -> Result<Value<'js>> {
    call(&db, if admin { "_adminRun" } else { "_run" }, (object!(db.ctx(); command => value),))
}

fn admin_options<'js>(db: Object<'js>, Rest(args): Rest<Value<'js>>, method: &str) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let cmd = assign(ctx, (object!(ctx; method => 1), argument(ctx, &args, 0)))?;
    call(&db, "_adminRun", (cmd,))
}

fn field<'js>(db: &Object<'js>, reply: Value<'js>, command: &str, name: &str) -> Result<Value<'js>> {
    if let Some(reply) = reply.as_object() {
        let value: Value = reply.get(name)?;
        if !value.is_undefined() {
            return Ok(value);
        }
        let message: Value = reply.get("errmsg")?;
        let message = if truthy(&message)? { message.get::<Coerced<String>>()?.0 } else { String::new() };
        return Err(runtime_error(db.ctx(), format!("Error running command {command} {message}")));
    }
    Err(runtime_error(db.ctx(), format!("Error running command {command} ")))
}

fn build_info<'js>(db: Object<'js>, name: &str) -> Result<Value<'js>> {
    let reply: Value = call(&db, "_adminRun", (object!(db.ctx(); "buildInfo" => 1),))?;
    field(&db, reply, "serverBuildInfo", name)
}

fn hello(This(db): This<Object<'_>>) -> Result<Value<'_>> {
    let ctx = db.ctx();
    match call(&db, "_run", (object!(ctx; "hello" => 1),)) {
        Err(Error::Exception) => {
            let error = ctx.catch();
            if error.as_object().is_some_and(|error| {
                error.get::<_, Option<String>>("codeName").is_ok_and(|code| code.as_deref() == Some("CommandNotFound"))
            }) {
                let reply: Object = call(&db, "isMaster", ())?;
                reply.remove("ismaster")?;
                Ok(reply.into_value())
            } else {
                Err(ctx.throw(error))
            }
        }
        result => result,
    }
}

fn stats<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let value = argument(ctx, &args, 0);
    let options = if value.is_number() {
        object!(ctx; "scale" => value)
    } else {
        assign(ctx, (Object::new(ctx.clone())?, value))?
    };
    let mut scale: Value = options.get("scale")?;
    if scale.is_undefined() {
        scale = Value::new_int(ctx.clone(), 1);
    }
    let command = object!(ctx; "dbStats" => 1, "scale" => scale);
    let options = pick(ctx, options.into_value(), &["freeStorage"])?;
    let command = assign(ctx, (command, options))?;
    call(&db, "_run", (command,))
}

fn rotate<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let cmd = object!(ctx; "rotateCertificates" => 1);
    let message = argument(ctx, &args, 0);
    if !message.is_undefined() {
        cmd.set("message", message)?;
    }
    call(&db, "_adminRun", (cmd,))
}

fn collection_stats<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let scale = argument(ctx, &args, 0);
    let scale = if scale.is_undefined() { Value::new_int(ctx.clone(), 1) } else { scale };
    if scale.as_number().is_none_or(|value| value < 1.0) {
        return Err(invalid(ctx, format!("scale has to be a number >=1, got {}", scale.get::<Coerced<String>>()?.0)));
    }
    let names: Array = call(&db, "getCollectionNames", ())?;
    let report = Object::new(ctx.clone())?;
    for name in names.iter::<String>() {
        let name = name?;
        let collection: Object = call(&db, "getCollection", (name.as_str(),))?;
        let stats: Value = call(&collection, "stats", (scale.clone(),))?;
        report.set(name, stats)?;
    }
    command_result(ctx, "StatsResult", report)
}

fn set_profiling<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = db.ctx();
    required(ctx, &args, "setProfilingLevel", 1)?;
    let level = argument(ctx, &args, 0);
    let number = level.get::<Coerced<f64>>()?.0;
    if number < 0.0 || number > 2.0 {
        return Err(invalid(ctx, format!("Input level {} is out of range [0..2]", level.get::<Coerced<String>>()?.0)));
    }
    let options = argument(ctx, &args, 1);
    let cmd = object!(ctx; "profile" => level);
    let cmd = if options.is_number() {
        cmd.set("slowms", options)?;
        cmd
    } else {
        assign(ctx, (cmd, options))?
    };
    call(&db, "_run", (cmd,))
}

fn set_log_level<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = db.ctx();
    required(ctx, &args, "setLogLevel", 1)?;
    let component = argument(ctx, &args, 1);
    let mut doc = object!(ctx; "verbosity" => argument(ctx, &args, 0));
    if let Some(component) = component.as_string() {
        for name in component.to_string()?.split('.').rev() {
            let wrapped = Object::new(ctx.clone())?;
            wrapped.prop(name, Property::from(doc).writable().enumerable().configurable())?;
            doc = wrapped;
        }
    } else if !component.is_undefined() {
        return Err(invalid(
            ctx,
            format!("setLogLevel component must be a string: got {}", crate::js::typeof_name(&component)),
        ));
    }
    call(&db, "_adminRun", (object!(ctx; "setParameter" => 1, "logComponentVerbosity" => doc),))
}

fn command_help<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = db.ctx();
    required(ctx, &args, "commandHelp", 1)?;
    let cmd = Object::new(ctx.clone())?;
    let name = Atom::from_value(ctx.clone(), &argument(ctx, &args, 0))?;
    cmd.prop(name, Property::from(1).writable().enumerable().configurable())?;
    cmd.set("help", true)?;
    let reply = call(&db, "_run", (cmd,))?;
    field(&db, reply, "commandHelp", "help")
}

fn list_commands(This(db): This<Object<'_>>) -> Result<Value<'_>> {
    let ctx = db.ctx();
    let reply = call(&db, "_run", (object!(ctx; "listCommands" => 1),))?;
    let commands: Object = field(&db, reply, "listCommands", "commands")?.get()?;
    for entry in commands.props::<String, Object>() {
        let (_, cmd) = entry?;
        for (old, new) in [("slaveOk", "secondaryOk"), ("slaveOverrideOk", "secondaryOverrideOk")] {
            let value: Value = cmd.get(old)?;
            if !value.is_undefined() {
                if cmd.get::<_, Value>(new)?.is_undefined() {
                    cmd.set(new, value)?;
                }
                cmd.remove(old)?;
            }
        }
    }
    command_result(ctx, "ListCommandsResult", commands)
}

fn last_error<'js>(db: Object<'js>, Rest(args): Rest<Value<'js>>, full: bool) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let name = if full { "getLastErrorObj" } else { "getLastError" };
    let deprecated: Function = msh(ctx).get("deprecated")?;
    deprecated.call::<_, ()>((format!("Database.{name}() is deprecated and will be removed in the future."),))?;
    let cmd = object!(ctx; "getlasterror" => 1);
    for (index, key) in ["w", "wtimeout"].into_iter().enumerate() {
        let arg = argument(ctx, &args, index);
        if truthy(&arg)? {
            cmd.set(key, arg)?;
        }
    }
    if full {
        let journal = argument(ctx, &args, 2);
        if !journal.is_undefined() {
            cmd.set("j", journal)?;
        }
    }
    match call::<Object>(&db, "_run", (cmd,)) {
        Ok(reply) if full => Ok(reply.into_value()),
        Ok(reply) => {
            let error: Value = reply.get("err")?;
            Ok(if truthy(&error)? { error } else { Value::new_null(ctx.clone()) })
        }
        Err(Error::Exception) => {
            let error = ctx.catch();
            let error: Object = error.get()?;
            if full {
                let result = Object::new(ctx.clone())?;
                for key in ["ok", "errmsg", "code", "codeName"] {
                    result.set(key, error.get::<_, Value>(key)?)?;
                }
                Ok(result.into_value())
            } else {
                let message: Value = error.get("errmsg")?;
                Ok(if truthy(&message)? { message } else { Value::new_null(ctx.clone()) })
            }
        }
        Err(error) => Err(error),
    }
}

pub fn register<'js>(ctx: &Ctx<'js>, proto: &Object<'js>, methods: &Object<'js>) -> Result<()> {
    macro_rules! def {
        ($($name:literal($length:literal) => $func:expr $(, $description:literal)?;)+) => {
            $(
                proto.prop($name, Property::from(Function::new(ctx.clone(), $func)?.with_name($name)?.with_length($length)?)
                    .writable().configurable())?;
                $(methods.set($name, $description)?;)?
            )+
        };
    }
    def! {
        "_currentOperations"(1) => current_operations;
        "currentOp"(1) => current_op, "Lists the operations currently running on the server.";
        "killOp"(1) => |This(db): This<Object<'js>>, Rest(args)| {
            call::<Value>(&db, "_adminRun", (object!(db.ctx(); "killOp" => 1, "op" => argument(db.ctx(), &args, 0)),))
        }, "Asks the server to stop the operation with the given id.";
        "shutdownServer"(1) => |This(db), args| admin_options(db, args, "shutdown"), "Shuts the server down cleanly. Must be run by an authorised user.";
        "fsyncLock"(0) => |This(db): This<Object<'js>>| {
            call::<Value>(&db, "_adminRun", (object!(db.ctx(); "fsync" => 1, "lock" => true),))
        }, "Flushes data to disk and blocks writes until fsyncUnlock().";
        "fsyncUnlock"(0) => |This(db)| bare_command(db, true, "fsyncUnlock", 1), "Releases the lock taken by fsyncLock().";
        "version"(0) => |This(db)| build_info(db, "version"), "Returns the version of the server.";
        "serverBits"(0) => |This(db)| build_info(db, "bits"), "Returns whether the server is a 32 or 64 bit build.";
        "isMaster"(0) => |This(db)| bare_command(db, false, "isMaster", 1), "Legacy form of hello().";
        "hello"(0) => hello, "Returns the role of the server in its deployment.";
        "serverBuildInfo"(0) => |This(db)| bare_command(db, true, "buildInfo", 1), "Returns the build details of the server.";
        "serverStatus"(1) => |This(db), args| admin_options(db, args, "serverStatus"), "Returns an overview of the state of the server process.";
        "stats"(1) => stats, "Returns storage statistics for the database.";
        "hostInfo"(0) => |This(db)| bare_command(db, true, "hostInfo", 1), "Returns information about the machine the server runs on.";
        "serverCmdLineOpts"(0) => |This(db)| bare_command(db, true, "getCmdLineOpts", 1), "Returns the options the server was started with.";
        "rotateCertificates"(1) => rotate, "Reloads the TLS certificates of the server from disk.";
        "printCollectionStats"(1) => collection_stats, "Prints the statistics of every collection in the database.";
        "getProfilingStatus"(0) => |This(db)| bare_command(db, false, "profile", -1), "Returns the current profiler level and thresholds.";
        "setProfilingLevel"(2) => set_profiling, "Sets the profiler level (0, 1 or 2) and its options.";
        "setLogLevel"(2) => set_log_level, "Sets the log verbosity, optionally for one log component.";
        "getLogComponents"(0) => |This(db): This<Object<'js>>| {
            let command = object!(db.ctx(); "getParameter" => 1, "logComponentVerbosity" => 1);
            let reply = call(&db, "_adminRun", (command,))?;
            field(&db, reply, "", "logComponentVerbosity")
        }, "Returns the verbosity of each log component.";
        "commandHelp"(1) => command_help, "Returns the help text of a database command.";
        "listCommands"(0) => list_commands, "Lists the commands the server supports.";
        "getLastErrorObj"(3) => |This(db), args| last_error(db, args, true), "Deprecated. Returns the status of the last operation on this connection.";
        "getLastError"(2) => |This(db), args| last_error(db, args, false), "Deprecated. Returns the error message of the last operation, or null.";
    }
    Ok(())
}
