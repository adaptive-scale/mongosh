//! Routing and execution policy shared by shell commands and cursors.

mod explain;
mod options;
mod read_preference;
pub(crate) use crate::native::{Execution, Operation, Request, Selection};
pub(crate) use explain::{command_explain_verbosity, explain_verbosity};
pub(crate) use options::{wire_fields, Accept, Fields, OperationOptions, ReadPreference};
pub(crate) use read_preference::normalize_read_preference;

use rquickjs::{Coerced, Exception, Object, Result, Value};

use crate::{
    js::{assign, call, nullish, object, truthy},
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

impl<'js> Options<'js> {
    // Adapter for the shell's underscored JavaScript command methods.
    pub(crate) fn from_js(options: &Object<'js>) -> Result<Self> {
        let collection_write = options.get::<_, Value>("collectionWrite")?.as_bool() == Some(true);
        let id: Option<SessionId> = options.get("session")?;
        let read = options.get::<_, Coerced<bool>>("read")?.0;
        let preference = options.get("readPreference")?;
        let in_transaction = options.get::<_, Option<bool>>("inTransaction")?.unwrap_or(id.is_some());
        Ok(Self {
            operation: if collection_write {
                Operation::CollectionWrite
            } else if read {
                Operation::Read
            } else {
                Operation::Raw
            },
            session: Session { id, in_transaction },
            read_preference: Some(preference),
            execution: Execution::default(),
        })
    }
}

pub(crate) fn connection_read_preference<'js>(mongo: &Object<'js>) -> Result<Value<'js>> {
    let pref: Value = mongo.get("_readPref")?;
    if let Some(object) = pref.as_object() {
        if object.get::<_, Option<String>>("mode")?.as_deref() != Some("primary") {
            return Ok(pref);
        }
    }
    Ok(Value::new_undefined(mongo.ctx().clone()))
}

pub(crate) fn prepare<'js>(
    mongo: &Object<'js>,
    database: Value<'js>,
    mut document: Value<'js>,
    options: Options<'js>,
) -> Result<Request<'js>> {
    let ctx = mongo.ctx();
    let Options { operation, session, read_preference, execution } = options;
    let selection = match read_preference {
        Some(pref) if truthy(&pref)? => Selection::Explicit(pref),
        _ if matches!(operation, Operation::CollectionWrite) && session.in_transaction
            || matches!(operation, Operation::ClientBulkWrite) && session.id.is_some() =>
        {
            Selection::Primary
        }
        // The driver applies the read preference of the transaction.
        _ if operation.uses_read_preference() && !session.in_transaction => {
            let pref: Value = call(mongo, "_readPreferenceForReads", ())?;
            Selection::Explicit(pref)
        }
        _ => Selection::DriverDefault,
    };
    if operation.uses_read_concern() {
        if let Some(command) = document.as_object() {
            let explicit: Value = command.get("readConcern")?;
            if session.in_transaction {
                if !explicit.is_undefined() {
                    document = crate::js::without(command, &["readConcern"])?.into_value();
                }
            } else if explicit.is_undefined() {
                let concern: Value = mongo.get("_readConcern")?;
                if truthy(&concern)? {
                    if matches!(operation, Operation::Read) {
                        let extra = object!(ctx; "readConcern" => concern);
                        document = assign(ctx, (Object::new(ctx.clone())?, document, extra))?.into_value();
                    } else {
                        command.set("readConcern", concern)?;
                    }
                }
            }
        }
    }
    if matches!(
        operation,
        Operation::Read | Operation::ListDatabases | Operation::CollectionWrite | Operation::ClientBulkWrite
    ) {
        if let Some(command) = document.as_object() {
            if command.get::<_, Value>("maxTimeMS")?.is_undefined() {
                if let Some(max_time) = crate::settings::max_time(ctx)? {
                    let extra = object!(ctx; "maxTimeMS" => max_time);
                    document = assign(ctx, (Object::new(ctx.clone())?, document, extra))?.into_value();
                }
            }
        }
    }
    let database = database
        .as_string()
        .ok_or_else(|| Exception::throw_type(ctx, "database name must be a string"))?
        .to_string()?;
    let client = mongo.get("_clientId")?;
    Ok(Request { client, database, document, operation, session: session.id, selection, execution })
}

pub(crate) fn run<'js>(
    mongo: &Object<'js>,
    database: Value<'js>,
    document: Value<'js>,
    options: Options<'js>,
) -> Result<Value<'js>> {
    call::<()>(mongo, "_assertOpen", ())?;
    let request = prepare(mongo, database, document, options)?;
    execute(request)
}

pub(crate) fn run_named<'js, T: rquickjs::FromJs<'js>>(
    mongo: &Object<'js>,
    database: &str,
    document: Object<'js>,
    options: Options<'js>,
) -> Result<T> {
    let name = rquickjs::String::from_str(mongo.ctx().clone(), database)?;
    run(mongo, name.into_value(), document.into_value(), options)?.get()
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
