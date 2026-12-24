//! Routing and execution policy shared by shell commands and cursors.

mod database;
mod explain;
mod options;
mod read_preference;
pub(crate) use crate::native::{Execution, Operation, Request, Selection};
pub(crate) use database::{
    apply_default_write_concern, hello, run_on, session_of, warn_if_not_mongos, write_concern, Target,
};
pub(crate) use explain::{command_explain_verbosity, explain_verbosity};
pub(crate) use options::{wire_fields, Accept, Fields, OperationOptions, ReadPreference};
pub(crate) use read_preference::normalize_read_preference;

use rquickjs::{Object, Result, Value};

use crate::{
    handles::Mongo,
    js::{assign, nullish, object, truthy, without},
    native::{self, SessionId},
};

#[derive(Clone, Copy, Default)]
pub(crate) struct Session {
    pub id: Option<SessionId>,
    pub in_transaction: bool,
}

#[derive(Default)]
pub(crate) struct Options<'js> {
    pub operation: Operation,
    pub session: Session,
    pub read_preference: Option<Value<'js>>,
    pub execution: Execution,
}

/// The read preference of the connection, unless it is the default.
fn connection_read_preference<'js>(mongo: &Mongo<'js>) -> Result<Value<'js>> {
    if let Some(preference) = mongo.read_preference() {
        if preference.get::<_, Option<String>>("mode")?.as_deref() != Some("primary") {
            return Ok(preference.into_value());
        }
    }
    Ok(Value::new_undefined(mongo.ctx().clone()))
}

/// The servers that a command may run on.
fn selection<'js>(
    mongo: &Mongo<'js>,
    operation: Operation,
    session: Session,
    read_preference: Option<Value<'js>>,
) -> Result<Selection<'js>> {
    if let Some(preference) = read_preference {
        if truthy(&preference)? {
            return Ok(Selection::Explicit(preference));
        }
    }
    let needs_primary = match operation {
        Operation::CollectionWrite => session.in_transaction,
        Operation::ClientBulkWrite => session.id.is_some(),
        _ => false,
    };
    if needs_primary {
        Ok(Selection::Primary)
    } else if operation.uses_read_preference() && !session.in_transaction {
        connection_read_preference(mongo).map(Selection::Explicit)
    } else {
        // The driver applies the read preference of the transaction.
        Ok(Selection::DriverDefault)
    }
}

/// Add the read concern of the connection. In a transaction, only the first
/// command has one, and the driver adds it.
fn with_read_concern<'js>(
    mongo: &Mongo<'js>,
    command: Object<'js>,
    operation: Operation,
    in_transaction: bool,
) -> Result<Object<'js>> {
    let is_explicit = !command.get::<_, Value>("readConcern")?.is_undefined();
    if in_transaction {
        return if is_explicit { without(&command, &["readConcern"]) } else { Ok(command) };
    }
    let Some(concern) = mongo.read_concern().filter(|_| !is_explicit) else { return Ok(command) };
    if matches!(operation, Operation::Read) {
        return with_field(command, object!(mongo.ctx(); "readConcern" => concern));
    }
    command.set("readConcern", concern)?;
    Ok(command)
}

/// Add the `maxTimeMS` of the shell's settings.
fn with_time_limit(command: Object<'_>) -> Result<Object<'_>> {
    let ctx = command.ctx();
    if !command.get::<_, Value>("maxTimeMS")?.is_undefined() {
        return Ok(command);
    }
    match crate::settings::max_time(ctx)? {
        Some(limit) => with_field(command.clone(), object!(ctx; "maxTimeMS" => limit)),
        None => Ok(command),
    }
}

/// Copy a command that belongs to the script and add a field.
fn with_field<'js>(command: Object<'js>, field: Object<'js>) -> Result<Object<'js>> {
    let ctx = command.ctx().clone();
    assign(&ctx, (Object::new(ctx.clone())?, command, field))
}

pub(crate) fn prepare<'js>(
    mongo: &Mongo<'js>,
    database: &str,
    mut document: Value<'js>,
    options: Options<'js>,
) -> Result<Request<'js>> {
    let Options { operation, session, read_preference, execution } = options;
    let selection = selection(mongo, operation, session, read_preference)?;
    if let Some(mut command) = document.as_object().cloned() {
        if operation.uses_read_concern() {
            command = with_read_concern(mongo, command, operation, session.in_transaction)?;
        }
        if matches!(
            operation,
            Operation::Read | Operation::ListDatabases | Operation::CollectionWrite | Operation::ClientBulkWrite
        ) {
            command = with_time_limit(command)?;
        }
        document = command.into_value();
    }
    Ok(Request {
        client: mongo.client(),
        database: database.to_owned(),
        document,
        operation,
        session: session.id,
        selection,
        execution,
    })
}

pub(crate) fn run<'js>(
    mongo: &Mongo<'js>,
    database: &str,
    document: Value<'js>,
    options: Options<'js>,
) -> Result<Value<'js>> {
    mongo.assert_open()?;
    let request = prepare(mongo, database, document, options)?;
    execute(request)
}

pub(crate) fn run_named<'js, T: rquickjs::FromJs<'js>>(
    mongo: &Mongo<'js>,
    database: &str,
    document: Object<'js>,
    options: Options<'js>,
) -> Result<T> {
    run(mongo, database, document.into_value(), options)?.get()
}

pub(crate) fn execute(request: Request<'_>) -> Result<Value<'_>> {
    crate::inspect::mark_server(native::run_command(request)?, true)
}

#[derive(Clone, Copy)]
pub(crate) enum WriteConcern {
    Collection,
    ClientBulk,
}

impl WriteConcern {
    pub(crate) fn normalize<'js>(self, concern: &Object<'js>) -> Result<Object<'js>> {
        let wire = Object::new(concern.ctx().clone())?;
        let w: Value = concern.get("w")?;
        let include_w = match self {
            Self::Collection => !nullish(&w),
            Self::ClientBulk => !w.is_undefined(),
        };
        if include_w {
            wire.set("w", w)?;
        }
        for (field, alias) in [("wtimeout", "wtimeoutMS"), ("j", "journal")] {
            let value: Value = concern.get(alias)?;
            let value: Value = if nullish(&value) { concern.get(field)? } else { value };
            if !nullish(&value) {
                wire.set(field, value)?;
            }
        }
        if matches!(self, Self::Collection) {
            let fsync: Value = concern.get("fsync")?;
            if !nullish(&fsync) {
                wire.set("fsync", fsync)?;
            }
        }
        Ok(wire)
    }
}
