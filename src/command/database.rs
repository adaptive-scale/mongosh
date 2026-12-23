//! Commands that run on a database, within the session it belongs to.

use rquickjs::{Error, FromJs, Object, Result, Value};

use super::{run, run_named, Options, Session, WriteConcern};
use crate::{
    errors,
    handles::{Database, Mongo},
    js::{assign, object, property},
};

/// How long the reply to `hello` stays current enough for the shell's own use.
const HELLO_LIFETIME: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Clone, Copy)]
pub(crate) enum Target {
    Database,
    Admin,
}

/// The session for an operation on this database.
pub(crate) fn session_of(db: &Database<'_>) -> Result<Session> {
    match db.session() {
        Some(session) => Ok(Session { id: Some(session.active_id()?), in_transaction: session.in_transaction() }),
        None => Ok(Session::default()),
    }
}

pub(crate) fn run_on<'js, T: FromJs<'js>>(
    db: &Database<'js>,
    command: Value<'js>,
    options: Options<'js>,
    target: Target,
) -> Result<T> {
    let options = Options { session: session_of(db)?, ..options };
    let command = if command.is_array() {
        assign(db.ctx(), (Object::new(db.ctx().clone())?, command))?.into_value()
    } else {
        command
    };
    let name = match target {
        Target::Database => &db.name(),
        Target::Admin => "admin",
    };
    run(&db.mongo(), name, command, options)?.get()
}

/// The write concern for an operation. The driver skips one without settings
/// and falls back to the connection's.
pub(crate) fn write_concern<'js>(db: &Database<'js>, options: &Value<'js>) -> Result<Option<Object<'js>>> {
    if session_of(db)?.in_transaction {
        return Ok(None);
    }
    let explicit: Value = property(options, "writeConcern")?;
    let explicit = if explicit.is_function() { None } else { explicit.into_object() };
    for concern in [explicit, db.mongo().write_concern()].into_iter().flatten() {
        let wire = WriteConcern::Collection.normalize(&concern)?;
        if !wire.is_empty() {
            return Ok(Some(wire));
        }
    }
    Ok(None)
}

/// Schema helpers inherit the connection's write concern. User and role
/// commands, and commands the user spells out, only carry an explicit one.
pub(crate) fn apply_default_write_concern<'js>(db: &Database<'js>, command: &Object<'js>) -> Result<()> {
    if command.get::<_, Value>("writeConcern")?.is_undefined() {
        if let Some(concern) = write_concern(db, &Value::new_undefined(db.ctx().clone()))? {
            command.set("writeConcern", concern)?;
        }
    }
    Ok(())
}

/// What the server says about its role, at most a few seconds ago.
pub(crate) fn hello<'js>(mongo: &Mongo<'js>) -> Result<Object<'js>> {
    if let Some(reply) = mongo.recent_hello(HELLO_LIFETIME) {
        return Ok(reply);
    }
    let ctx = mongo.ctx();
    let ask = |command: &str| run_named(mongo, "admin", object!(ctx; command => 1), Options::default());
    let reply: Object = match ask("hello") {
        Err(Error::Exception) => {
            let error = ctx.catch();
            if !errors::has_code_name(&error, "CommandNotFound").unwrap_or(false) {
                return Err(ctx.throw(error));
            }
            ask("isMaster")?
        }
        reply => reply?,
    };
    mongo.remember_hello(reply.clone());
    Ok(reply)
}

/// Warn, once, that a sharding helper runs without a mongos.
pub(crate) fn warn_if_not_mongos(mongo: &Mongo<'_>) {
    let is_mongos = match hello(mongo).and_then(|hello| crate::native::is_mongos(&hello)) {
        Ok(router) => router,
        Err(Error::Exception) => {
            let _ = mongo.ctx().catch();
            false
        }
        Err(_) => false,
    };
    if !is_mongos {
        crate::warnings::once(mongo.ctx(), "Warning: MongoshWarning: [SHAPI-10003] You are not connected to a mongos. This command may not work as expected.");
    }
}
