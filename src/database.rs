//! Database objects and dynamic collection properties.

use rquickjs::{
    function::{Rest, This},
    object::{Accessor, Property},
    Array, Atom, Coerced, Constructor, Ctx, Error, Exception, Function, Object, Result, Value,
};

use crate::errors::ArgumentType as Arg;

use crate::js::{argument, assign, call, object, object_or_empty as object_default, pick, truthy, without};
use crate::{bson_bindings, engine::msh, errors, help};

mod admin;
mod namespace;

pub(crate) use namespace::{cached, child_collection, valid_database_name, Owner};
use namespace::{collection, new_database, sibling, valid_collection_name};
mod replication;
mod users_roles;

fn required<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], method: &str, count: usize) -> Result<()> {
    crate::errors::require_arguments(ctx, args, "Database", method, count)
}

fn thrown(ctx: &Ctx<'_>, class: &str, message: impl Into<String>, code: &str) -> Error {
    errors::raise(ctx, class, (message.into(), code))
}

fn invalid(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    thrown(ctx, "MongoshInvalidInputError", message, "COMMON-10001")
}

fn runtime_error(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    thrown(ctx, "MongoshRuntimeError", message, "COMMON-10004")
}

fn mongo<'js>(db: &Object<'js>) -> Result<Object<'js>> {
    db.get("_mongo")
}

fn command_result<'js>(ctx: &Ctx<'js>, kind: &str, value: impl rquickjs::IntoJs<'js>) -> Result<Value<'js>> {
    msh(ctx).get::<_, Constructor>("CommandResult")?.construct((kind, value))
}

fn command_value<'js>(This(result): This<Object<'js>>) -> Result<Value<'js>> {
    result.get("value")
}

fn cmd_constructor<'js>(ctx: Ctx<'js>, kind: Value<'js>, value: Value<'js>) -> Result<Object<'js>> {
    Ok(object!(&ctx; "type" => kind, "value" => value))
}

fn register_result<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);

    let proto = Object::new(ctx.clone())?;
    let flags = |value| Property::from(value).writable().configurable();
    proto.prop(crate::js::ShellSymbol::Printable.get(ctx)?, flags(Function::new(ctx.clone(), command_value)?))?;
    proto.prop(
        crate::js::ShellSymbol::ApiType.get(ctx)?,
        Accessor::from(|This(result): This<Object<'js>>| result.get::<_, Value>("type")).configurable(),
    )?;
    proto.prop(
        crate::js::ShellSymbol::Inspect.get(ctx)?,
        flags(
            Function::new(
                ctx.clone(),
                |This(result): This<Object<'js>>, _depth: Value<'js>, options: Value<'js>, inspect: Function<'js>| {
                    inspect.call::<_, Value>((result.get::<_, Value>("value")?, options))
                },
            )?
            .with_length(3)?,
        ),
    )?;
    proto.prop("toJSON", flags(Function::new(ctx.clone(), command_value)?.with_name("toJSON")?))?;
    let ctor = Constructor::new_prototype(ctx, proto, cmd_constructor)?
        .into_inner()
        .with_name("CommandResult")?
        .with_length(2)?;
    internals.set("CommandResult", ctor)
}

fn session_handle<'js>(This(db): This<Object<'js>>) -> Result<Value<'js>> {
    let ctx = db.ctx();
    if let Some(session) = db.get::<_, Option<Object>>("_session")? {
        if session.get::<_, Coerced<bool>>("_ended")?.0 {
            return Err(thrown(ctx, "MongoExpiredSessionError", "Use of expired sessions is not permitted", ""));
        }
        session.get("_handle")
    } else {
        Ok(Value::new_undefined(ctx.clone()))
    }
}

fn session_active(This(db): This<Object<'_>>) -> Result<bool> {
    if let Some(session) = db.get::<_, Option<Object>>("_session")? {
        Ok(session.get::<_, Coerced<bool>>("_inTransaction")?.0)
    } else {
        Ok(false)
    }
}

pub(crate) fn command_session(db: &Object<'_>) -> Result<crate::command::Session> {
    let id: Option<crate::native::SessionId> = call(db, "_sessionHandle", ())?;
    let in_transaction = id.is_some() && session_active(This(db.clone()))?;
    Ok(crate::command::Session { id, in_transaction })
}

#[derive(Clone, Copy)]
pub(crate) enum CommandTarget {
    Database,
    Admin,
}

impl CommandTarget {
    fn name<'js>(self, db: &Object<'js>) -> Result<Value<'js>> {
        match self {
            Self::Database => db.get("_name"),
            Self::Admin => Ok(rquickjs::String::from_str(db.ctx().clone(), "admin")?.into_value()),
        }
    }
}

pub(crate) fn execute<'js, T: rquickjs::FromJs<'js>>(
    db: &Object<'js>,
    command: Value<'js>,
    mut options: crate::command::Options<'js>,
    target: CommandTarget,
) -> Result<T> {
    options.session = command_session(db)?;
    let command = if command.is_array() {
        assign(db.ctx(), (Object::new(db.ctx().clone())?, command))?.into_value()
    } else {
        command
    };
    crate::command::run(&mongo(db)?, target.name(db)?, command, options)?.get()
}

fn run_raw<'js, T: rquickjs::FromJs<'js>>(db: &Object<'js>, command: Object<'js>, target: CommandTarget) -> Result<T> {
    execute(db, command.into_value(), Default::default(), target)
}

fn run<'js>(db: Object<'js>, Rest(args): Rest<Value<'js>>, admin: bool) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let cmd = argument(ctx, &args, 0);
    let options = assign(ctx, (Object::new(ctx.clone())?, argument(ctx, &args, 1)))?;
    let handle: Value = call(&db, "_sessionHandle", ())?;
    if !handle.is_undefined() {
        options.set("session", handle)?;
        options.set("inTransaction", session_active(This(db.clone()))?)?;
    }
    let target = if admin { CommandTarget::Admin } else { CommandTarget::Database };
    let name = target.name(&db)?;
    call(&mongo(&db)?, "_run", (name, cmd, options))
}

fn with_write_concern<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let cmd: Object = argument(ctx, &args, 0).get()?;
    let concern = argument(ctx, &args, 1);
    if !concern.is_undefined() {
        if !concern.is_object() || concern.is_function() {
            return Err(invalid(ctx, "Expected writeConcern to be an object"));
        }
        cmd.set("writeConcern", concern)?;
    }
    Ok(cmd)
}

/// The write concern for an operation. The driver skips one without settings
/// and falls back to the connection's.
pub(crate) fn write_concern<'js>(db: &Object<'js>, options: &Value<'js>) -> Result<Option<Object<'js>>> {
    if command_session(db)?.in_transaction {
        return Ok(None);
    }
    for concern in [crate::js::property(options, "writeConcern")?, mongo(db)?.get::<_, Value>("_writeConcern")?] {
        if let Some(concern) = concern.as_object().filter(|_| !concern.is_function()) {
            let wire = crate::command::WriteConcern::Collection.normalize(concern)?;
            if !wire.is_empty() {
                return Ok(Some(wire));
            }
        }
    }
    Ok(None)
}

/// Schema helpers inherit the connection's write concern. User and role
/// commands, and commands the user spells out, only carry an explicit one.
pub(crate) fn apply_default_write_concern<'js>(db: &Object<'js>, command: &Object<'js>) -> Result<()> {
    if command.get::<_, Value>("writeConcern")?.is_undefined() {
        if let Some(concern) = write_concern(db, &Value::new_undefined(db.ctx().clone()))? {
            command.set("writeConcern", concern)?;
        }
    }
    Ok(())
}

fn write<'js>(db: &Object<'js>, command: Object<'js>, concern: Value<'js>) -> Result<Value<'js>> {
    let command: Object = call(db, "_withWriteConcern", (command, concern))?;
    run_raw(db, command, CommandTarget::Database)
}

fn new_command_cursor<'js>(
    db: &Object<'js>,
    command: Object<'js>,
    options: Option<Object<'js>>,
) -> Result<Object<'js>> {
    let ctor: Constructor = msh(db.ctx()).get("RunCommandCursor")?;
    let mongo = mongo(db)?;
    let proxy: Value = db.get("_proxy")?;
    match options {
        Some(options) => ctor.construct((mongo, proxy, command, options)),
        None => ctor.construct((mongo, proxy, command)),
    }
}

fn list_collections<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Array<'js>> {
    let ctx = db.ctx();
    let filter = argument(ctx, &args, 0);
    let filter = if crate::js::nullish(&filter) { Object::new(ctx.clone())?.into_value() } else { filter };
    let batch = Object::new(ctx.clone())?;
    let command = object!(ctx; "listCollections" => 1, "filter" => filter, "cursor" => batch.clone());
    let options = pick(ctx, argument(ctx, &args, 1), &["nameOnly", "authorizedCollections", "comment"])?;
    // Both name-listing helpers drain the cursor and get compact replies.
    // Keep the initial batch and the driver's getMore batch size in sync.
    let batch_options = if options.get::<_, Value>("nameOnly")?.as_bool() == Some(true) {
        batch.set("batchSize", 1024)?;
        Some(batch)
    } else {
        None
    };
    let command = assign(ctx, (command, options))?;
    call(&new_command_cursor(&db, command, batch_options)?, "toArray", ())
}

fn collection_names<'js>(This(db): This<Object<'js>>) -> Result<Array<'js>> {
    let ctx = db.ctx();
    let reply: Array = call(&db, "_listCollections", (Object::new(ctx.clone())?, object!(ctx; "nameOnly" => true)))?;
    let names = Array::new(ctx.clone())?;
    for (index, item) in reply.iter::<Object>().enumerate() {
        names.set(index, item?.get::<_, Value>("name")?)?;
    }
    Ok(names)
}

fn collection_infos<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Array<'js>> {
    let ctx = db.ctx();
    let filter = argument(ctx, &args, 0);
    let options = object_default(ctx, argument(ctx, &args, 1))?;
    call(&db, "_listCollections", (filter, options))
}

fn collection_names_with_types<'js>(This(db): This<Object<'js>>) -> Result<Array<'js>> {
    let ctx = db.ctx();
    let reply: Array = call(&db, "_listCollections", (Object::new(ctx.clone())?, object!(ctx; "nameOnly" => true)))?;
    let compare = Function::new(ctx.clone(), |ctx: Ctx<'js>, a: Object<'js>, b: Object<'js>| {
        let compare: Function = msh(&ctx).get("localeCompare")?;
        compare.call::<_, i32>((a.get::<_, Value>("name")?, b.get::<_, Value>("name")?))
    })?;
    let sorted: Array = call(reply.as_object(), "sort", (compare,))?;
    let names = Array::new(ctx.clone())?;
    for (index, item) in sorted.iter::<Object>().enumerate() {
        let item = item?;
        let badge = match item.get::<_, Option<String>>("type")?.as_deref() {
            Some("timeseries") => "[time-series]",
            Some("view") => "[view]",
            _ => "",
        };
        names.set(index, object!(ctx; "name" => item.get::<_, Value>("name")?, "badge" => badge))?;
    }
    Ok(names)
}

fn run_command<'js>(db: Object<'js>, Rest(args): Rest<Value<'js>>, admin: bool) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let method = if admin { "adminCommand" } else { "runCommand" };
    let command = argument(ctx, &args, 0);
    crate::errors::validate_argument(&command, &[Arg::String, Arg::Object], 0, &format!("Database.{method}"))?;
    if command.is_null() {
        return Err(Exception::throw_type(ctx, "Cannot convert undefined or null to object"));
    }
    let command = if command.is_string() {
        let key = Atom::from_value(ctx.clone(), &command)?;
        let cmd = Object::new(ctx.clone())?;
        cmd.prop(key, Property::from(1).writable().enumerable().configurable())?;
        cmd.into_value()
    } else {
        command
    };
    if let Some(doc) = command.as_object() {
        let filter = match doc.keys::<String>().next().transpose()?.as_deref() {
            Some("find") => Some("filter"),
            Some("aggregate") => Some("pipeline"),
            Some("count" | "distinct" | "findAndModify") => Some("query"),
            _ => None,
        };
        if let Some(filter) = filter {
            crate::convert::prepare_query(&doc.get(filter)?)?;
        }
    }
    if admin {
        return execute(&db, command, crate::command::Options::default(), CommandTarget::Admin);
    }
    let read_preference = crate::command::ReadPreference::from_options(&argument(ctx, &args, 1))?.for_command(ctx)?;
    let options = crate::command::Options { read_preference, ..Default::default() };
    execute(&db, command, options, CommandTarget::Database)
}

fn aggregate<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let (pipeline, options) = crate::cursor::aggregation_arguments(ctx, args)?;
    let rest = without(&options, &["explain"])?;
    let ctor: Constructor = msh(ctx).get("AggregationCursor")?;
    let cursor: Object =
        ctor.construct((mongo(&db)?, db.get::<_, Value>("_proxy")?, Value::new_null(ctx.clone()), pipeline, rest))?;
    crate::cursor::finish_aggregation(cursor, &options)
}

fn drop_database<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let concern = argument(ctx, &args, 0);
    let concern =
        if concern.is_object() && !concern.is_function() { concern } else { Value::new_undefined(ctx.clone()) };
    let command: Object = call(&db, "_withWriteConcern", (object!(ctx; "dropDatabase" => 1), concern))?;
    apply_default_write_concern(&db, &command)?;
    let reply: Object = run_raw(&db, command, CommandTarget::Database)?;
    Ok(object!(ctx; "ok" => reply.get::<_, Value>("ok")?, "dropped" => db.get::<_, Value>("_name")?))
}

/// Options of createCollection() that configure the driver, not the collection.
const CREATE_DRIVER_OPTIONS: &[&str] = &[
    "w",
    "wtimeout",
    "timeoutMS",
    "j",
    "fsync",
    "pkFactory",
    "raw",
    "readPreference",
    "session",
    "readConcern",
    "writeConcern",
    "fieldsAsRaw",
    "useBigInt64",
    "promoteLongs",
    "promoteValues",
    "promoteBuffers",
    "bsonRegExp",
    "serializeFunctions",
    "ignoreUndefined",
    "enableUtf8Validation",
];

fn create_collection<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let name = argument(ctx, &args, 0);
    crate::errors::validate_argument(&name, &[Arg::String], 0, "Database.createCollection")?;
    let options = argument(ctx, &args, 1);
    let command = assign(ctx, (object!(ctx; "create" => name), options.clone()))?;
    for key in command.keys::<rquickjs::Atom>().collect::<Result<Vec<_>>>()? {
        let value: Value = command.get(key.clone())?;
        if crate::js::nullish(&value)
            || value.is_function()
            || CREATE_DRIVER_OPTIONS.contains(&key.to_string()?.as_str())
        {
            command.remove(key)?;
        }
    }
    if let Some(concern) = write_concern(&db, &options)? {
        command.set("writeConcern", concern)?;
    }
    run_raw::<Value>(&db, command, CommandTarget::Database)?;
    Ok(object!(ctx; "ok" => 1))
}

fn create_view<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let name = argument(ctx, &args, 0);
    let source = argument(ctx, &args, 1);
    let pipeline = argument(ctx, &args, 2);
    crate::errors::validate_argument(&name, &[Arg::String], 0, "Database.createView")?;
    crate::errors::validate_argument(&source, &[Arg::String], 1, "Database.createView")?;
    if pipeline.is_undefined() {
        return Err(invalid(ctx, "Missing required argument at position 2 (Database.createView)"));
    }
    let cmd = object!(ctx; "create" => name, "viewOn" => source, "pipeline" => pipeline);
    if let Some(options) = argument(ctx, &args, 3).as_object() {
        let collation: Value = options.get("collation")?;
        if truthy(&collation)? {
            cmd.set("collation", collation)?;
        }
    }
    apply_default_write_concern(&db, &cmd)?;
    run_raw::<Value>(&db, cmd, CommandTarget::Database)?;
    Ok(object!(ctx; "ok" => 1))
}

fn watch<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    use crate::cursor::{WatchArguments, WatchTarget};

    let ctx = db.ctx();
    WatchArguments::parse(argument(ctx, &args, 0), argument(ctx, &args, 1))?.open(
        mongo(&db)?,
        db.get("_proxy")?,
        WatchTarget::Database(db.get("_name")?),
    )
}

fn sql<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    crate::native::write_text(
        "Note: this is an experimental feature that may be subject to change in future releases.\n",
        false,
    );
    let pipeline = Array::new(ctx.clone())?;
    let stage = object!(ctx; "statement" => argument(ctx, &args, 0), "format" => "jdbc", "dialect" => "mongosql", "formatVersion" => 1);
    pipeline.set(0, object!(ctx; "$sql" => stage))?;
    let ctor: Constructor = msh(ctx).get("AggregationCursor")?;
    let cursor: Object = ctor.construct((
        mongo(&db)?,
        db.get::<_, Value>("_proxy")?,
        Value::new_null(ctx.clone()),
        pipeline,
        object_default(ctx, argument(ctx, &args, 1))?,
    ))?;
    match call::<Value>(&cursor, "hasNext", ()) {
        Ok(_) => Ok(cursor),
        Err(Error::Exception) => {
            let error = ctx.catch();
            if error
                .as_object()
                .is_some_and(|error| error.get::<_, Value>("code").is_ok_and(|code| code.as_number() == Some(40324.0)))
            {
                return Err(runtime_error(ctx, "db.sql currently only works when connected to a Data Lake"));
            }
            Err(ctx.throw(error))
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn metadata_command<'js>(
    ctx: &Ctx<'js>,
    target: impl rquickjs::IntoJs<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let is_database = help::shell_type(&options)?.get::<Option<String>>()?.as_deref() == Some("Database");
    let cmd = assign(ctx, (object!(ctx; "checkMetadataConsistency" => target), options))?;
    if is_database {
        // The reference spreads the Database's circular connection state into
        // the options. Report its encoding error when the cursor is opened.
        cmd.prop(
            "_mongo",
            Accessor::from(|ctx: Ctx<'js>| -> Result<Value<'js>> {
                Err(bson_bindings::bson_error(&ctx, "Cannot convert circular structure to BSON"))
            })
            .enumerable(),
        )?;
    }
    Ok(cmd)
}

fn metadata_cursor<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    new_command_cursor(&db, metadata_command(db.ctx(), 1, argument(db.ctx(), &args, 0))?, None)
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    register_result(ctx)?;
    internals.set(
        "isValidDatabaseName",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, Rest(args)| {
            Ok::<_, Error>(
                argument(&ctx, &args, 0)
                    .as_string()
                    .is_some_and(|name| name.to_string().is_ok_and(|name| valid_database_name(&name))),
            )
        })?,
    )?;
    internals.set("isValidCollectionName", Function::new(ctx.clone(), |name: String| valid_collection_name(&name))?)?;
    let proto = Object::new(ctx.clone())?;

    proto.prop(
        crate::js::ShellSymbol::Printable.get(ctx)?,
        Property::from(Function::new(ctx.clone(), |This(db): This<Object<'js>>| db.get::<_, Value>("_name"))?)
            .writable()
            .configurable(),
    )?;
    let methods = Object::new(ctx.clone())?;

    crate::js::methods! { &proto, methods;
        "_sessionHandle"(0) => session_handle;
        "_inTransaction"(0) => session_active;
        "_run"(2) => |This(db), args| run(db, args, false);
        "_adminRun"(2) => |This(db), args| run(db, args, true);
        "_withWriteConcern"(2) => with_write_concern;
        "_listCollections"(2) => list_collections;
        "_getCollectionNamesWithTypes"(0) => collection_names_with_types;
        "getMongo"(0) => |This(db): This<Object<'js>>| mongo(&db), "Returns the connection this database object uses.";
        "getName"(0) => |This(db): This<Object<'js>>| db.get::<_, Value>("_name"), "Returns the name of the database.";
        "getCollectionNames"(0) => collection_names, "Returns the names of the collections and views in the database.";
        "getCollectionInfos"(2) => collection_infos, "Returns name, type and options for the collections matching a filter.";
        "runCommand"(2) => |This(db), args| run_command(db, args, false), "Runs a command against this database and returns the reply.";
        "adminCommand"(1) => |This(db), args| run_command(db, args, true), "Runs a command against the admin database and returns the reply.";
        "aggregate"(1) => aggregate, "Runs a database-level aggregation pipeline, such as one starting with $currentOp.";
        "getSiblingDB"(1) => sibling, "Returns another database on the same connection without switching to it.";
        "getCollection"(1) => collection, "Returns a collection by name. Needed for names that are not valid identifiers.";
        "dropDatabase"(1) => drop_database, "Drops the database along with its collections.";
    }
    users_roles::register_users(ctx, &proto, &methods)?;
    crate::js::methods! { &proto, methods;
        "createCollection"(2) => create_collection, "Creates a collection explicitly, for example a capped or time-series collection.";
        "createEncryptedCollection"(0) => |This(db): This<Object<'js>>| -> Result<()> {
            Err(thrown(db.ctx(), "MongoshUnimplementedError", "Client-side field level encryption is not available in mongo-sh", "COMMON-90002"))
        }, "Not available: requires client-side field level encryption.";
        "createView"(4) => create_view, "Creates a read-only view backed by an aggregation pipeline.";
    }
    users_roles::register_roles(ctx, &proto, &methods)?;
    admin::register(&proto, &methods)?;
    replication::register(&proto, &methods)?;
    crate::js::methods! { &proto, methods;
        "watch"(2) => watch, "Opens a change stream on every collection of the database.";
        "sql"(2) => sql, "Runs a SQL query. Only available on Atlas Data Federation.";
        "checkMetadataConsistency"(1) => metadata_cursor, "Returns a cursor over sharding metadata inconsistencies for the database.";
    }
    for name in ["cloneDatabase", "cloneCollection", "copyDatabase"] {
        proto.prop(
            name,
            Property::from(
                Function::new(ctx.clone(), move |This(db): This<Object<'js>>| -> Result<()> {
                    Err(thrown(
                        db.ctx(),
                        "MongoshDeprecatedError",
                        format!("`{name}()` was removed because it was deprecated in MongoDB 4.0"),
                        "COMMON-10003",
                    ))
                })?
                .with_name(name)?,
            )
            .writable()
            .configurable(),
        )?;
    }
    let ctor =
        Constructor::new_prototype(ctx, proto, new_database)?.into_inner().with_name("Database")?.with_length(3)?;
    let docs: Object = internals.get("docs")?;
    let spec = object!(ctx; "type" => "Database", "help" => "Database Class", "prefix" => "Database",
        "docs" => format!("{}/js-database", docs.get::<_, String>("manual")?), "methods" => methods);
    help::describe_class(ctx.clone(), ctor.clone().into_inner(), spec)?;
    internals.set("Database", ctor)
}
