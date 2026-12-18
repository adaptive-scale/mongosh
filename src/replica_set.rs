//! Replica set administration bindings for the shell's `rs` object.

use rquickjs::{
    function::{Flat, IntoArgs, Rest, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Error, Exception, FromJs, Function, Object, Result, Symbol, Value,
};

use crate::{engine::msh, errors, help, native, shell_core::strict_equal};

fn call<'js, T: FromJs<'js>>(receiver: &Object<'js>, name: &str, args: impl IntoArgs<'js>) -> Result<T> {
    receiver.get::<_, Function>(name)?.call((This(receiver.clone()), Flat(args)))
}

fn database<'js>(receiver: &Object<'js>) -> Result<Object<'js>> {
    receiver.get("_database")
}

fn mongo<'js>(receiver: &Object<'js>) -> Result<Object<'js>> {
    database(receiver)?.get("_mongo")
}

fn command<'js>(ctx: &Ctx<'js>, name: &str, value: impl rquickjs::IntoJs<'js>) -> Result<Object<'js>> {
    let command = Object::new(ctx.clone())?;
    command.set(name, value)?;
    Ok(command)
}

fn argument<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> Value<'js> {
    args.get(index).cloned().unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}

fn invalid_input(ctx: &Ctx<'_>, message: String) -> Error {
    thrown(ctx, "MongoshInvalidInputError", &message, "COMMON-10001")
}

fn thrown(ctx: &Ctx<'_>, class: &str, message: &str, code: &str) -> Error {
    match errors::construct(ctx, class, (message, code)) {
        Ok(error) => ctx.throw(error.into_value()),
        Err(error) => error,
    }
}

fn require(ctx: &Ctx<'_>, value: &Value<'_>, index: usize, name: &str) -> Result<()> {
    if value.is_undefined() {
        return Err(invalid_input(ctx, format!("Missing required argument at position {index} (ReplicaSet.{name})")));
    }
    Ok(())
}

fn json_stringify<'js>(ctx: &Ctx<'js>, value: impl rquickjs::IntoJs<'js>) -> Result<String> {
    let json: Object = ctx.globals().get("JSON")?;
    Ok(call::<Coerced<String>>(&json, "stringify", (value,))?.0)
}

fn new_replica_set<'js>(ctx: Ctx<'js>, database: Object<'js>) -> Result<Object<'js>> {
    let object = Object::new(ctx)?;
    object.prop("_database", Property::from(database).writable().configurable())?;
    Ok(object)
}

fn printable(This(receiver): This<Object<'_>>) -> Result<String> {
    let uri: Coerced<String> = mongo(&receiver)?.get("_redactedUri")?;
    let name: Coerced<String> = database(&receiver)?.get("_name")?;
    Ok(format!("ReplicaSet class connected to {} via db {}", uri.0, name.0))
}

fn admin<'js>(This(receiver): This<Object<'js>>, cmd: Object<'js>) -> Result<Value<'js>> {
    let opts = Object::new(receiver.ctx().clone())?;
    call(&mongo(&receiver)?, "_run", ("admin", cmd, opts))
}

fn get_config<'js>(This(receiver): This<Object<'js>>) -> Result<Value<'js>> {
    let ctx = receiver.ctx();
    let reply: Result<Object> = call(&receiver, "_admin", (command(ctx, "replSetGetConfig", 1)?,));
    match reply {
        Ok(reply) => {
            let config: Value = reply.get("config")?;
            if config.is_undefined() {
                return Err(thrown(
                    ctx,
                    "MongoshRuntimeError",
                    "Documented returned from command replSetGetConfig does not contain 'config'",
                    "COMMON-10004",
                ));
            }
            Ok(config)
        }
        Err(Error::Exception) => {
            let error = ctx.catch();
            if let Some(object) = error.as_object() {
                let code: Option<String> = object.get("codeName")?;
                let message: Coerced<String> = object.get("message")?;
                if code.as_deref() == Some("CommandNotFound") || message.0.contains("no such cmd") {
                    let local: Object = call(&database(&receiver)?, "getSiblingDB", ("local",))?;
                    let collection: Object = call(&local, "getCollection", ("system.replset",))?;
                    let doc: Value = call(&collection, "findOne", ())?;
                    if doc.is_null() {
                        return Err(thrown(
                            ctx,
                            "MongoshRuntimeError",
                            "No documents in local.system.replset",
                            "COMMON-10004",
                        ));
                    }
                    return Ok(doc);
                }
            }
            Err(ctx.throw(error))
        }
        Err(error) => Err(error),
    }
}

fn initiate<'js>(This(receiver): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = receiver.ctx();
    let mut config = argument(ctx, &args, 0);
    if config.is_undefined() {
        config = Object::new(ctx.clone())?.into_value();
    }
    call(&receiver, "_admin", (command(ctx, "replSetInitiate", config)?,))
}

fn config<'js>(This(receiver): This<Object<'js>>) -> Result<Value<'js>> {
    call(&receiver, "_getConfig", ())
}

fn reconfig<'js>(This(receiver): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = receiver.ctx();
    let config = argument(ctx, &args, 0);
    require(ctx, &config, 0, "reconfig")?;
    let current: Object = call(&receiver, "_getConfig", ())?;
    let config =
        config.into_object().ok_or_else(|| Exception::throw_type(ctx, "Expected replica set configuration"))?;
    let version: Value = current.get("version")?;
    let next = if version.get::<Coerced<bool>>()?.0 { version.get::<Coerced<f64>>()?.0 + 1.0 } else { 1.0 };
    config.set("version", next)?;
    if config.get::<_, Value>("protocolVersion")?.is_undefined() {
        config.set("protocolVersion", current.get::<_, Value>("protocolVersion")?)?;
    }
    let cmd = command(ctx, "replSetReconfig", config)?;
    let object: Object = ctx.globals().get("Object")?;
    call::<Object>(&object, "assign", (cmd.clone(), argument(ctx, &args, 1)))?;
    call(&receiver, "_admin", (cmd,))
}

fn reconfig_for_psa_set<'js>(This(receiver): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = receiver.ctx();
    let index = argument(ctx, &args, 0);
    let config = argument(ctx, &args, 1);
    let options = argument(ctx, &args, 2);
    require(ctx, &index, 0, "reconfigForPSASet")?;
    require(ctx, &config, 1, "reconfigForPSASet")?;
    let index = index.get::<Coerced<String>>()?.0;
    let config =
        config.into_object().ok_or_else(|| Exception::throw_type(ctx, "Expected replica set configuration"))?;
    let member = config
        .get::<_, Value>("members")?
        .into_object()
        .map(|members| members.get::<_, Value>(index.as_str()))
        .transpose()?
        .and_then(Value::into_object)
        .ok_or_else(|| invalid_input(ctx, format!("Node at index {index} does not exist in the new config")))?;
    let votes: Value = member.get("votes")?;
    if votes.as_number() != Some(1.0) {
        return Err(invalid_input(
            ctx,
            format!(
                "Node at index {index} must have {{ votes: 1 }} in the new config (actual: {{ votes: {} }})",
                votes.get::<Coerced<String>>()?.0,
            ),
        ));
    }
    let current: Object = call(&receiver, "_getConfig", ())?;
    let id: Value = member.get("_id")?;
    let mut old = None;
    for candidate in current.get::<_, Array>("members")?.iter::<Object>() {
        let candidate = candidate?;
        if strict_equal(&candidate.get::<_, Value>("_id")?, &id) {
            old = Some(candidate);
            break;
        }
    }
    let id = id.get::<Coerced<String>>()?.0;
    let old = old.ok_or_else(|| invalid_input(ctx, format!("Node with _id {id} does not exist in the old config")))?;
    let votes: Value = old.get("votes")?;
    if votes.as_number() == Some(1.0) {
        return Err(invalid_input(
            ctx,
            format!("Node with _id {id} must have {{ votes: 0 }} in the old config (actual: {{ votes: 1 }})"),
        ));
    }
    let priority: Value = member.get("priority")?;
    member.set("priority", 0)?;
    native::write_text(
        &format!("Running first reconfig to give member at index {index} {{ votes: 1, priority: 0 }}\n"),
        false,
    );
    call::<Value>(&receiver, "reconfig", (config.clone(), options.clone()))?;
    let text = priority.get::<Coerced<String>>()?.0;
    native::write_text(
        &format!("Running second reconfig to give member at index {index} {{ priority: {text} }}\n"),
        false,
    );
    member.set("priority", priority)?;
    for attempt in 1..=12 {
        match call(&receiver, "reconfig", (config.clone(), options.clone())) {
            Err(Error::Exception) if attempt < 12 => {
                let _ = ctx.catch();
                native::write_text("Reconfig did not succeed yet, starting new attempt...\n", false);
                let native: Object = msh(ctx).get("native")?;
                call::<Value>(&native, "sleep", (1000 * attempt.min(5),))?;
            }
            result => return result,
        }
    }
    unreachable!("the last reconfig result is returned");
}

fn status<'js>(This(receiver): This<Object<'js>>) -> Result<Value<'js>> {
    call(&receiver, "_admin", (command(receiver.ctx(), "replSetGetStatus", 1)?,))
}

fn admin_database<'js>(receiver: &Object<'js>) -> Result<Object<'js>> {
    call(&database(receiver)?, "getSiblingDB", ("admin",))
}

fn print_slave_info(This(receiver): This<Object<'_>>) -> Result<()> {
    Err(thrown(
        receiver.ctx(),
        "MongoshDeprecatedError",
        "printSlaveReplicationInfo has been deprecated. Use printSecondaryReplicationInfo instead",
        "COMMON-10003",
    ))
}

fn config_members<'js>(receiver: &Object<'js>) -> Result<(Object<'js>, Array<'js>)> {
    let config: Object = call(receiver, "_getConfig", ())?;
    let version: Coerced<f64> = config.get("version")?;
    config.set("version", version.0 + 1.0)?;
    let members = config.get("members")?;
    Ok((config, members))
}

fn add<'js>(This(receiver): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = receiver.ctx();
    let input = argument(ctx, &args, 0);
    let arbiter = argument(ctx, &args, 1);
    require(ctx, &input, 0, "add")?;
    let (config, members) = config_members(&receiver)?;
    let mut max = f64::NEG_INFINITY;
    for member in members.iter::<Object>() {
        let n = member?.get::<_, Coerced<f64>>("_id")?.0;
        max = if n.is_nan() || max.is_nan() { f64::NAN } else { max.max(n) };
    }
    let member = if input.is_string() {
        let member = Object::new(ctx.clone())?;
        member.set("_id", max + 1.0)?;
        member.set("host", input)?;
        if arbiter.get::<Coerced<bool>>()?.0 {
            member.set("arbiterOnly", true)?;
        }
        member
    } else {
        if arbiter.as_bool() == Some(true) {
            let json = json_stringify(ctx, input)?;
            return Err(invalid_input(
                ctx,
                format!("Expected first parameter to be a host-and-port string of arbiter, but got {json}"),
            ));
        }
        let member = input.into_object().ok_or_else(|| Exception::throw_type(ctx, "Expected a replica set member"))?;
        let id: Value = member.get("_id")?;
        if id.is_undefined() || id.is_null() {
            member.set("_id", max + 1.0)?;
        }
        member
    };
    members.set(members.len(), member)?;
    call(&receiver, "_admin", (command(ctx, "replSetReconfig", config)?,))
}

fn add_arbiter<'js>(This(receiver): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    call(&receiver, "add", (argument(receiver.ctx(), &args, 0), true))
}

fn remove<'js>(This(receiver): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = receiver.ctx();
    let hostname = argument(ctx, &args, 0);
    require(ctx, &hostname, 0, "remove")?;
    if !hostname.is_string() {
        let kind = if hostname.is_number() {
            "number"
        } else if hostname.is_function() {
            "function"
        } else if hostname.is_object() || hostname.is_null() {
            "object"
        } else if hostname.is_bool() {
            "boolean"
        } else {
            hostname.type_name()
        };
        return Err(invalid_input(
            ctx,
            format!("Argument at position 0 must be of type string, got {kind} instead (ReplicaSet.remove)"),
        ));
    }
    let (config, members) = config_members(&receiver)?;
    for (index, member) in members.iter::<Object>().enumerate() {
        if strict_equal(&member?.get::<_, Value>("host")?, &hostname) {
            call::<Value>(members.as_object(), "splice", (index, 1))?;
            return call(&receiver, "_admin", (command(ctx, "replSetReconfig", config)?,));
        }
    }
    let hostname = hostname.get::<String>()?;
    let json = json_stringify(ctx, members)?;
    Err(invalid_input(ctx, format!("Couldn't find {hostname} in {json}. Is {hostname} a member of this replset?")))
}

fn single_argument<'js>(receiver: Object<'js>, args: Rest<Value<'js>>, method: &str, name: &str) -> Result<Value<'js>> {
    let ctx = receiver.ctx();
    let value = argument(ctx, &args.0, 0);
    require(ctx, &value, 0, method)?;
    call(&receiver, "_admin", (command(ctx, name, value)?,))
}

fn step_down<'js>(This(receiver): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = receiver.ctx();
    let seconds = argument(ctx, &args, 0);
    let period = argument(ctx, &args, 1);
    let seconds = if seconds.is_undefined() { Value::new_int(ctx.clone(), 60) } else { seconds };
    let cmd = command(ctx, "replSetStepDown", seconds)?;
    if !period.is_undefined() {
        cmd.set("secondaryCatchUpPeriodSecs", period)?;
    }
    call(&receiver, "_admin", (cmd,))
}

fn secondary_ok(This(receiver): This<Object<'_>>) -> Result<()> {
    let deprecated: Function = msh(receiver.ctx()).get("deprecated")?;
    deprecated.call::<_, ()>((".setSecondaryOk() is deprecated. Use .setReadPref(\"primaryPreferred\") instead",))?;
    call(&mongo(&receiver)?, "setSecondaryOk", ())
}

pub fn register(ctx: &Ctx<'_>) -> Result<()> {
    let internals = msh(ctx);
    let proto = Object::new(ctx.clone())?;
    let symbols: Object = internals.get("symbols")?;
    proto.prop(
        symbols.get::<_, Symbol>("asPrintable")?,
        Property::from(Function::new(ctx.clone(), printable)?).writable().configurable(),
    )?;
    let methods = Object::new(ctx.clone())?;
    macro_rules! def {
        ($($name:literal($length:literal) => $func:expr $(, $description:literal)?;)+) => {
            $(
                let method = Function::new(ctx.clone(), $func)?.with_name($name)?.with_length($length)?;
                proto.prop($name, Property::from(method).writable().configurable())?;
                $(methods.set($name, $description)?;)?
            )+
        };
    }
    def! {
        "_admin"(1) => admin;
        "_getConfig"(0) => get_config;
        "initiate"(1) => initiate, "Initiates a replica set, optionally with an explicit configuration.";
        "config"(0) => config, "Returns the current replica set configuration.";
        "conf"(0) => config, "Alias of config.";
        "reconfig"(2) => reconfig, "Applies a new replica set configuration, incrementing its version.";
        "reconfigForPSASet"(3) => reconfig_for_psa_set, "Reconfigures a primary-secondary-arbiter set in two safe steps.";
        "status"(0) => status, "Returns the status of every member as seen by this server.";
        "isMaster"(0) => |This(receiver)| call::<Value>(&admin_database(&receiver)?, "isMaster", ()), "Legacy form of hello().";
        "hello"(0) => |This(receiver)| call::<Value>(&admin_database(&receiver)?, "hello", ()), "Returns the role of this server in the replica set.";
        "printSecondaryReplicationInfo"(0) => |This(receiver)| call::<Value>(&database(&receiver)?, "printSecondaryReplicationInfo", ()), "Prints how far each secondary lags behind the primary.";
        "printSlaveReplicationInfo"(0) => print_slave_info, "Removed. Use printSecondaryReplicationInfo().";
        "printReplicationInfo"(0) => |This(receiver)| call::<Value>(&database(&receiver)?, "printReplicationInfo", ()), "Prints the size and time range of the oplog.";
        "add"(2) => add, "Adds a member, given a host string or a member document.";
        "addArb"(1) => add_arbiter, "Adds an arbiter.";
        "remove"(1) => remove, "Removes the member with the given host.";
        "freeze"(1) => |This(receiver), args| single_argument(receiver, args, "freeze", "replSetFreeze"), "Prevents this member from seeking election for the given number of seconds.";
        "stepDown"(2) => step_down, "Makes the primary step down and become a secondary.";
        "syncFrom"(1) => |This(receiver), args| single_argument(receiver, args, "syncFrom", "replSetSyncFrom"), "Changes the member this server replicates from.";
        "secondaryOk"(0) => secondary_ok, "Deprecated. Sets the read preference to primaryPreferred.";
    }
    let constructor = Constructor::new_prototype(ctx, proto, new_replica_set)?
        .into_inner()
        .with_name("ReplicaSet")?
        .with_length(1)?;
    let description = Object::new(ctx.clone())?;
    description.set("type", "ReplicaSet")?;
    description.set("help", "Replica Set Class")?;
    description.set("prefix", "ReplicaSet")?;
    let docs: Object = internals.get("docs")?;
    let manual: String = docs.get("manual")?;
    description.set("docs", format!("{manual}/js-replication"))?;
    description.set("methods", methods)?;
    help::describe_class(ctx.clone(), constructor.clone().into_inner(), description)?;
    internals.set("ReplicaSet", constructor)
}
