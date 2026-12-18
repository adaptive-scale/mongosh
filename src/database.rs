//! Database objects and dynamic collection properties.

use rquickjs::{
    function::{Flat, IntoArgs, Rest, This},
    object::{Accessor, Filter, Property},
    proxy::{ProxyHandler, ProxyProperty, ProxyReceiver, ProxyTarget},
    Array, Atom, Coerced, Constructor, Ctx, Error, Exception, FromJs, Function, Object, Proxy, Result, Symbol, Value,
};

use crate::{bson_bindings, engine::msh, errors, help};

macro_rules! object {
    ($ctx:expr; $($key:expr => $value:expr),* $(,)?) => {{
        let object = Object::new($ctx.clone())?;
        $(object.set($key, $value)?;)*
        object
    }};
}

mod admin;
mod replication;
mod users_roles;

pub(crate) fn call<'js, T: FromJs<'js>>(receiver: &Object<'js>, name: &str, args: impl IntoArgs<'js>) -> Result<T> {
    receiver.get::<_, Function>(name)?.call((This(receiver.clone()), Flat(args)))
}

pub(crate) fn argument<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> Value<'js> {
    args.get(index).cloned().unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}

fn required<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], method: &str, count: usize) -> Result<()> {
    for index in 0..count {
        if argument(ctx, args, index).is_undefined() {
            return Err(invalid(ctx, format!("Missing required argument at position {index} (Database.{method})")));
        }
    }
    Ok(())
}

fn thrown(ctx: &Ctx<'_>, class: &str, message: impl Into<String>, code: &str) -> Error {
    match errors::construct(ctx, class, (message.into(), code)) {
        Ok(error) => ctx.throw(error.into_value()),
        Err(error) => error,
    }
}

fn invalid(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    thrown(ctx, "MongoshInvalidInputError", message, "COMMON-10001")
}

fn runtime_error(ctx: &Ctx<'_>, message: impl Into<String>) -> Error {
    thrown(ctx, "MongoshRuntimeError", message, "COMMON-10004")
}

pub(crate) fn truthy(value: &Value<'_>) -> Result<bool> {
    Ok(value.get::<Coerced<bool>>()?.0)
}

pub(crate) fn assign<'js, A: IntoArgs<'js>>(ctx: &Ctx<'js>, args: A) -> Result<Object<'js>> {
    call(&ctx.globals().get("Object")?, "assign", args)
}

pub(crate) fn without<'js>(ctx: &Ctx<'js>, input: &Object<'js>, names: &[&str]) -> Result<Object<'js>> {
    let result = Object::new(ctx.clone())?;
    for entry in input.own_props::<Atom, Value>(Filter::new().string().symbol().enum_only()) {
        let (key, value) = entry?;
        if !key.to_value()?.is_string() || !names.contains(&key.to_string()?.as_str()) {
            result.prop(key, Property::from(value).writable().enumerable().configurable())?;
        }
    }
    Ok(result)
}

pub(crate) fn pick<'js>(ctx: &Ctx<'js>, input: Value<'js>, names: &[&str]) -> Result<Object<'js>> {
    let result = Object::new(ctx.clone())?;
    if let Some(input) = input.as_object().filter(|_| !input.is_function()) {
        for name in names {
            let value: Value = input.get(*name)?;
            if !value.is_undefined() {
                result.set(*name, value)?;
            }
        }
    }
    Ok(result)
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
    let symbols: Object = internals.get("symbols")?;
    let proto = Object::new(ctx.clone())?;
    let flags = |value| Property::from(value).writable().configurable();
    proto.prop(symbols.get::<_, Symbol>("asPrintable")?, flags(Function::new(ctx.clone(), command_value)?))?;
    proto.prop(
        symbols.get::<_, Symbol>("shellApiType")?,
        Accessor::from(|This(result): This<Object<'js>>| result.get::<_, Value>("type")).configurable(),
    )?;
    proto.prop(
        symbols.get::<_, Symbol>("inspectCustom")?,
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

fn valid_collection_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['$', '\0'])
}

pub fn valid_database_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\', '.', ' ', '"', '\0'])
}

fn lookup_proxy<'js>(target: Object<'js>, prop: Value<'js>, receiver: Value<'js>, db: bool) -> Result<Value<'js>> {
    let ctx = target.ctx();
    if let Some(name) = prop.as_string() {
        let name = name.to_string()?;
        if db && name == "splice" {
            return Ok(Value::new_undefined(ctx.clone()));
        }
        if !name.starts_with('_') && valid_collection_name(&name) && !target.contains_key(name.as_str())? {
            if db {
                return call(&target, "getCollection", (name,));
            }
            let prefix: String = target.get("_name")?;
            let database: Object = target.get("_database")?;
            return call(&database, "getCollection", (format!("{prefix}.{name}"),));
        }
    }
    call(&ctx.globals().get("Reflect")?, "get", (target.clone(), prop, receiver))
}

fn make_proxy<'js>(ctx: &Ctx<'js>, target: Object<'js>, db: bool) -> Result<Object<'js>> {
    let handler = ProxyHandler::new(ctx.clone())?.with_getter(
        move |ProxyTarget(target), ProxyProperty(prop), ProxyReceiver(receiver)| {
            lookup_proxy(target, prop, receiver, db)
        },
    )?;
    Ok(Proxy::new(ctx.clone(), target, handler)?.into_inner())
}

fn new_database<'js>(
    ctx: Ctx<'js>,
    This(receiver): This<Value<'js>>,
    Rest(args): Rest<Value<'js>>,
) -> Result<Object<'js>> {
    let receiver = receiver
        .as_function()
        .ok_or_else(|| Exception::throw_type(&ctx, "class constructors must be invoked with 'new'"))?;
    let proto: Object = receiver.get("prototype")?;
    let target = Object::new_proto(ctx.clone(), Some(&proto))?;
    for (name, value) in [
        ("_mongo", argument(&ctx, &args, 0)),
        ("_name", argument(&ctx, &args, 1)),
        ("_session", argument(&ctx, &args, 2)),
        ("_collections", Object::new_proto(ctx.clone(), None)?.into_value()),
    ] {
        target.prop(name, Property::from(value).writable().configurable())?;
    }
    let proxy = make_proxy(&ctx, target.clone(), true)?;
    target.prop("_proxy", Property::from(proxy.clone()).writable().configurable())?;
    Ok(proxy)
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

fn run<'js>(db: Object<'js>, Rest(args): Rest<Value<'js>>, admin: bool) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let cmd = argument(ctx, &args, 0);
    let options = assign(ctx, (Object::new(ctx.clone())?, argument(ctx, &args, 1)))?;
    let handle: Value = call(&db, "_sessionHandle", ())?;
    if !handle.is_undefined() {
        options.set("session", handle)?;
    }
    let name = if admin { rquickjs::String::from_str(ctx.clone(), "admin")?.into_value() } else { db.get("_name")? };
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

fn write<'js>(db: &Object<'js>, command: Object<'js>, concern: Value<'js>) -> Result<Value<'js>> {
    let command: Object = call(db, "_withWriteConcern", (command, concern))?;
    call(db, "_run", (command,))
}

fn sibling<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let name = argument(db.ctx(), &args, 0);
    bson_bindings::assert_arg(db.ctx(), &name, &["string"], 0, "Database.getSiblingDB")?;
    if let Some(session) = db.get::<_, Option<Object>>("_session")? {
        call(&session, "getDatabase", (name,))
    } else {
        call(&mongo(&db)?, "getDB", (name,))
    }
}

fn collection<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let name = argument(ctx, &args, 0);
    bson_bindings::assert_arg(ctx, &name, &["string"], 0, "Database.getColl")?;
    let name: String = name.get()?;
    if !valid_collection_name(&name) {
        return Err(invalid(ctx, format!("Invalid collection name: {name}")));
    }
    let cache: Object = db.get("_collections")?;
    if !cache.contains_key(name.as_str())? {
        let klass: Constructor = msh(ctx).get("Collection")?;
        let target: Object = klass.construct((mongo(&db)?, db.get::<_, Value>("_proxy")?, name.as_str()))?;
        cache.set(name.as_str(), make_proxy(ctx, target, false)?)?;
    }
    cache.get(name)
}

fn object_default<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Value<'js>> {
    if truthy(&value)? {
        Ok(value)
    } else {
        Ok(Object::new(ctx.clone())?.into_value())
    }
}

fn new_command_cursor<'js>(db: &Object<'js>, command: Object<'js>) -> Result<Object<'js>> {
    let ctor: Constructor = msh(db.ctx()).get("RunCommandCursor")?;
    ctor.construct((mongo(db)?, db.get::<_, Value>("_proxy")?, command))
}

fn list_collections<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Array<'js>> {
    let ctx = db.ctx();
    let filter = object_default(ctx, argument(ctx, &args, 0))?;
    let command = object!(ctx; "listCollections" => 1, "filter" => filter, "cursor" => Object::new(ctx.clone())?);
    let options = pick(ctx, argument(ctx, &args, 1), &["nameOnly", "authorizedCollections", "comment"])?;
    let command = assign(ctx, (command, options))?;
    call(&new_command_cursor(&db, command)?, "toArray", ())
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
    let filter = object_default(ctx, argument(ctx, &args, 0))?;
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
    required(ctx, &args, method, 1)?;
    let command = argument(ctx, &args, 0);
    let command = if command.is_string() {
        let key = Atom::from_value(ctx.clone(), &command)?;
        let cmd = Object::new(ctx.clone())?;
        cmd.prop(key, Property::from(1).writable().enumerable().configurable())?;
        cmd.into_value()
    } else {
        command
    };
    if admin {
        return call(&db, "_adminRun", (command,));
    }
    let source = argument(ctx, &args, 1);
    let mut options = Value::new_undefined(ctx.clone());
    if let Some(source) = source.as_object() {
        let pref: Value = source.get("readPreference")?;
        if truthy(&pref)? {
            let normalize: Function = msh(ctx).get("normalizeReadPreference")?;
            options = object!(ctx; "readPreference" => normalize.call::<_, Value>((pref,))?).into_value();
        }
    }
    call(&db, "_run", (command, options))
}

fn aggregate<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = db.ctx();
    let input = argument(ctx, &args, 0);
    let (pipeline, options) = if let Some(pipeline) = input.as_array() {
        let options: Object =
            ctx.globals().get::<_, Function>("Object")?.call((object_default(ctx, argument(ctx, &args, 1))?,))?;
        (pipeline.clone(), options)
    } else {
        let pipeline = Array::new(ctx.clone())?;
        for (index, stage) in args.into_iter().filter(|stage| !stage.is_undefined()).enumerate() {
            pipeline.set(index, stage)?;
        }
        (pipeline, Object::new(ctx.clone())?)
    };
    let explain: Value = options.get("explain")?;
    let rest = without(ctx, &options, &["explain"])?;
    let ctor: Constructor = msh(ctx).get("AggregationCursor")?;
    let cursor: Object =
        ctor.construct((mongo(&db)?, db.get::<_, Value>("_proxy")?, Value::new_null(ctx.clone()), pipeline, rest))?;
    if truthy(&explain)? {
        return call(&cursor, "explain", (explain,));
    }
    if call::<bool>(&cursor, "_hasWriteStage", ())? {
        call::<Value>(&cursor, "hasNext", ())?;
    }
    msh(ctx).set("currentCursor", cursor.clone())?;
    Ok(cursor.into_value())
}

fn drop_database<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let reply: Object = write(&db, object!(ctx; "dropDatabase" => 1), argument(ctx, &args, 0))?.get()?;
    Ok(object!(ctx; "ok" => reply.get::<_, Value>("ok")?, "dropped" => db.get::<_, Value>("_name")?))
}

fn create_collection<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let name = argument(ctx, &args, 0);
    bson_bindings::assert_arg(ctx, &name, &["string"], 0, "Database.createCollection")?;
    let opts = assign(ctx, (Object::new(ctx.clone())?, argument(ctx, &args, 1)))?;
    let timeseries: Value = opts.get("timeseries")?;
    let object: Function = ctx.globals().get("Object")?;
    if truthy(&timeseries)? {
        let timeseries: Object = object.call((timeseries,))?;
        if !timeseries.get::<_, Coerced<bool>>("timeField")?.0 {
            return Err(invalid(ctx, "Missing required property: \"timeseries.timeField\""));
        }
    }
    let clustered: Value = opts.get("clusteredIndex")?;
    if truthy(&clustered)? {
        let clustered: Object = object.call((clustered,))?;
        for key in ["key", "unique"] {
            if clustered.get::<_, Value>(key)?.is_undefined() {
                return Err(invalid(ctx, format!("Missing required property: \"clusteredIndex.{key}\"")));
            }
        }
    }
    let command = assign(ctx, (object!(ctx; "create" => name), opts))?;
    call::<Value>(&db, "_run", (command,))?;
    Ok(object!(ctx; "ok" => 1))
}

fn create_view<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    required(ctx, &args, "createView", 3)?;
    let name = argument(ctx, &args, 0);
    let source = argument(ctx, &args, 1);
    if !name.is_string() || !source.is_string() {
        return Err(invalid(ctx, "createView requires string names for the view and its source"));
    }
    let cmd = object!(ctx; "create" => name, "viewOn" => source, "pipeline" => argument(ctx, &args, 2));
    if let Some(options) = argument(ctx, &args, 3).as_object() {
        let collation: Value = options.get("collation")?;
        if truthy(&collation)? {
            cmd.set("collation", collation)?;
        }
    }
    call::<Value>(&db, "_run", (cmd,))?;
    Ok(object!(ctx; "ok" => 1))
}

fn watch<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let first = argument(ctx, &args, 0);
    let (pipeline, options) = if first.is_undefined() {
        (Array::new(ctx.clone())?, argument(ctx, &args, 1))
    } else if let Some(pipeline) = first.as_array() {
        (pipeline.clone(), argument(ctx, &args, 1))
    } else {
        (Array::new(ctx.clone())?, first)
    };
    let ctor: Constructor = msh(ctx).get("ChangeStreamCursor")?;
    let cursor: Object = ctor.construct((
        mongo(&db)?,
        db.get::<_, Value>("_proxy")?,
        Value::new_null(ctx.clone()),
        pipeline,
        object_default(ctx, options)?,
        db.get::<_, Value>("_name")?,
    ))?;
    let batch: Object = call(&cursor, "_cursor", ())?;
    call::<Value>(&batch, "start", ())?;
    msh(ctx).set("currentCursor", cursor.clone())?;
    Ok(cursor)
}

fn sql<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    required(ctx, &args, "sql", 1)?;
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
                return Err(thrown(
                    ctx,
                    "MongoshCommandFailed",
                    "db.sql currently only works with Atlas Data Lake",
                    "SHAPI-10005",
                ));
            }
            Err(ctx.throw(error))
        }
        Err(error) => Err(error),
    }
}

fn metadata_cursor<'js>(This(db): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = db.ctx();
    let cmd = assign(ctx, (object!(ctx; "checkMetadataConsistency" => 1), argument(ctx, &args, 0)))?;
    new_command_cursor(&db, cmd)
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
    let symbols: Object = internals.get("symbols")?;
    proto.prop(
        symbols.get::<_, Symbol>("asPrintable")?,
        Property::from(Function::new(ctx.clone(), |This(db): This<Object<'js>>| db.get::<_, Value>("_name"))?)
            .writable()
            .configurable(),
    )?;
    let methods = Object::new(ctx.clone())?;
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
    def! {
        "createCollection"(2) => create_collection, "Creates a collection explicitly, for example a capped or time-series collection.";
        "createEncryptedCollection"(0) => |This(db): This<Object<'js>>| -> Result<()> {
            Err(thrown(db.ctx(), "MongoshUnimplementedError", "Client-side field level encryption is not available in mongo-sh", "COMMON-90002"))
        }, "Not available: requires client-side field level encryption.";
        "createView"(4) => create_view, "Creates a read-only view backed by an aggregation pipeline.";
    }
    users_roles::register_roles(ctx, &proto, &methods)?;
    admin::register(ctx, &proto, &methods)?;
    replication::register(ctx, &proto, &methods)?;
    def! {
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
