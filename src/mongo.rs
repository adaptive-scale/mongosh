//! Mongo connections and connection-level shell helpers.

use std::collections::HashMap;

use rquickjs::{
    function::{Flat, IntoArgs, Rest, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Error, FromJs, Function, Object, Result, Symbol, Value,
};

use crate::{engine::msh, errors, help, native, shell};

macro_rules! object {
    ($ctx:expr; $($key:expr => $value:expr),* $(,)?) => {{
        let object = Object::new($ctx.clone())?;
        $(object.set($key, $value)?;)*
        object
    }};
}

mod bulk;

fn call<'js, T: FromJs<'js>>(receiver: &Object<'js>, name: &str, args: impl IntoArgs<'js>) -> Result<T> {
    receiver.get::<_, Function>(name)?.call((This(receiver.clone()), Flat(args)))
}

fn argument<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> Value<'js> {
    args.get(index).cloned().unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}

fn truthy(value: &Value<'_>) -> Result<bool> {
    Ok(value.get::<Coerced<bool>>()?.0)
}

fn assign<'js, A: IntoArgs<'js>>(ctx: &Ctx<'js>, args: A) -> Result<Object<'js>> {
    call(&ctx.globals().get("Object")?, "assign", args)
}

fn json_string<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<String> {
    Ok(call::<Coerced<String>>(&ctx.globals().get("JSON")?, "stringify", (value,))?.0)
}

fn thrown(ctx: &Ctx<'_>, class: &str, message: impl Into<String>) -> Error {
    let message = message.into();
    let code = match class {
        "MongoshInvalidInputError" => "COMMON-10001",
        "MongoshUnimplementedError" => "COMMON-90002",
        "MongoshRuntimeError" => "COMMON-10004",
        _ => "",
    };
    match errors::construct(ctx, class, (message, code)) {
        Ok(error) => ctx.throw(error.into_value()),
        Err(error) => error,
    }
}

fn required<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], method: &str) -> Result<Value<'js>> {
    let value = argument(ctx, args, 0);
    if value.is_undefined() {
        return Err(thrown(
            ctx,
            "MongoshInvalidInputError",
            format!("Missing required argument at position 0 (Mongo.{method})"),
        ));
    }
    Ok(value)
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
                shell::js_type(&name)
            ),
        ))
    }
}

fn hide<'js>(object: &Object<'js>, name: &str, value: impl rquickjs::IntoJs<'js>) -> Result<()> {
    object.prop(name, Property::from(value).writable().configurable())
}

fn normalize_read_preference<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let input = argument(&ctx, &args, 0);
    let mut tag = argument(&ctx, &args, 1);
    let mut hedge = argument(&ctx, &args, 2);
    let mut stale = Value::new_undefined(ctx.clone());
    let mode = if let Some(object) = input.as_object().filter(|_| !input.is_function()) {
        let mode: Value = object.get("mode")?;
        let mode = if truthy(&mode)? { mode } else { object.get("readPreference")? };
        tag = object.get("tagSet")?;
        if !truthy(&tag)? {
            tag = object.get("tags")?;
        }
        if !truthy(&tag)? {
            tag = object.get("readPreferenceTags")?;
        }
        stale = object.get("maxStalenessSeconds")?;
        hedge = object.get("hedge")?;
        mode
    } else {
        input
    };
    let valid = mode.as_string().is_some_and(|mode| {
        mode.to_string().is_ok_and(|mode| {
            matches!(mode.as_str(), "primary" | "primaryPreferred" | "secondary" | "secondaryPreferred" | "nearest")
        })
    });
    if !valid {
        let json = json_string(&ctx, mode)?;
        return Err(thrown(&ctx, "MongoInvalidArgumentError", format!("Invalid read preference mode {json}")));
    }
    let pref = object!(&ctx; "mode" => mode);
    for (name, value) in [("tagSet", tag), ("maxStalenessSeconds", stale), ("hedge", hedge)] {
        if !value.is_undefined() {
            pref.set(name, value)?;
        }
    }
    Ok(pref)
}

fn read_preference<'js>(ctx: Ctx<'js>, pref: Object<'js>) -> Result<Object<'js>> {
    Ok(object!(&ctx; "mode" => pref.get::<_, Value>("mode")?, "tags" => pref.get::<_, Value>("tagSet")?,
        "hedge" => pref.get::<_, Value>("hedge")?, "maxStalenessSeconds" => pref.get::<_, Value>("maxStalenessSeconds")?))
}

fn write_concern<'js>(ctx: Ctx<'js>, concern: Object<'js>) -> Result<Object<'js>> {
    let out = Object::new(ctx)?;
    for entry in concern.props::<String, Value>() {
        let (key, value) = entry?;
        if !matches!(key.as_str(), "wtimeout" | "wtimeoutMS" | "j" | "journal") {
            out.set(key, value)?;
        }
    }
    for (old, new) in [("wtimeout", "wtimeoutMS"), ("j", "journal")] {
        let mut value: Value = concern.get(new)?;
        if value.is_undefined() {
            value = concern.get(old)?;
        }
        if !value.is_undefined() {
            out.set(old, value.clone())?;
            out.set(new, value)?;
        }
    }
    Ok(out)
}

fn query_params(ctx: &Ctx<'_>, uri: &str) -> Result<HashMap<String, Vec<String>>> {
    let mut params: HashMap<String, Vec<String>> = HashMap::new();
    let Some((_, query)) = uri.split_once('?') else { return Ok(params) };
    let decode: Function = ctx.globals().get("decodeURIComponent")?;
    for part in query.split('&').filter(|part| !part.is_empty()) {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        let value = match decode.call::<_, String>((value.replace('+', " "),)) {
            Ok(value) => value,
            Err(Error::Exception) => {
                let _ = ctx.catch();
                value.to_owned()
            }
            Err(error) => return Err(error),
        };
        params.entry(name.to_lowercase()).or_default().push(value);
    }
    Ok(params)
}

fn constructor_mongo<'js>(
    ctx: Ctx<'js>,
    This(receiver): This<Value<'js>>,
    Rest(args): Rest<Value<'js>>,
) -> Result<Object<'js>> {
    let uri = argument(&ctx, &args, 0);
    let fle = argument(&ctx, &args, 1);
    let options = argument(&ctx, &args, 2);
    if !fle.is_undefined() && !fle.is_null() {
        return Err(fle_unavailable(&ctx));
    }
    let normalized =
        if uri.as_object().is_some_and(|obj| obj.get::<_, Coerced<bool>>("__normalized").is_ok_and(|value| value.0)) {
            uri.get::<Object>()?
        } else {
            let uri = if uri.is_undefined() || uri.is_null() {
                String::new()
            } else {
                ctx.globals().get::<_, Function>("String")?.call((uri,))?
            };
            let text = rquickjs::String::from_str(ctx.clone(), &uri)?.into_value();
            native::normalize_uri(ctx.clone(), Rest(vec![text]))?.get()?
        };
    let mongo = Object::new(ctx.clone())?;
    let proto: Object = receiver
        .as_function()
        .ok_or_else(|| rquickjs::Exception::throw_type(&ctx, "class constructors must be invoked with 'new'"))?
        .get("prototype")?;
    mongo.set_prototype(Some(&proto))?;
    let internals = msh(&ctx);
    let config: Object = internals.get("config")?;
    let server_api = options
        .as_object()
        .map(|options| options.get::<_, Value>("api"))
        .transpose()?
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let mut server_api = if truthy(&server_api)? { server_api } else { config.get("serverApi")? };
    if !truthy(&server_api)? {
        server_api = Value::new_undefined(ctx.clone());
    }
    hide(&mongo, "_uri", normalized.get::<_, Value>("uri")?)?;
    hide(&mongo, "_redactedUri", normalized.get::<_, Value>("redacted")?)?;
    hide(&mongo, "_clientId", Value::new_null(ctx.clone()))?;
    hide(&mongo, "_databases", Object::new_proto(ctx.clone(), None)?)?;
    hide(&mongo, "_sessions", Array::new(ctx.clone())?)?;
    for field in ["_readPref", "_readConcern", "_writeConcern"] {
        hide(&mongo, field, Value::new_undefined(ctx.clone()))?;
    }
    hide(&mongo, "_serverApi", server_api)?;
    hide(&mongo, "_closed", false)?;
    hide(&mongo, "_helloCache", Value::new_null(ctx.clone()))?;
    hide(&mongo, "_helloAt", 0)?;
    call::<Value>(&mongo, "_connect", ())?;
    Ok(mongo)
}

fn connect(This(mongo): This<Object<'_>>) -> Result<()> {
    let ctx = mongo.ctx();
    let options = Object::new(ctx.clone())?;
    let api: Value = mongo.get("_serverApi")?;
    if !api.is_undefined() {
        options.set("serverApi", api)?;
    }
    let uri: Value = mongo.get("_uri")?;
    let info: Object = native::connect(ctx.clone(), Rest(vec![uri.clone(), options.into_value()]))?.get()?;
    mongo.set("_clientId", info.get::<_, Value>("id")?)?;
    let default: Value = info.get("defaultDatabase")?;
    if truthy(&default)? {
        hide(&mongo, "_defaultDatabase", default)?;
    } else {
        hide(&mongo, "_defaultDatabase", "test")?;
    }
    hide(&mongo, "_hosts", info.get::<_, Value>("hosts")?)?;
    let params = query_params(ctx, &uri.get::<String>()?)?;
    if let Some(mode) = params.get("readpreference").filter(|values| values.len() == 1 && values[0] != "primary") {
        let pref = object!(ctx; "mode" => mode[0].as_str());
        if let Some(tags) = params.get("readpreferencetags") {
            let sets = Array::new(ctx.clone())?;
            for (index, tag) in tags.iter().enumerate() {
                let set = Object::new(ctx.clone())?;
                for pair in tag.split(',').filter(|pair| !pair.is_empty()) {
                    let mut parts = pair.split(':');
                    let key = parts.next().unwrap_or_default();
                    match parts.next() {
                        Some(value) => set.set(key, value)?,
                        None => set.set(key, Value::new_undefined(ctx.clone()))?,
                    }
                }
                sets.set(index, set)?;
            }
            pref.set("tagSet", sets)?;
        }
        if let Some(stale) = params.get("maxstalenessseconds") {
            let number: Function = ctx.globals().get("Number")?;
            let stale: Value = number.call((stale.join(","),))?;
            pref.set("maxStalenessSeconds", stale)?;
        }
        mongo.set("_readPref", pref)?;
    }
    if let Some(level) = params.get("readconcernlevel") {
        if level.len() > 1 {
            mongo.set("_readConcern", object!(ctx; "level" => level.clone()))?;
        } else if let Some(level) = level.first().filter(|level| !level.is_empty()) {
            mongo.set("_readConcern", object!(ctx; "level" => level.as_str()))?;
        }
    }
    call::<()>(&mongo, "_run", ("admin", object!(ctx; "ping" => 1), Object::new(ctx.clone())?))
}

fn close_client<'js>(ctx: &Ctx<'js>, id: Value<'js>) -> Result<()> {
    native::client_close(ctx.clone(), Rest(vec![id]))?;
    Ok(())
}

fn reconnect<'js>(This(mongo): This<Object<'js>>, changes: Object<'js>) -> Result<()> {
    let ctx = mongo.ctx();
    let uri: Value = mongo.get("_uri")?;
    let redacted: Value = mongo.get("_redactedUri")?;
    let previous: Value = mongo.get("_clientId")?;
    let mut credentials = vec![uri.clone(), changes.get("username")?, changes.get("password")?];
    for field in ["authSource", "authMechanism"] {
        let field: Value = changes.get(field)?;
        credentials.push(if truthy(&field)? { field } else { Value::new_null(ctx.clone()) });
    }
    let rewritten: Object = native::with_credentials(ctx.clone(), Rest(credentials))?.get()?;
    mongo.set("_uri", rewritten.get::<_, Value>("uri")?)?;
    mongo.set("_redactedUri", rewritten.get::<_, Value>("redacted")?)?;
    match call::<()>(&mongo, "_connect", ()) {
        Ok(()) => {
            close_client(ctx, previous)?;
            mongo.set("_helloCache", Value::new_null(ctx.clone()))
        }
        Err(error) => {
            let thrown = matches!(error, Error::Exception).then(|| ctx.catch());
            mongo.set("_uri", uri)?;
            mongo.set("_redactedUri", redacted)?;
            let current: Value = mongo.get("_clientId")?;
            if current != previous && !current.is_null() {
                close_client(ctx, current)?;
            }
            mongo.set("_clientId", previous)?;
            Err(thrown.map_or(error, |value| ctx.throw(value)))
        }
    }
}

fn assert_open(This(mongo): This<Object<'_>>) -> Result<()> {
    if mongo.get::<_, Coerced<bool>>("_closed")?.0 {
        return Err(thrown(
            mongo.ctx(),
            "MongoNotConnectedError",
            "Client must be connected before running operations",
        ));
    }
    Ok(())
}

fn read_preference_for_reads<'js>(This(mongo): This<Object<'js>>) -> Result<Value<'js>> {
    let pref: Value = mongo.get("_readPref")?;
    if let Some(pref) = pref.as_object() {
        if pref.get::<_, Option<String>>("mode")?.as_deref() != Some("primary") {
            return Ok(pref.clone().into_value());
        }
    }
    Ok(Value::new_undefined(mongo.ctx().clone()))
}

fn run<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = mongo.ctx();
    call::<()>(&mongo, "_assertOpen", ())?;
    let database = argument(ctx, &args, 0);
    let mut cmd = argument(ctx, &args, 1);
    let opts = argument(ctx, &args, 2);
    let options = Object::new(ctx.clone())?;
    if let Some(opts) = opts.as_object() {
        let session: Value = opts.get("session")?;
        if !session.is_undefined() {
            options.set("session", session.clone())?;
        }
        let read = opts.get::<_, Coerced<bool>>("read")?.0;
        let mut pref: Value = opts.get("readPreference")?;
        if !truthy(&pref)? && read {
            pref = call(&mongo, "_readPreferenceForReads", ())?;
        }
        if truthy(&pref)? {
            options.set("readPreference", pref)?;
        }
        let concern: Value = mongo.get("_readConcern")?;
        if read
            && truthy(&concern)?
            && session.is_undefined()
            && cmd
                .as_object()
                .is_some_and(|cmd| cmd.get::<_, Value>("readConcern").is_ok_and(|value| value.is_undefined()))
        {
            let extra = object!(ctx; "readConcern" => concern);
            cmd = assign(ctx, (Object::new(ctx.clone())?, cmd, extra))?.into_value();
        }
    }
    let reply =
        native::run_command(ctx.clone(), Rest(vec![mongo.get("_clientId")?, database, cmd, options.into_value()]))?;
    msh(ctx).get::<_, Function>("fromServer")?.call((reply,))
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
    let reply: Value = match call(&mongo, "_run", ("admin", object!(ctx; "hello" => 1), Object::new(ctx.clone())?)) {
        Ok(reply) => reply,
        Err(Error::Exception) => {
            let error = ctx.catch();
            if !error.as_object().is_some_and(|obj| {
                obj.get::<_, Option<String>>("codeName").is_ok_and(|name| name.as_deref() == Some("CommandNotFound"))
            }) {
                return Err(ctx.throw(error));
            }
            call(&mongo, "_run", ("admin", object!(ctx; "isMaster" => 1), Object::new(ctx.clone())?))?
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
    let databases: Object = mongo.get("_databases")?;
    if !databases.contains_key(db.as_str())? {
        let database: Constructor = internals.get("Database")?;
        let created: Object = database.construct((mongo.clone(), db.as_str()))?;
        databases.set(db.as_str(), created)?;
    }
    databases.get(db)
}

fn get_collection<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = mongo.ctx();
    let name = required_name(ctx, &args, "getCollection")?;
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
    call(&mongo, "_run", ("admin", command, object!(ctx; "read" => true)))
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

fn field<'js>(object: &Object<'js>, field: &str, name: &str, fallback: Value<'js>) -> Result<Value<'js>> {
    if let Some(object) = object.get::<_, Option<Object>>(field)? {
        object.get(name)
    } else {
        Ok(fallback)
    }
}

fn set_write_concern<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let ctx = mongo.ctx();
    let value = required(ctx, &args, "setWriteConcern")?;
    let timeout = argument(ctx, &args, 1);
    let journal = argument(ctx, &args, 2);
    let concern = if value.is_object() && !value.is_function() {
        if !timeout.is_undefined() || !journal.is_undefined() {
            return Err(thrown(
                ctx,
                "MongoshInvalidInputError",
                "If concern is given as an object no other arguments must be specified",
            ));
        }
        value
    } else {
        let concern = object!(ctx; "w" => value);
        if !timeout.is_undefined() {
            concern.set("wtimeout", timeout)?;
        }
        if !journal.is_undefined() {
            concern.set("j", journal)?;
        }
        concern.into_value()
    };
    mongo.set("_writeConcern", concern)
}

fn set_secondary_ok(This(mongo): This<Object<'_>>) -> Result<()> {
    native::write_text("Setting read preference from \"primary\" to \"primaryPreferred\"\n", false);
    let existing: Option<Object> = mongo.get("_readPref")?;
    if existing
        .is_none_or(|pref| pref.get::<_, Option<String>>("mode").is_ok_and(|mode| mode.as_deref() == Some("primary")))
    {
        mongo.set("_readPref", object!(mongo.ctx(); "mode" => "primaryPreferred"))?;
    }
    Ok(())
}

fn watch<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = mongo.ctx();
    let first = argument(ctx, &args, 0);
    let (pipeline, options) = if first.is_undefined() {
        (Array::new(ctx.clone())?, argument(ctx, &args, 1))
    } else if let Some(array) = first.as_array() {
        (array.clone(), argument(ctx, &args, 1))
    } else {
        (Array::new(ctx.clone())?, first)
    };
    let database: Object = call(&mongo, "getDB", ("admin",))?;
    let opt = assign(ctx, (object!(ctx; "allChangesForCluster" => true), options))?;
    let ctor: Constructor = msh(ctx).get("ChangeStreamCursor")?;
    let cursor: Object = ctor.construct((
        mongo.clone(),
        database,
        Value::new_null(ctx.clone()),
        pipeline,
        opt,
        mongo.get::<_, Value>("_redactedUri")?,
    ))?;
    call::<Value>(&call(&cursor, "_cursor", ())?, "start", ())?;
    Ok(cursor)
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
                    call(&admin, "aggregate", (stage, limit.clone(), project.clone()))?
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

fn close(This(mongo): This<Object<'_>>) -> Result<()> {
    if mongo.get::<_, Coerced<bool>>("_closed")?.0 {
        return Ok(());
    }
    let sessions: Array = mongo.get("_sessions")?;
    for session in sessions.iter::<Object>().collect::<Result<Vec<_>>>()? {
        call::<()>(&session, "endSession", ())?;
    }
    close_client(mongo.ctx(), mongo.get("_clientId")?)?;
    mongo.set("_closed", true)
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    let pref = Constructor::new_prototype(ctx, Object::new(ctx.clone())?, read_preference)?
        .into_inner()
        .with_name("ReadPreference")?
        .with_length(1)?;
    internals.prop("ReadPreference", Property::from(pref))?;
    let concern = Constructor::new_prototype(ctx, Object::new(ctx.clone())?, write_concern)?
        .into_inner()
        .with_name("WriteConcern")?
        .with_length(1)?;
    internals.prop("WriteConcern", Property::from(concern))?;
    internals.set("normalizeReadPreference", Function::new(ctx.clone(), normalize_read_preference)?.with_length(3)?)?;
    let proto = Object::new(ctx.clone())?;
    let symbols: Object = internals.get("symbols")?;
    proto.prop(
        symbols.get::<_, Symbol>("asPrintable")?,
        Property::from(Function::new(ctx.clone(), |This(mongo): This<Object<'js>>| {
            mongo.get::<_, Value>("_redactedUri")
        })?)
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
        "_connect"(0) => connect;
        "_reconnect"(1) => reconnect;
        "_assertOpen"(0) => assert_open;
        "_readPreferenceForReads"(0) => read_preference_for_reads;
        "_run"(3) => run;
        "_hello"(1) => hello;
        "getDB"(1) => get_db, "Returns a database on this connection.";
        "getCollection"(1) => get_collection, "Returns a collection from a \"database.collection\" namespace string.";
        "getURI"(0) => |This(mongo): This<Object<'js>>| mongo.get::<_, Value>("_uri"), "Returns the connection string of this connection.";
        "getDBs"(1) => get_dbs, "Returns the listDatabases reply: every database with its size on disk.";
        "bulkWrite"(2) => bulk::bulk_write, "Runs write operations across several collections in one command (MongoDB 8.0+).";
        "getDBNames"(1) => get_db_names, "Returns the names of all databases.";
        "close"(0) => close, "Closes the connection and ends its sessions.";
        "getReadPrefMode"(0) => |This(mongo): This<Object<'js>>| field(&mongo, "_readPref", "mode", rquickjs::String::from_str(mongo.ctx().clone(), "primary")?.into_value()), "Returns the read preference mode of the connection.";
        "getReadPrefTagSet"(0) => |This(mongo): This<Object<'js>>| field(&mongo, "_readPref", "tagSet", Value::new_undefined(mongo.ctx().clone())), "Returns the read preference tag set of the connection.";
        "getReadPref"(0) => |This(mongo): This<Object<'js>>| {
            let ctx = mongo.ctx();
            let pref = if let Some(pref) = mongo.get::<_, Option<Object>>("_readPref")? { pref } else { object!(ctx; "mode" => "primary") };
            msh(ctx).get::<_, Constructor>("ReadPreference")?.construct::<_, Object>((pref,))
        }, "Returns the read preference of the connection.";
        "setReadPref"(3) => |This(mongo): This<Object<'js>>, Rest(args)| {
            let ctx = mongo.ctx();
            required(ctx, &args, "setReadPref")?;
            mongo.set("_readPref", normalize_read_preference(ctx.clone(), Rest(args))?)
        }, "Sets the read preference used for reads on this connection.";
        "getReadConcern"(0) => |This(mongo): This<Object<'js>>| field(&mongo, "_readConcern", "level", Value::new_undefined(mongo.ctx().clone())), "Returns the read concern level of the connection.";
        "setReadConcern"(1) => |This(mongo): This<Object<'js>>, Rest(args)| {
            let ctx = mongo.ctx();
            let level = required(ctx, &args, "setReadConcern")?;
            mongo.set("_readConcern", object!(ctx; "level" => level))
        }, "Sets the read concern level used for reads on this connection.";
        "getWriteConcern"(0) => |This(mongo): This<Object<'js>>| {
            let ctx = mongo.ctx();
            if let Some(concern) = mongo.get::<_, Option<Object>>("_writeConcern")? {
                msh(ctx).get::<_, Constructor>("WriteConcern")?.construct::<_, Value>((concern,))
            } else {
                Ok(Value::new_undefined(ctx.clone()))
            }
        }, "Returns the default write concern of the connection.";
        "setWriteConcern"(3) => set_write_concern, "Sets the default write concern for writes on this connection.";
        "startSession"(1) => |This(mongo): This<Object<'js>>, Rest(args)| {
            let ctx = mongo.ctx();
            let options = argument(ctx, &args, 0);
            let options = if truthy(&options)? { options } else { Object::new(ctx.clone())?.into_value() };
            msh(ctx).get::<_, Constructor>("Session")?.construct::<_, Object>((mongo.clone(), options))
        }, "Starts a session, the entry point for transactions.";
        "setCausalConsistency"(0) => |This(mongo): This<Object<'js>>| -> Result<()> {
            Err(thrown(mongo.ctx(), "MongoshUnimplementedError", "It is not possible to set causal consistency for an entire connection due to the driver, use startSession({causalConsistency: <>}) instead."))
        }, "Not supported; pass causalConsistency to startSession() instead.";
        "isCausalConsistency"(0) => |This(mongo): This<Object<'js>>| -> Result<()> {
            Err(thrown(mongo.ctx(), "MongoshUnimplementedError", "Causal consistency for drivers is set via Mongo.startSession and can be checked via session.getOptions. The default value is true"))
        }, "Not supported; see session.getOptions().";
        "setSecondaryOk"(0) => set_secondary_ok, "Deprecated. Sets the read preference to primaryPreferred.";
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
    let docs: Object = internals.get("docs")?;
    let spec = object!(ctx; "type" => "Mongo", "help" => "The Mongo Class. Represents a connection to a server",
        "prefix" => "Mongo", "docs" => format!("{}/js-connection", docs.get::<_, String>("manual")?), "methods" => methods);
    help::describe_class(ctx.clone(), ctor.clone().into_inner(), spec)?;
    internals.set("Mongo", ctor)
}
