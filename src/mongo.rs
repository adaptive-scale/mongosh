//! Mongo connections and connection-level shell helpers.

use std::collections::HashMap;

use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Coerced, Constructor, Ctx, Error, Function, Object, Promise, Result, Symbol, Value,
};

use crate::js::{argument, assign, call, object, truthy};
use crate::{engine::msh, errors, help, native, shell};

pub(crate) mod bulk;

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
    errors::raise(ctx, class, (message, code))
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
                crate::js::typeof_name(&name)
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
    if truthy(&tag)? && !tag.is_array() {
        return Err(thrown(&ctx, "MongoInvalidArgumentError", "ReadPreference tags must be an array"));
    }
    if mode.get::<String>()? == "primary" {
        if tag.as_array().is_some_and(|tags| !tags.is_empty()) {
            return Err(thrown(
                &ctx,
                "MongoInvalidArgumentError",
                "Primary read preference cannot be combined with tags",
            ));
        }
        if truthy(&hedge)? {
            return Err(thrown(
                &ctx,
                "MongoInvalidArgumentError",
                "Primary read preference cannot be combined with hedge",
            ));
        }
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

fn query_params(uri: &str) -> HashMap<String, Vec<String>> {
    let mut params: HashMap<String, Vec<String>> = HashMap::new();
    if let Some((_, query)) = uri.split_once('?') {
        for part in query.split('&').filter(|part| !part.is_empty()) {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            let value = crate::connection_string::percent_decode(&value.replace('+', " "));
            params.entry(name.to_ascii_lowercase()).or_default().push(value);
        }
    }
    params
}

fn constructor_mongo<'js>(
    ctx: Ctx<'js>,
    This(receiver): This<Value<'js>>,
    Rest(args): Rest<Value<'js>>,
) -> Result<Object<'js>> {
    let uri = argument(&ctx, &args, 0);
    let fle = argument(&ctx, &args, 1);
    let options = argument(&ctx, &args, 2);
    let normalized =
        if uri.as_object().is_some_and(|obj| obj.get::<_, Coerced<bool>>("__normalized").is_ok_and(|value| value.0)) {
            uri.get::<Object>()?
        } else {
            let uri = if uri.is_undefined() || uri.is_null() {
                String::new()
            } else {
                ctx.globals().get::<_, Function>("String")?.call((uri,))?
            };
            native::normalize_uri(&ctx, uri)?
        };
    if truthy(&fle)? {
        for key in ["keyVaultNamespace", "kmsProviders"] {
            if fle
                .as_object()
                .map(|options| options.get::<_, Value>(key))
                .transpose()?
                .is_none_or(|value| value.is_undefined())
            {
                return Err(errors::invalid(&ctx, format!("Missing required property: \"{key}\"")));
            }
        }
        return Err(fle_unavailable(&ctx));
    }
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
    let uri: String = mongo.get("_uri")?;
    let info = native::connect(ctx, &uri, &mongo.get("_serverApi")?)?;
    let install = (|| {
        let default = info.default_database.as_deref().filter(|name| !name.is_empty()).unwrap_or("test");
        hide(&mongo, "_defaultDatabase", default)?;
        hide(&mongo, "_hosts", info.hosts)?;
        if let Some(concern) = info.write_concern {
            mongo.set("_writeConcern", concern)?;
        }
        apply_uri_read_options(&mongo, &uri)?;
        mongo.set("_clientId", info.id)
    })();
    if install.is_err() {
        native::client_close(info.id);
    }
    install
}

fn apply_uri_read_options(mongo: &Object<'_>, uri: &str) -> Result<()> {
    let ctx = mongo.ctx();
    let params = query_params(uri);
    if let Some(mode) = params.get("readpreference").filter(|values| values.len() == 1 && values[0] != "primary") {
        let preference = object!(ctx; "mode" => mode[0].as_str());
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
            preference.set("tagSet", sets)?;
        }
        if let Some(stale) = params.get("maxstalenessseconds") {
            let number: Function = ctx.globals().get("Number")?;
            preference.set("maxStalenessSeconds", number.call::<_, Value>((stale.join(","),))?)?;
        }
        mongo.set("_readPref", preference)?;
    }
    if let Some(level) = params.get("readconcernlevel") {
        if level.len() > 1 {
            mongo.set("_readConcern", object!(ctx; "level" => level.clone()))?;
        } else if let Some(level) = level.first().filter(|level| !level.is_empty()) {
            mongo.set("_readConcern", object!(ctx; "level" => level.as_str()))?;
        }
    }
    Ok(())
}

fn reconnect<'js>(This(mongo): This<Object<'js>>, changes: Object<'js>) -> Result<()> {
    let ctx = mongo.ctx();
    let previous: native::ClientId = mongo.get("_clientId")?;
    let rewritten = native::with_credentials(ctx, &mongo.get::<_, String>("_uri")?, &changes)?;
    let uri: String = rewritten.get("uri")?;
    let redacted: String = rewritten.get("redacted")?;
    let replacement = native::connect(ctx, &uri, &mongo.get("_serverApi")?)?;
    let install = (|| {
        end_sessions(&mongo)?;
        mongo.set("_uri", uri)?;
        mongo.set("_redactedUri", redacted)?;
        mongo.set("_helloCache", Value::new_null(ctx.clone()))?;
        mongo.set("_clientId", replacement.id)
    })();
    if install.is_ok() {
        native::client_close(previous);
    } else {
        native::client_close(replacement.id);
    }
    install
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

/// Supply a connection-level read concern only when a read has no explicit
/// concern and the driver is not responsible for a transaction's read concern.
pub(crate) fn default_read_concern<'js>(
    mongo: &Object<'js>,
    command: &Object<'js>,
    in_transaction: bool,
) -> Result<Option<Value<'js>>> {
    if in_transaction || !command.get::<_, Value>("readConcern")?.is_undefined() {
        return Ok(None);
    }
    let concern: Value = mongo.get("_readConcern")?;
    Ok(truthy(&concern)?.then_some(concern))
}

fn run<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = mongo.ctx();
    call::<()>(&mongo, "_assertOpen", ())?;
    let database = argument(ctx, &args, 0);
    let mut cmd = argument(ctx, &args, 1);
    let opts = argument(ctx, &args, 2);
    let options = Object::new(ctx.clone())?;
    if let Some(opts) = opts.as_object() {
        if opts.get::<_, Value>("collectionWrite")?.as_bool() == Some(true) {
            options.set("collectionWrite", true)?;
        }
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
        let in_transaction = opts.get::<_, Option<bool>>("inTransaction")?.unwrap_or(!session.is_undefined());
        if let Some(command) = cmd.as_object().filter(|_| read) {
            if let Some(concern) = default_read_concern(&mongo, command, in_transaction)? {
                let extra = object!(ctx; "readConcern" => concern);
                cmd = assign(ctx, (Object::new(ctx.clone())?, cmd, extra))?.into_value();
            }
        }
    }
    let database = database
        .as_string()
        .ok_or_else(|| rquickjs::Exception::throw_type(ctx, "database name must be a string"))?
        .to_string()?;
    let reply = native::run_command(ctx, mongo.get("_clientId")?, &database, &cmd, &options)?;
    crate::inspect::mark_server(reply, true)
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
    let update = if let Some(concern) = value.as_object().filter(|_| !value.is_function()) {
        if !timeout.is_undefined() || !journal.is_undefined() {
            return Err(thrown(
                ctx,
                "MongoshInvalidInputError",
                "If concern is given as an object no other arguments must be specified",
            ));
        }
        concern.clone()
    } else {
        let concern = object!(ctx; "w" => value);
        if !timeout.is_undefined() {
            concern.set("wtimeout", timeout)?;
        }
        if !journal.is_undefined() {
            concern.set("j", journal)?;
        }
        concern
    };
    let current: Option<Object> = mongo.get("_writeConcern")?;
    let merged = Object::new(ctx.clone())?;
    let fsync: Value = update.get("fsync")?;
    for key in ["w", "wtimeout", "j"] {
        let value: Value = if key == "j" && !fsync.is_undefined() {
            Value::new_bool(ctx.clone(), truthy(&fsync)?)
        } else {
            update.get(key)?
        };
        let value = if value.is_undefined() {
            current.as_ref().map(|concern| concern.get(key)).transpose()?.unwrap_or(value)
        } else {
            value
        };
        if !crate::js::nullish(&value) {
            merged.set(key, value)?;
        }
    }
    mongo.set("_writeConcern", (!merged.is_empty()).then_some(merged))
}

fn set_secondary_ok(This(mongo): This<Object<'_>>) -> Result<()> {
    let deprecated: Function = msh(mongo.ctx()).get("deprecated")?;
    deprecated.call::<_, ()>((".setSecondaryOk() is deprecated. Use .setReadPref(\"primaryPreferred\") instead",))?;
    let mode: String = call(&mongo, "getReadPrefMode", ())?;
    if mode == "primary" {
        native::write_text("Setting read preference from \"primary\" to \"primaryPreferred\"\n", false);
        call(&mongo, "setReadPref", ("primaryPreferred",))
    } else {
        native::write_text(&format!("Leaving read preference unchanged (is already \"{mode}\")\n"), false);
        Ok(())
    }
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

fn close(This(mongo): This<Object<'_>>) -> Result<Promise<'_>> {
    let ctx = mongo.ctx();
    let (promise, resolve, reject) = ctx.promise()?;
    let prototype = msh(ctx).get::<_, Object>("closePromisePrototype")?;
    promise.set_prototype(Some(&prototype))?;
    let result = (|| {
        if !mongo.get::<_, Coerced<bool>>("_closed")?.0 {
            end_sessions(&mongo)?;
            native::client_close(mongo.get("_clientId")?);
            mongo.set("_closed", true)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => resolve.call::<_, ()>(())?,
        Err(error) => reject.call::<_, ()>((crate::engine::thrown_value(ctx, error),))?,
    }
    Ok(promise)
}

fn end_sessions(mongo: &Object<'_>) -> Result<()> {
    let sessions: Array = mongo.get("_sessions")?;
    // Each endSession removes itself from the connection's list.
    for session in sessions.iter::<Object>().collect::<Result<Vec<_>>>()? {
        call::<()>(&session, "endSession", ())?;
    }
    Ok(())
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    // mongosh exposes close()'s host-realm Promise to the script realm.
    let close_promise_prototype: Object = ctx.eval(
        r#"(() => {
            const HostPromise = class Promise extends globalThis.Promise {};
            const descriptors = Object.getOwnPropertyDescriptors(globalThis.Promise.prototype);
            delete descriptors.constructor;
            Object.setPrototypeOf(HostPromise.prototype, Object.prototype);
            Object.defineProperties(HostPromise.prototype, descriptors);
            return HostPromise.prototype;
        })()"#,
    )?;
    internals.prop("closePromisePrototype", Property::from(close_promise_prototype))?;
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

    crate::js::methods! { &proto, methods;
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
        "bulkWrite"(1) => bulk::bulk_write, "Runs write operations across several collections in a single call (MongoDB 8.0+).";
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
            let preference = normalize_read_preference(ctx.clone(), Rest(args))?;
            native::validate_connection_hedge(ctx, &preference)?;
            end_sessions(&mongo)?;
            mongo.set("_readPref", preference)
        }, "Sets the read preference used for reads on this connection.";
        "getReadConcern"(0) => |This(mongo): This<Object<'js>>| field(&mongo, "_readConcern", "level", Value::new_undefined(mongo.ctx().clone())), "Returns the read concern level of the connection.";
        "setReadConcern"(1) => |This(mongo): This<Object<'js>>, Rest(args)| {
            let ctx = mongo.ctx();
            let level = required(ctx, &args, "setReadConcern")?;
            let concern = if level.is_null() {
                Value::new_undefined(ctx.clone())
            } else {
                object!(ctx; "level" => level).into_value()
            };
            mongo.set("_readConcern", concern)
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
