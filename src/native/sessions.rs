//! Driver sessions and transaction actions.

use std::time::Duration;

use mongodb::{
    bson::{self, Bson},
    options::{ReadConcern, SessionOptions, TransactionOptions, WriteConcern},
};
use rquickjs::{Ctx, Exception, Object, Result as JsResult, Value};

use super::{
    client_for, drive, opt_number, opt_object, parse_read_preference, runtime, with_session, ClientId, SessionId, STATE,
};
use crate::convert::Conv;

pub(crate) struct StartedSession<'js> {
    pub handle: SessionId,
    pub id: Value<'js>,
}

#[derive(Clone, Copy)]
pub(crate) enum TransactionAction {
    Start,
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
    options.selection_criteria = parse_read_preference(ctx, conv, &read_pref)?;
    options.max_commit_time = opt_number(&obj, "maxCommitTimeMS")?.map(|n| Duration::from_millis(n as u64));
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
    Ok(StartedSession { handle, id })
}

pub(crate) fn session_end(handle: SessionId) {
    let session = STATE.with(|state| state.borrow_mut().sessions.remove(&handle));
    let _guard = runtime().enter();
    drop(session);
}

pub(crate) fn session_transaction<'js>(
    ctx: &Ctx<'js>,
    handle: SessionId,
    action: TransactionAction,
    options: &Value<'js>,
) -> JsResult<()> {
    let conv = Conv::new(ctx)?;
    let options = parse_transaction_options(ctx, &conv, options)?;
    with_session(ctx, handle, |session| {
        drive(ctx, &conv, async {
            match action {
                TransactionAction::Start => session.start_transaction().with_options(options).await,
                TransactionAction::Commit => session.commit_transaction().await,
                TransactionAction::Abort => session.abort_transaction().await,
            }
        })
    })
}

pub(crate) fn session_state<'js>(ctx: &Ctx<'js>, handle: SessionId, field: SessionTime) -> JsResult<Value<'js>> {
    let conv = Conv::new(ctx)?;
    let (cluster_time, operation_time) = STATE.with(|s| {
        let s = s.borrow();
        match s.sessions.get(&handle) {
            Some(session) => {
                (session.cluster_time().and_then(|ct| bson::to_document(ct).ok()), session.operation_time())
            }
            None => (None, None),
        }
    });
    match field {
        SessionTime::Cluster => cluster_time.map(|time| conv.document_to_js(&time)).transpose(),
        SessionTime::Operation => operation_time.map(|time| conv.to_js(&Bson::Timestamp(time))).transpose(),
    }
    .map(|value| value.unwrap_or_else(|| Value::new_undefined(ctx.clone())))
}

pub(crate) fn session_advance<'js>(
    ctx: &Ctx<'js>,
    handle: SessionId,
    cluster_time: &Value<'js>,
    operation_time: &Value<'js>,
) -> JsResult<()> {
    let conv = Conv::new(ctx)?;
    let cluster_time =
        if cluster_time.is_object() { bson::from_document(conv.to_document(cluster_time)?).ok() } else { None };
    let operation_time = match conv.to_bson_value(operation_time)? {
        Bson::Timestamp(ts) => Some(ts),
        _ => None,
    };
    STATE.with(|s| {
        if let Some(session) = s.borrow_mut().sessions.get_mut(&handle) {
            if let Some(ct) = &cluster_time {
                session.advance_cluster_time(ct);
            }
            if let Some(ts) = operation_time {
                session.advance_operation_time(ts);
            }
        }
    });
    Ok(())
}
