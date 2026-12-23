//! Mongo connections and connection-level shell helpers.

pub(crate) use lifecycle::reconnect;
use lifecycle::{close, constructor_mongo};
use rquickjs::{
    function::{Rest, This},
    Array, Ctx, Error, Function, Object, Result, Value,
};

use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    errors::{self, ErrorClass, ErrorCode},
    handles::{Collection, Database, Mongo, Session},
    js::{argument, assign, call, object},
};

pub(crate) mod bulk;
mod lifecycle;
pub(crate) mod preferences;
pub(crate) mod show;

fn required_name<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], api: &str) -> Result<String> {
    let name = argument(ctx, args, 0);
    errors::validate_argument(&name, &[errors::ArgumentType::String], 0, api)?;
    name.get()
}

fn get_db<'js>(This(mongo): This<Mongo<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Database<'js>> {
    let ctx = mongo.ctx();
    let db = required_name(ctx, &args, "Mongo.getDB")?;
    mongo.database(&db)
}

fn get_collection<'js>(This(mongo): This<Mongo<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Collection<'js>> {
    let ctx = mongo.ctx();
    let name = required_name(ctx, &args, "")?;
    let Some((database, collection)) = name.split_once('.').filter(|(db, coll)| !db.is_empty() && !coll.is_empty())
    else {
        return Err(errors::invalid(ctx, "Collection must be of the format <db>.<collection>"));
    };
    mongo.database(database)?.collection(collection)
}

fn use_database<'js>(This(mongo): This<Mongo<'js>>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let ctx = mongo.ctx();
    let name = required_name(ctx, &args, "Mongo.use")?;
    let previous = crate::active::database(ctx);
    crate::active::set_database(ctx, mongo.database(&name)?)?;
    let unchanged = previous.is_some_and(|db| db.name() == name && db.mongo() == mongo);
    Ok(format!("{} db {name}", if unchanged { "already on" } else { "switched to" }))
}

fn get_dbs<'js>(This(mongo): This<Mongo<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = mongo.ctx();
    let command = assign(ctx, (object!(ctx; "listDatabases" => 1), argument(ctx, &args, 0)))?;
    crate::command::run_named(
        &mongo,
        "admin",
        command,
        crate::command::Options { operation: crate::command::Operation::ListDatabases, ..Default::default() },
    )
}

fn get_db_names<'js>(This(mongo): This<Mongo<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Array<'js>> {
    let ctx = mongo.ctx();
    let result: Object = call(&mongo, "getDBs", (argument(ctx, &args, 0),))?;
    let names = Array::new(ctx.clone())?;
    for (index, db) in result.get::<_, Array>("databases")?.iter::<Object>().enumerate() {
        names.set(index, db?.get::<_, Value>("name")?)?;
    }
    Ok(names)
}

fn watch<'js>(This(mongo): This<Mongo<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    use crate::cursor::{WatchArguments, WatchTarget};

    let ctx = mongo.ctx();
    let arguments = WatchArguments::parse(argument(ctx, &args, 0), argument(ctx, &args, 1))?;
    arguments.open(&mongo.database("admin")?, WatchTarget::Deployment(mongo.redacted_uri()))
}

fn hashed<'js>(This(mongo): This<Mongo<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = mongo.ctx();
    let value = argument(ctx, &args, 0);
    let limit = object!(ctx; "$limit" => 1);
    let literal = object!(ctx; "$literal" => value);
    let project = object!(ctx; "$project" => object!(ctx; "_id" => object!(ctx; "$toHashedIndexKey" => literal)));
    let pipeline = Array::new(ctx.clone())?;
    pipeline.set(0, limit.clone())?;
    pipeline.set(1, project.clone())?;
    let admin = mongo.database("admin")?;
    for source in [None, Some(("admin", "system.version")), Some(("local", "oplog.rs"))] {
        let found = (|| {
            let cursor: Object = match source {
                Some((db, collection)) => {
                    let collection = mongo.database(db)?.collection(collection)?;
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
    Err(errors::coded(ctx, ErrorClass::MongoshRuntimeError, ErrorCode::CommandFailed, "Could not find a suitable way to run convertShardKeyToHashed() -- tried $documents and aggregating on admin.system.version and local.oplog.rs"))
}

fn fle_unavailable(ctx: &Ctx<'_>) -> Error {
    errors::coded(
        ctx,
        ErrorClass::MongoshUnimplementedError,
        ErrorCode::NotImplemented,
        "Client-side field level encryption is not available in mongo-sh",
    )
}

pub(crate) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    bulk::register_result(ctx)?;
    lifecycle::register_close_promise(ctx)?;
    preferences::register_types(ctx)?;
    let title = "The Mongo Class. Represents a connection to a server";
    let mut class = ClassBuilder::new(ctx, ShellClass::Mongo, title)?.manual("js-connection");
    Mongo::reveal(&class.proto)?;
    class.printable(|This(mongo): This<Mongo<'js>>| mongo.redacted_uri())?;
    crate::js::methods! { in class;
        "getDB"(1) => get_db, "Returns a database on this connection.";
        "getCollection"(1) => get_collection, "Returns a collection from a \"database.collection\" namespace string.";
        "getURI"(0) => |This(mongo): This<Mongo<'js>>| mongo.uri(), "Returns the connection string of this connection.";
        "getDBs"(1) => get_dbs, "Returns the listDatabases reply: every database with its size on disk.";
        "bulkWrite"(1) => bulk::bulk_write, "Runs write operations across several collections in a single call (MongoDB 8.0+).";
        "getDBNames"(1) => get_db_names, "Returns the names of all databases.";
        "close"(0) => close, "Closes the connection and ends its sessions.";
    }
    preferences::register_methods(&mut class)?;
    crate::js::methods! { in class;
        "startSession"(1) => |This(mongo): This<Mongo<'js>>, Rest(args)| {
            let ctx = mongo.ctx();
            let options = argument(ctx, &args, 0);
            ShellClass::Session.construct::<Session>(ctx, (mongo.clone(), options))
        }, "Starts a session, the entry point for transactions.";
        "setCausalConsistency"(0) => |This(mongo): This<Mongo<'js>>| -> Result<()> {
            Err(errors::coded(mongo.ctx(), ErrorClass::MongoshUnimplementedError, ErrorCode::NotImplemented, "It is not possible to set causal consistency for an entire connection due to the driver, use startSession({causalConsistency: <>}) instead."))
        }, "Not supported; pass causalConsistency to startSession() instead.";
        "isCausalConsistency"(0) => |This(mongo): This<Mongo<'js>>| -> Result<()> {
            Err(errors::coded(mongo.ctx(), ErrorClass::MongoshUnimplementedError, ErrorCode::NotImplemented, "Causal consistency for drivers is set via Mongo.startSession and can be checked via session.getOptions. The default value is true"))
        }, "Not supported; see session.getOptions().";
        "setSecondaryOk"(0) => preferences::set_secondary_ok, "Deprecated. Sets the read preference to primaryPreferred.";
        "setSlaveOk"(0) => |This(mongo): This<Mongo<'js>>| call::<()>(&mongo, "setSecondaryOk", ());
        "watch"(2) => watch, "Opens a change stream on the whole deployment.";
        "convertShardKeyToHashed"(1) => hashed, "Returns the hash a hashed index would store for a value.";
        "use"(1) => use_database, "Switches the current database, like the `use` command.";
        "show"(2) => |This(mongo): This<Mongo<'js>>, Rest(args)| {
            let ctx = mongo.ctx();
            show::for_mongo(ctx, &mongo, argument(ctx, &args, 0), argument(ctx, &args, 1))
        }, "Runs a `show` command and returns its result.";
        "getKeyVault"(0) => |This(mongo): This<Mongo<'js>>| -> Result<()> { Err(fle_unavailable(mongo.ctx())) }, "Not available: requires client-side field level encryption.";
        "getClientEncryption"(0) => |This(mongo): This<Mongo<'js>>| -> Result<()> { Err(fle_unavailable(mongo.ctx())) }, "Not available: requires client-side field level encryption.";
    }
    let ctor = class.finish(3, constructor_mongo)?;
    let callable: Function = ctx.eval(
        r"
        (() => {
            const construct = Reflect.construct;
            return ctor => new Proxy(ctor, {
                apply(target, _receiver, args) { return construct(target, args); }
            });
        })()
    ",
    )?;
    let ctor: Function = callable.call((ctor,))?;
    ctor.get::<_, Object>("prototype")?.set("constructor", ctor.clone())?;
    // `Mongo(uri)` works without `new`.
    ShellClass::Mongo.define(ctx, ctor)
}
