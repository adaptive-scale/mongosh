//! Database objects and dynamic collection properties.

use rquickjs::{
    function::{Opt, Rest, This},
    object::{Accessor, Property},
    Array, Atom, Coerced, Constructor, Ctx, Error, Exception, Function, Object, Result, Value,
};

use crate::{
    bson_bindings,
    class_builder::ClassBuilder,
    classes::ShellClass,
    command::{apply_default_write_concern, run_on, write_concern, Options, ReadPreference, Target},
    encryption,
    errors::{self, ArgumentType as Arg, ErrorClass, ErrorCode},
    handles::{Collection, Database, Mongo, Session},
    help,
    js::{
        argument, assign, call, constructor_prototype, object, object_or_empty as object_default, pick, truthy,
        without, ShellSymbol,
    },
};

mod admin;
mod replication;
mod users_roles;

fn required<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], method: &str, count: usize) -> Result<()> {
    errors::require_arguments(ctx, args, "Database", method, count)
}

fn command_result<'js>(ctx: &Ctx<'js>, kind: &str, value: impl rquickjs::IntoJs<'js>) -> Result<Value<'js>> {
    ShellClass::CommandResult.construct(ctx, (kind, value))
}

fn command_value<'js>(This(result): This<Object<'js>>) -> Result<Value<'js>> {
    result.get("value")
}

fn cmd_constructor<'js>(ctx: Ctx<'js>, kind: Value<'js>, value: Value<'js>) -> Result<Object<'js>> {
    Ok(object!(&ctx; "type" => kind, "value" => value))
}

fn register_result<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let proto = Object::new(ctx.clone())?;
    let flags = |value| Property::from(value).writable().configurable();
    proto.prop(ShellSymbol::Printable.get(ctx), flags(Function::new(ctx.clone(), command_value)?))?;
    proto.prop(
        ShellSymbol::ApiType.get(ctx),
        Accessor::from(|This(result): This<Object<'js>>| result.get::<_, Value>("type")).configurable(),
    )?;
    proto.prop(
        ShellSymbol::Inspect.get(ctx),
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
    ShellClass::CommandResult.define(ctx, ctor)
}

fn run_raw<'js, T: rquickjs::FromJs<'js>>(db: &Database<'js>, command: Object<'js>, target: Target) -> Result<T> {
    run_on(db, command.into_value(), Default::default(), target)
}

fn write<'js>(db: &Database<'js>, command: Object<'js>, concern: Value<'js>) -> Result<Value<'js>> {
    set_write_concern(&command, concern)?;
    run_raw(db, command, Target::Database)
}

fn set_write_concern<'js>(command: &Object<'js>, concern: Value<'js>) -> Result<()> {
    if concern.is_undefined() {
        return Ok(());
    }
    if !concern.is_object() || concern.is_function() {
        return Err(errors::invalid(command.ctx(), "Expected writeConcern to be an object"));
    }
    command.set("writeConcern", concern)
}

fn new_command_cursor<'js>(
    db: &Database<'js>,
    command: Object<'js>,
    options: Option<Object<'js>>,
) -> Result<Object<'js>> {
    let ctor = ShellClass::RunCommandCursor.constructor(db.ctx());
    match options {
        Some(options) => ctor.construct((db.mongo(), db.clone(), command, options)),
        None => ctor.construct((db.mongo(), db.clone(), command)),
    }
}

fn list_collections<'js>(This(db): This<Database<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Array<'js>> {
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

fn collection_names<'js>(This(db): This<Database<'js>>) -> Result<Array<'js>> {
    let ctx = db.ctx();
    let reply: Array = call(&db, "_listCollections", (Object::new(ctx.clone())?, object!(ctx; "nameOnly" => true)))?;
    let names = Array::new(ctx.clone())?;
    for (index, item) in reply.iter::<Object>().enumerate() {
        names.set(index, item?.get::<_, Value>("name")?)?;
    }
    Ok(names)
}

fn collection_infos<'js>(This(db): This<Database<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Array<'js>> {
    let ctx = db.ctx();
    let filter = argument(ctx, &args, 0);
    let options = object_default(ctx, argument(ctx, &args, 1))?;
    call(&db, "_listCollections", (filter, options))
}

fn collection_names_with_types<'js>(This(db): This<Database<'js>>) -> Result<Array<'js>> {
    let ctx = db.ctx();
    let reply: Array = call(&db, "_listCollections", (Object::new(ctx.clone())?, object!(ctx; "nameOnly" => true)))?;
    let mut collections = reply
        .iter::<Object>()
        .map(|item| {
            let item = item?;
            Ok((item.get::<_, Coerced<String>>("name")?.0, item))
        })
        .collect::<Result<Vec<_>>>()?;
    collections.sort_by(|(left, _), (right, _)| crate::locale::order::locale_compare(left, right));
    let names = Array::new(ctx.clone())?;
    for (index, (_, item)) in collections.into_iter().enumerate() {
        let badge = match item.get::<_, Option<String>>("type")?.as_deref() {
            Some("timeseries") => "[time-series]",
            Some("view") => "[view]",
            _ => "",
        };
        names.set(index, object!(ctx; "name" => item.get::<_, Value>("name")?, "badge" => badge))?;
    }
    Ok(names)
}

fn run_command<'js>(db: Database<'js>, Rest(args): Rest<Value<'js>>, admin: bool) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let method = if admin { "adminCommand" } else { "runCommand" };
    let command = argument(ctx, &args, 0);
    errors::validate_argument(&command, &[Arg::String, Arg::Object], 0, &format!("Database.{method}"))?;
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
        return run_on(&db, command, Options::default(), Target::Admin);
    }
    let read_preference = ReadPreference::from_options(&argument(ctx, &args, 1))?.for_command(ctx)?;
    let options = Options { read_preference, ..Default::default() };
    run_on(&db, command, options, Target::Database)
}

fn aggregate<'js>(This(db): This<Database<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let (pipeline, options) = crate::cursor::aggregation_arguments(ctx, args)?;
    let rest = without(&options, &["explain"])?;
    let ctor = ShellClass::AggregationCursor.constructor(ctx);
    let cursor: Object = ctor.construct((db.mongo(), db.clone(), Value::new_null(ctx.clone()), pipeline, rest))?;
    crate::cursor::finish_aggregation(cursor, &options)
}

fn drop_database<'js>(This(db): This<Database<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let concern = argument(ctx, &args, 0);
    let concern =
        if concern.is_object() && !concern.is_function() { concern } else { Value::new_undefined(ctx.clone()) };
    let command = object!(ctx; "dropDatabase" => 1);
    set_write_concern(&command, concern)?;
    apply_default_write_concern(&db, &command)?;
    let reply: Object = run_raw(&db, command, Target::Database)?;
    Ok(object!(ctx; "ok" => reply.get::<_, Value>("ok")?, "dropped" => db.name()))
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

fn create_collection<'js>(This(db): This<Database<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let name = argument(ctx, &args, 0);
    errors::validate_argument(&name, &[Arg::String], 0, "Database.createCollection")?;
    let options = argument(ctx, &args, 1);
    let command = assign(ctx, (object!(ctx; "create" => name.clone()), options.clone()))?;
    for key in command.keys::<Atom>().collect::<Result<Vec<_>>>()? {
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
    encryption::create_collection(&db, &name.get::<String>()?, command)?;
    Ok(object!(ctx; "ok" => 1))
}

fn create_encrypted_collection<'js>(
    This(db): This<Database<'js>>,
    Rest(args): Rest<Value<'js>>,
) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let client = encryption::client_encryption(&db.mongo())?;
    let name = rquickjs::String::from_str(ctx.clone(), &db.name())?.into_value();
    encryption::create_encrypted_collection(&client, name, argument(ctx, &args, 0), argument(ctx, &args, 1))
}

fn create_view<'js>(This(db): This<Database<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let name = argument(ctx, &args, 0);
    let source = argument(ctx, &args, 1);
    let pipeline = argument(ctx, &args, 2);
    errors::validate_argument(&name, &[Arg::String], 0, "Database.createView")?;
    errors::validate_argument(&source, &[Arg::String], 1, "Database.createView")?;
    if pipeline.is_undefined() {
        return Err(errors::invalid(ctx, "Missing required argument at position 2 (Database.createView)"));
    }
    let cmd = object!(ctx; "create" => name, "viewOn" => source, "pipeline" => pipeline);
    if let Some(options) = argument(ctx, &args, 3).as_object() {
        let collation: Value = options.get("collation")?;
        if truthy(&collation)? {
            cmd.set("collation", collation)?;
        }
    }
    apply_default_write_concern(&db, &cmd)?;
    run_raw::<Value>(&db, cmd, Target::Database)?;
    Ok(object!(ctx; "ok" => 1))
}

fn watch<'js>(This(db): This<Database<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    use crate::cursor::{WatchArguments, WatchTarget};

    let ctx = db.ctx();
    let target = WatchTarget::Database(db.name());
    WatchArguments::parse(argument(ctx, &args, 0), argument(ctx, &args, 1))?.open(&db, target)
}

fn sql<'js>(This(db): This<Database<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    crate::process::write_text(
        "Note: this is an experimental feature that may be subject to change in future releases.\n",
        false,
    );
    let pipeline = Array::new(ctx.clone())?;
    let stage = object!(ctx; "statement" => argument(ctx, &args, 0), "format" => "jdbc", "dialect" => "mongosql", "formatVersion" => 1);
    pipeline.set(0, object!(ctx; "$sql" => stage))?;
    let ctor = ShellClass::AggregationCursor.constructor(ctx);
    let cursor: Object = ctor.construct((
        db.mongo(),
        db.clone(),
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
                return Err(errors::coded(
                    ctx,
                    ErrorClass::MongoshRuntimeError,
                    ErrorCode::CommandFailed,
                    "db.sql currently only works when connected to a Data Lake",
                ));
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

fn metadata_cursor<'js>(This(db): This<Database<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    new_command_cursor(&db, metadata_command(db.ctx(), 1, argument(db.ctx(), &args, 0))?, None)
}

fn new_database<'js>(
    ctx: Ctx<'js>,
    This(receiver): This<Value<'js>>,
    mongo: Mongo<'js>,
    name: String,
    session: Opt<Option<Session<'js>>>,
) -> Result<Database<'js>> {
    Database::new(&constructor_prototype(&ctx, &receiver)?, mongo, name, session.0.flatten())
}

fn sibling<'js>(This(db): This<Database<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Database<'js>> {
    let name = argument(db.ctx(), &args, 0);
    errors::validate_argument(&name, &[Arg::String], 0, "Database.getSiblingDB")?;
    db.sibling(&name.get::<String>()?)
}

fn collection<'js>(This(db): This<Database<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Collection<'js>> {
    let name = argument(db.ctx(), &args, 0);
    errors::validate_argument(&name, &[Arg::String], 0, "Database.getColl")?;
    db.collection(&name.get::<String>()?)
}

pub(crate) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    register_result(ctx)?;
    let mut class = ClassBuilder::new(ctx, ShellClass::Database, "Database Class")?.manual("js-database");
    Database::reveal(&class.proto)?;
    class.printable(|This(db): This<Database<'js>>| db.name())?;
    crate::js::methods! { in class;
        "_listCollections"(2) => list_collections;
        "_getCollectionNamesWithTypes"(0) => collection_names_with_types;
        "getMongo"(0) => |This(db): This<Database<'js>>| db.mongo(), "Returns the connection this database object uses.";
        "getName"(0) => |This(db): This<Database<'js>>| db.name(), "Returns the name of the database.";
        "getCollectionNames"(0) => collection_names, "Returns the names of the collections and views in the database.";
        "getCollectionInfos"(2) => collection_infos, "Returns name, type and options for the collections matching a filter.";
        "runCommand"(2) => |This(db), args| run_command(db, args, false), "Runs a command against this database and returns the reply.";
        "adminCommand"(1) => |This(db), args| run_command(db, args, true), "Runs a command against the admin database and returns the reply.";
        "aggregate"(1) => aggregate, "Runs a database-level aggregation pipeline, such as one starting with $currentOp.";
        "getSiblingDB"(1) => sibling, "Returns another database on the same connection without switching to it.";
        "getCollection"(1) => collection, "Returns a collection by name. Needed for names that are not valid identifiers.";
        "dropDatabase"(1) => drop_database, "Drops the database along with its collections.";
    }
    users_roles::register_users(&mut class)?;
    crate::js::methods! { in class;
        "createCollection"(2) => create_collection, "Creates a collection explicitly, for example a capped or time-series collection.";
        "createEncryptedCollection"(2) => create_encrypted_collection, "Creates a collection with encrypted fields, and a data key for each field without one.";
        "createView"(4) => create_view, "Creates a read-only view backed by an aggregation pipeline.";
    }
    users_roles::register_roles(&mut class)?;
    admin::register(&mut class)?;
    replication::register(&mut class)?;
    crate::js::methods! { in class;
        "watch"(2) => watch, "Opens a change stream on every collection of the database.";
        "sql"(2) => sql, "Runs a SQL query. Only available on Atlas Data Federation.";
        "checkMetadataConsistency"(1) => metadata_cursor, "Returns a cursor over sharding metadata inconsistencies for the database.";
    }
    for name in ["cloneDatabase", "cloneCollection", "copyDatabase"] {
        class.proto.prop(
            name,
            Property::from(
                Function::new(ctx.clone(), move |This(db): This<Database<'js>>| -> Result<()> {
                    Err(errors::coded(
                        db.ctx(),
                        ErrorClass::MongoshDeprecatedError,
                        ErrorCode::Deprecated,
                        format!("`{name}()` was removed because it was deprecated in MongoDB 4.0"),
                    ))
                })?
                .with_name(name)?,
            )
            .writable()
            .configurable(),
        )?;
    }
    class.finish(3, new_database).map(drop)
}
