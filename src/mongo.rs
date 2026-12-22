//! Mongo connections and connection-level shell helpers.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Error, Function, Object, Result, Value,
};

use crate::js::{argument, assign, call, object};
use crate::{engine::msh, errors, help, shell};

pub(crate) mod bulk;
mod lifecycle;
pub(crate) mod preferences;

use lifecycle::{assert_open, close, connect, constructor_mongo, reconnect};
pub(crate) mod topology;

fn thrown(ctx: &Ctx<'_>, class: &str, message: impl Into<String>) -> Error {
    let message = message.into();
    let code = match class {
        "MongoshInvalidInputError" => "COMMON-10001",
        "MongoshUnimplementedError" => "COMMON-90002",
        "MongoshRuntimeError" => "COMMON-10004",
        _ => "",
    };
    errors::raise(ctx, class, (message, code))
}

fn required<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], method: &str) -> Result<Value<'js>> {
    crate::errors::required_first(ctx, args, "Mongo", method)
}

fn required_name<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], method: &str) -> Result<String> {
    let name = required(ctx, args, method)?;
    if let Some(name) = name.as_string() {
        Ok(name.to_string()?)
    } else {
        Err(thrown(
            ctx,
            "MongoshInvalidInputError",
            format!(
                "Argument at position 0 must be of type string, got {} instead (Mongo.{method})",
                crate::js::typeof_name(&name)
            ),
        ))
    }
}

fn run<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = mongo.ctx();
    call::<()>(&mongo, "_assertOpen", ())?;
    let options = argument(ctx, &args, 2);
    let options = options.as_object().map(crate::command::Options::from_js).transpose()?.unwrap_or_default();
    let request = crate::command::prepare(&mongo, argument(ctx, &args, 0), argument(ctx, &args, 1), options)?;
    crate::command::execute(request)
}

fn hello<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = mongo.ctx();
    let cache: Value = mongo.get("_helloCache")?;
    let date: Object = ctx.globals().get("Date")?;
    let now: f64 = call(&date, "now", ())?;
    let max_age = argument(ctx, &args, 0);
    let max_age = if max_age.is_undefined() { 5000.0 } else { max_age.get::<Coerced<f64>>()?.0 };
    let at = mongo.get::<_, Coerced<f64>>("_helloAt")?.0;
    if !cache.is_null() && now - at <= max_age {
        return Ok(cache);
    }
    let reply: Value = match crate::command::run_named(&mongo, "admin", object!(ctx; "hello" => 1), Default::default())
    {
        Ok(reply) => reply,
        Err(Error::Exception) => {
            let error = ctx.catch();
            if !errors::has_code_name(&error, "CommandNotFound").unwrap_or(false) {
                return Err(ctx.throw(error));
            }
            crate::command::run_named(&mongo, "admin", object!(ctx; "isMaster" => 1), Default::default())?
        }
        Err(error) => return Err(error),
    };
    mongo.set("_helloCache", reply.clone())?;
    mongo.set("_helloAt", now)?;
    Ok(reply)
}

fn get_db<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = mongo.ctx();
    let db = required_name(ctx, &args, "getDB")?;
    let internals = msh(ctx);
    let valid: Function = internals.get("isValidDatabaseName")?;
    if !valid.call::<_, bool>((db.as_str(),))? {
        return Err(thrown(ctx, "MongoshInvalidInputError", format!("Invalid database name: {db}")));
    }
    crate::database::cached(crate::database::Owner::Connection(&mongo), &db)
}

fn get_collection<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = mongo.ctx();
    let name = argument(ctx, &args, 0);
    if name.is_undefined() {
        return Err(errors::invalid(ctx, "Missing required argument at position 0"));
    }
    let Some(name) = name.as_string() else {
        let kind = crate::js::typeof_name(&name);
        return Err(errors::invalid(ctx, format!("Argument at position 0 must be of type string, got {kind} instead")));
    };
    let name = name.to_string()?;
    let Some((database, collection)) = name.split_once('.').filter(|(db, coll)| !db.is_empty() && !coll.is_empty())
    else {
        return Err(thrown(ctx, "MongoshInvalidInputError", "Collection must be of the format <db>.<collection>"));
    };
    let db: Object = call(&mongo, "getDB", (database,))?;
    call(&db, "getCollection", (collection,))
}

fn use_database<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let ctx = mongo.ctx();
    let name = required_name(ctx, &args, "use")?;
    let prev: Option<Object> = msh(ctx).get("currentDb")?;
    let db: Object = call(&mongo, "getDB", (name.as_str(),))?;
    shell::set_current_db(ctx.clone(), db)?;
    if let Some(prev) = prev {
        if prev.get::<_, String>("_name")? == name && prev.get::<_, Object>("_mongo")? == mongo {
            return Ok(format!("already on db {name}"));
        }
    }
    Ok(format!("switched to db {name}"))
}

fn get_dbs<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = mongo.ctx();
    let command = assign(ctx, (object!(ctx; "listDatabases" => 1), argument(ctx, &args, 0)))?;
    crate::command::run_named(
        &mongo,
        "admin",
        command,
        crate::command::Options { operation: crate::command::Operation::Read, ..Default::default() },
    )
}

fn get_db_names<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Array<'js>> {
    let ctx = mongo.ctx();
    let result: Object = call(&mongo, "getDBs", (argument(ctx, &args, 0),))?;
    let names = Array::new(ctx.clone())?;
    for (index, db) in result.get::<_, Array>("databases")?.iter::<Object>().enumerate() {
        names.set(index, db?.get::<_, Value>("name")?)?;
    }
    Ok(names)
}

fn watch<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = mongo.ctx();
    let (pipeline, options) = crate::cursor::watch_arguments(ctx, argument(ctx, &args, 0), argument(ctx, &args, 1))?;
    let database: Object = call(&mongo, "getDB", ("admin",))?;
    let opt = assign(ctx, (object!(ctx; "allChangesForCluster" => true), options))?;
    crate::cursor::open_watch(ctx, crate::cursor::WatchScope::Deployment, || {
        Ok((
            mongo.clone(),
            database,
            Value::new_null(ctx.clone()),
            pipeline,
            opt,
            mongo.get::<_, Value>("_redactedUri")?,
        ))
    })
}

fn hashed<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = mongo.ctx();
    let value = argument(ctx, &args, 0);
    let limit = object!(ctx; "$limit" => 1);
    let literal = object!(ctx; "$literal" => value);
    let project = object!(ctx; "$project" => object!(ctx; "_id" => object!(ctx; "$toHashedIndexKey" => literal)));
    let pipeline = Array::new(ctx.clone())?;
    pipeline.set(0, limit.clone())?;
    pipeline.set(1, project.clone())?;
    let admin: Object = call(&mongo, "getDB", ("admin",))?;
    for source in [None, Some(("admin", "system.version")), Some(("local", "oplog.rs"))] {
        let found = (|| {
            let cursor: Object = match source {
                Some((db, collection)) => {
                    let db: Object = if db == "admin" { admin.clone() } else { call(&mongo, "getDB", (db,))? };
                    let collection: Object = call(&db, "getCollection", (collection,))?;
                    call(&collection, "aggregate", (pipeline.clone(),))?
                }
                None => {
                    let documents = Array::new(ctx.clone())?;
                    documents.set(0, Object::new(ctx.clone())?)?;
                    let stage = Array::new(ctx.clone())?;
                    stage.set(0, object!(ctx; "$documents" => documents))?;
                    stage.set(1, limit.clone())?;
                    stage.set(2, project.clone())?;
                    call(&admin, "aggregate", (stage,))?
                }
            };
            call::<Option<Object>>(&cursor, "next", ())
        })();
        match found {
            Ok(Some(result)) => return result.get("_id"),
            Err(Error::Exception) => {
                let _ = ctx.catch();
            }
            _ => {}
        }
    }
    Err(thrown(ctx, "MongoshRuntimeError",
        "Could not find a suitable way to run convertShardKeyToHashed() -- tried $documents and aggregating on admin.system.version and local.oplog.rs"))
}

fn fle_unavailable(ctx: &Ctx<'_>) -> Error {
    thrown(ctx, "MongoshUnimplementedError", "Client-side field level encryption is not available in mongo-sh")
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    bulk::register_result(ctx)?;
    lifecycle::register_close_promise(ctx, &internals)?;
    preferences::register_types(ctx, &internals)?;
    let proto = Object::new(ctx.clone())?;

    proto.prop(
        crate::js::ShellSymbol::Printable.get(ctx)?,
        Property::from(Function::new(ctx.clone(), |This(mongo): This<Object<'js>>| {
            mongo.get::<_, Value>("_redactedUri")
        })?)
        .writable()
        .configurable(),
    )?;
    let methods = Object::new(ctx.clone())?;

    crate::js::methods! { &proto, methods;
        "_connect"(0) => connect;
        "_reconnect"(1) => reconnect;
        "_assertOpen"(0) => assert_open;
        "_readPreferenceForReads"(0) => preferences::for_reads;
        "_run"(3) => run;
        "_hello"(1) => hello;
        "getDB"(1) => get_db, "Returns a database on this connection.";
        "getCollection"(1) => get_collection, "Returns a collection from a \"database.collection\" namespace string.";
        "getURI"(0) => |This(mongo): This<Object<'js>>| mongo.get::<_, Value>("_uri"), "Returns the connection string of this connection.";
        "getDBs"(1) => get_dbs, "Returns the listDatabases reply: every database with its size on disk.";
        "bulkWrite"(1) => bulk::bulk_write, "Runs write operations across several collections in a single call (MongoDB 8.0+).";
        "getDBNames"(1) => get_db_names, "Returns the names of all databases.";
        "close"(0) => close, "Closes the connection and ends its sessions.";
    }
    preferences::register_methods(&proto, &methods)?;
    crate::js::methods! { &proto, methods;
        "startSession"(1) => |This(mongo): This<Object<'js>>, Rest(args)| {
            let ctx = mongo.ctx();
            let options = argument(ctx, &args, 0);
            msh(ctx).get::<_, Constructor>("Session")?.construct::<_, Object>((mongo.clone(), options))
        }, "Starts a session, the entry point for transactions.";
        "setCausalConsistency"(0) => |This(mongo): This<Object<'js>>| -> Result<()> {
            Err(thrown(mongo.ctx(), "MongoshUnimplementedError", "It is not possible to set causal consistency for an entire connection due to the driver, use startSession({causalConsistency: <>}) instead."))
        }, "Not supported; pass causalConsistency to startSession() instead.";
        "isCausalConsistency"(0) => |This(mongo): This<Object<'js>>| -> Result<()> {
            Err(thrown(mongo.ctx(), "MongoshUnimplementedError", "Causal consistency for drivers is set via Mongo.startSession and can be checked via session.getOptions. The default value is true"))
        }, "Not supported; see session.getOptions().";
        "setSecondaryOk"(0) => preferences::set_secondary_ok, "Deprecated. Sets the read preference to primaryPreferred.";
        "setSlaveOk"(0) => |This(mongo): This<Object<'js>>| call::<()>(&mongo, "setSecondaryOk", ());
        "watch"(2) => watch, "Opens a change stream on the whole deployment.";
        "convertShardKeyToHashed"(1) => hashed, "Returns the hash a hashed index would store for a value.";
        "use"(1) => use_database, "Switches the current database, like the `use` command.";
        "show"(2) => |This(mongo): This<Object<'js>>, Rest(args)| {
            let ctx = mongo.ctx();
            shell::show::for_mongo(ctx, mongo.clone(), argument(ctx, &args, 0), argument(ctx, &args, 1))
        }, "Runs a `show` command and returns its result.";
        "getKeyVault"(0) => |This(mongo): This<Object<'js>>| -> Result<()> { Err(fle_unavailable(mongo.ctx())) }, "Not available: requires client-side field level encryption.";
        "getClientEncryption"(0) => |This(mongo): This<Object<'js>>| -> Result<()> { Err(fle_unavailable(mongo.ctx())) }, "Not available: requires client-side field level encryption.";
    }
    let ctor =
        Constructor::new_prototype(ctx, proto, constructor_mongo)?.into_inner().with_name("Mongo")?.with_length(3)?;
    let callable: Function = ctx.eval(
        r#"
        (() => {
            const construct = Reflect.construct;
            return ctor => new Proxy(ctor, {
                apply(target, _receiver, args) { return construct(target, args); }
            });
        })()
    "#,
    )?;
    let ctor: Function = callable.call((ctor,))?;
    ctor.get::<_, Object>("prototype")?.set("constructor", ctor.clone())?;
    let docs: Object = internals.get("docs")?;
    let spec = object!(ctx; "type" => "Mongo", "help" => "The Mongo Class. Represents a connection to a server",
        "prefix" => "Mongo", "docs" => format!("{}/js-connection", docs.get::<_, String>("manual")?), "methods" => methods);
    help::describe_class(ctx.clone(), ctor.clone().into_inner(), spec)?;
    internals.set("Mongo", ctor)
}
