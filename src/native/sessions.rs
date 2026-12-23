//! Driver sessions and transaction actions.

use std::time::Duration;

use mongodb::{
    bson::{self, doc, Bson, Timestamp},
    options::{ReadConcern, SessionOptions, TransactionOptions, WriteConcern},
};
use rquickjs::{Coerced, Ctx, Exception, Object, Result as JsResult, Value};

use super::{
    client_for, drive, drop_driver_resource, opt_number, opt_object, parse_read_preference, registry::Pending,
    with_session, ClientId, SessionId, STATE,
};
use crate::{
    bson_bindings,
    convert::Conv,
    errors::{self, ErrorClass},
    js::{instance_of, number::to_u64, object},
};

pub(crate) struct StartedSession<'js> {
    pub handle: Pending<SessionId>,
    pub id: Value<'js>,
}

/// The last transaction of a session that has ended. The driver no longer tracks one by then.
#[derive(Clone, Copy)]
pub(crate) enum EndedTransaction {
    Started,
    Committed,
    Aborted,
}

#[derive(Clone, Copy)]
pub(crate) enum TransactionEnd {
    Commit,
    Abort,
}

#[derive(Clone, Copy)]
pub(crate) enum SessionTime {
    Cluster,
    Operation,
}

fn parse_transaction_options<'js>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    value: &Value<'js>,
) -> JsResult<Option<TransactionOptions>> {
    let Some(obj) = opt_object(value) else { return Ok(None) };
    let mut options = TransactionOptions::default();
    let read_concern: Value = obj.get("readConcern")?;
    if read_concern.is_object() {
        let doc = conv.to_document(&read_concern)?;
        options.read_concern = Some(
            bson::from_document::<ReadConcern>(doc)
                .map_err(|e| Exception::throw_type(ctx, &format!("Invalid readConcern: {e}")))?,
        );
    } else if let Some(level) = read_concern.as_string() {
        let level = level.to_string()?;
        if !level.is_empty() {
            options.read_concern = Some(ReadConcern::custom(level));
        }
    } else if read_concern.get::<Coerced<bool>>()?.0 {
        let value = read_concern.get::<Coerced<String>>()?.0;
        return Err(Exception::throw_type(ctx, &format!("Cannot use 'in' operator to search for 'level' in {value}")));
    }
    let write_concern: Value = obj.get("writeConcern")?;
    if write_concern.is_object() {
        let doc = conv.to_document(&write_concern)?;
        options.write_concern = Some(
            bson::from_document::<WriteConcern>(doc)
                .map_err(|e| Exception::throw_type(ctx, &format!("Invalid writeConcern: {e}")))?,
        );
    }
    let read_pref: Value = obj.get("readPreference")?;
    let read_pref = if read_pref.is_string() { object!(ctx; "mode" => read_pref).into_value() } else { read_pref };
    options.selection_criteria = parse_read_preference(ctx, conv, &read_pref)?;
    options.max_commit_time = opt_number(&obj, "maxCommitTimeMS")?.map(|n| Duration::from_millis(to_u64(n)));
    Ok(Some(options))
}

pub(crate) fn session_start<'js>(
    ctx: &Ctx<'js>,
    client: ClientId,
    options_object: &Object<'js>,
) -> JsResult<StartedSession<'js>> {
    let conv = Conv::new(ctx)?;
    let client = client_for(ctx, client)?;
    let mut options = SessionOptions::default();
    options.causal_consistency = options_object.get::<_, Value>("causalConsistency")?.as_bool();
    options.snapshot = options_object.get::<_, Value>("snapshot")?.as_bool();
    let txn: Value = options_object.get("defaultTransactionOptions")?;
    options.default_transaction_options = parse_transaction_options(ctx, &conv, &txn)?;
    let session = drive(ctx, &conv, async { client.start_session().with_options(options).await })?;
    let id = conv.document_to_js(session.id())?;
    let handle = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let handle = SessionId(state.new_id());
        state.sessions.insert(handle, session);
        handle
    });
    Ok(StartedSession {
        handle: Pending::new(handle, |handle| {
            session_end(handle);
        }),
        id,
    })
}

/// End the driver's session, and tell what became of its last transaction.
pub(crate) fn session_end(handle: SessionId) -> Option<EndedTransaction> {
    let session = STATE.with(|state| state.borrow_mut().sessions.close(handle));
    let transaction = session.as_ref().and_then(mongodb::ClientSession::mongosh_finished_transaction);
    if let Some(session) = session {
        drop_driver_resource(session);
    }
    match transaction? {
        "committed" => Some(EndedTransaction::Committed),
        "aborted" => Some(EndedTransaction::Aborted),
        _ => None,
    }
}

pub(crate) fn start_transaction<'js>(ctx: &Ctx<'js>, handle: SessionId, options: &Value<'js>) -> JsResult<()> {
    let conv = Conv::new(ctx)?;
    let options = parse_transaction_options(ctx, &conv, options)?;
    with_session(ctx, handle, |session| {
        drive(ctx, &conv, async { session.start_transaction().with_options(options).await })
    })
}

pub(crate) fn finish_transaction(ctx: &Ctx<'_>, handle: SessionId, end: TransactionEnd) -> JsResult<()> {
    let conv = Conv::new(ctx)?;
    with_session(ctx, handle, |session| {
        drive(ctx, &conv, async {
            match end {
                TransactionEnd::Commit => session.commit_transaction().await,
                TransactionEnd::Abort => session.abort_transaction().await,
            }
        })
    })
}

pub(crate) fn session_state<'js>(ctx: &Ctx<'js>, handle: SessionId, field: SessionTime) -> JsResult<Value<'js>> {
    let conv = Conv::new(ctx)?;
    let time = STATE.with(|state| {
        let state = state.borrow();
        let session = state.sessions.get(handle)?;
        match field {
            SessionTime::Cluster => {
                session.cluster_time().and_then(|time| bson::to_document(time).ok()).map(Bson::Document)
            }
            SessionTime::Operation => session.operation_time().map(Bson::Timestamp),
        }
    });
    match time {
        Some(Bson::Document(time)) => conv.document_to_js(&time),
        Some(time) => conv.to_js(&time),
        None => Ok(Value::new_undefined(ctx.clone())),
    }
}

/// Untyped values can be retained by the shell before a driver timestamp exists.
pub(crate) enum OperationTimeUpdate {
    Applied,
    StoreLocally,
}

pub(crate) fn advance_operation_time<'js>(
    ctx: &Ctx<'js>,
    handle: SessionId,
    time: &Value<'js>,
    allow_local_value: bool,
) -> JsResult<OperationTimeUpdate> {
    let conv = Conv::new(ctx)?;
    if let Some(timestamp) = timestamp(ctx, &conv, time)? {
        return with_session(ctx, handle, |session| {
            session.advance_operation_time(timestamp);
            Ok(OperationTimeUpdate::Applied)
        });
    }
    if allow_local_value && with_session(ctx, handle, |session| Ok(session.operation_time().is_none()))? {
        Ok(OperationTimeUpdate::StoreLocally)
    } else if time.is_undefined() || time.is_null() {
        Err(errors::nullish_property(time, "greaterThan"))
    } else {
        Err(Exception::throw_type(ctx, "e.greaterThan is not a function"))
    }
}

pub(crate) fn advance_cluster_time<'js>(ctx: &Ctx<'js>, handle: SessionId, time: &Value<'js>) -> JsResult<()> {
    let conv = Conv::new(ctx)?;
    let invalid = |message| errors::thrown(ctx, ErrorClass::MongoInvalidArgumentError, message);
    let time = time
        .as_object()
        .filter(|_| !time.is_function())
        .ok_or_else(|| invalid("input cluster time must be an object"))?;
    let ts = timestamp(ctx, &conv, &time.get("clusterTime")?)?
        .ok_or_else(|| invalid("input cluster time \"clusterTime\" property must be a valid BSON Timestamp"))?;
    let invalid_signature = || {
        invalid("input cluster time must have a valid \"signature\" property with BSON Binary hash and BSON Long keyId")
    };
    let signature: Value = time.get("signature")?;
    let obj = signature.as_object().filter(|_| !signature.is_function()).ok_or_else(&invalid_signature)?;
    let hash: Value = obj.get("hash")?;
    let key_id: Value = obj.get("keyId")?;
    if !bson_instance(ctx, &hash, "Binary")?
        || !(key_id.is_number() || key_id.is_big_int() || bson_instance(ctx, &key_id, "Long")?)
    {
        return Err(invalid_signature());
    }
    let hash = conv.to_bson_value(&hash)?;
    let key_id = conv.to_bson_value(&key_id)?;
    if !matches!(hash, Bson::Binary(_)) || !matches!(key_id, Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_)) {
        return Err(invalid_signature());
    }
    let cluster_time = bson::from_document(doc! {
        "clusterTime": ts, "signature": { "hash": hash, "keyId": key_id },
    })
    .map_err(|_| invalid_signature())?;
    with_session(ctx, handle, |session| {
        session.advance_cluster_time(&cluster_time);
        Ok(())
    })
}

fn timestamp<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, value: &Value<'js>) -> JsResult<Option<Timestamp>> {
    if bson_instance(ctx, value, "Timestamp")? {
        if let Bson::Timestamp(timestamp) = conv.to_bson_value(value)? {
            return Ok(Some(timestamp));
        }
    }
    Ok(None)
}

fn bson_instance<'js>(ctx: &Ctx<'js>, value: &Value<'js>, name: &str) -> JsResult<bool> {
    match value.as_object() {
        Some(object) => instance_of(object, bson_bindings::constructor(ctx, name)?.as_inner()),
        None => Ok(false),
    }
}
